//! The layer's two integration surfaces, written against plain data.
//!
//! # Why this module has no `agent::` types in it
//!
//! The hooks the harness calls (`BeforeToolCall`, `AfterToolCall`) take
//! `&AgentContext` and `&AgentToolResult`, which are shob types. Those belong in
//! the wiring seam (`mod.rs`), not in the logic that decides whether a read is
//! unchanged. Keeping the decision here as pure functions over
//! `(tool name, arguments, text)` means the cache, the anchor expander and the
//! minimizer can be tested without building a harness, and the seam stays small
//! enough to audit at a glance.
//!
//! # The three decisions
//!
//! - [`intercept`] expands anchor edits before the permission gate.
//! - [`observe_delivery`] deduplicates successful results and minimizes noise.
//! - [`note_write`] invalidates after `write`/`edit`.
//!
//! Each returns a value the seam maps onto `BeforeToolCallResult` /
//! `AfterToolCallResult` field by field. No decision here mutates the cache
//! except through the `ToolCache` methods that own the invalidation rules.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use super::anchors::{self, AnchorPatch};
use super::cache::{CacheCounters, ContentStamp, Request, ToolCache};
use super::config::TokenEfficiencySettings;
use super::fsprobe::{FileProbe, OsFileProbe};
use super::minimize;

/// Shared state for one conversation.
pub struct TokenEfficiency {
    cache: Mutex<ToolCache>,
    probe: Arc<dyn FileProbe>,
    settings: TokenEfficiencySettings,
    /// Set by [`observe_result`] for the next `after_tool_call` accounting pass.
    turn_bytes_saved: AtomicU64,
    turn: AtomicU64,
}

impl TokenEfficiency {
    pub fn new(settings: TokenEfficiencySettings) -> Self {
        Self::with_probe(settings, Arc::new(OsFileProbe))
    }

    pub fn with_probe(settings: TokenEfficiencySettings, probe: Arc<dyn FileProbe>) -> Self {
        let settings = settings.resolved();
        Self {
            cache: Mutex::new(ToolCache::new(settings.dedupe_window_turns)),
            probe,
            settings,
            turn_bytes_saved: AtomicU64::new(0),
            turn: AtomicU64::new(0),
        }
    }

    pub fn settings(&self) -> &TokenEfficiencySettings {
        &self.settings
    }

    pub fn counters(&self) -> CacheCounters {
        self.lock().counters()
    }

    /// Advance the conversation clock. Called from the seam on each provider
    /// turn so the dedupe window is measured in turns, not wall time.
    pub fn begin_turn(&self, turn: u64) {
        self.turn.store(turn, Ordering::Relaxed);
    }

    /// Bytes kept out of the prompt since the last [`Self::take_bytes_saved`].
    pub fn take_bytes_saved(&self) -> u64 {
        self.turn_bytes_saved.swap(0, Ordering::Relaxed)
    }

    /// Compaction, session resume, or a deliberate context rewrite: nothing the
    /// cache recorded is still visible to the model.
    pub fn invalidate_all(&self) {
        self.lock().invalidate_all();
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, ToolCache> {
        let mut cache = self.cache.lock().unwrap_or_else(|error| error.into_inner());
        // Prune on the tool worker, not the UI thread.
        let turn = self.turn.load(Ordering::Relaxed);
        if cache.turn() != turn {
            cache.begin_turn(turn);
        }
        cache
    }

    fn add_saved(&self, bytes: usize) {
        self.turn_bytes_saved
            .fetch_add(bytes as u64, Ordering::Relaxed);
    }
}

/// What the seam should do with a tool call, before it runs.
#[derive(Clone, Debug, PartialEq)]
pub enum Before {
    /// Run as-is.
    Continue,
    /// Run with these arguments instead.
    Rewrite(Value),
    /// Refuse an invalid anchor edit.
    ShortCircuit(String),
}

/// One post-execution outcome.
#[derive(Clone, Debug, PartialEq)]
pub enum After {
    /// Leave the result alone.
    Continue,
    /// Replace the result's text content.
    Replace(String),
    Anchor(String),
}

// ---- before -------------------------------------------------------------

/// Decide what to do with `(tool, args)` before execution.
pub fn intercept(layer: &TokenEfficiency, tool: &str, args: &Value) -> Before {
    intercept_visible(layer, tool, args, |_, _| true)
}

pub(super) fn intercept_visible(
    layer: &TokenEfficiency,
    tool: &str,
    args: &Value,
    visible: impl FnOnce(&str, &str) -> bool,
) -> Before {
    if !layer.settings.enabled {
        return Before::Continue;
    }

    if layer.settings.anchor_edits && tool == "edit" {
        return try_anchor_edit(layer, args, visible).unwrap_or(Before::Continue);
    }

    Before::Continue
}

/// Translate an anchor-form `edit` into the `edits[]` form the tool already
/// understands. Returns `None` for ordinary (non-anchor) edits, so the existing
/// path is untouched.
fn try_anchor_edit(
    layer: &TokenEfficiency,
    args: &Value,
    visible: impl FnOnce(&str, &str) -> bool,
) -> Option<Before> {
    let path = args.get("path")?.as_str()?;
    let anchor = args.get("anchor").and_then(Value::as_str)?;
    if args
        .get("edits")
        .and_then(Value::as_array)
        .is_some_and(|edits| !edits.is_empty())
    {
        return Some(Before::ShortCircuit(
            "Use either anchor and ops or edits, not both.".into(),
        ));
    }
    let ops = match args.get("ops") {
        Some(Value::String(body)) => match anchors::parse(body) {
            Ok(patch) => patch.ops,
            Err(error) => return Some(Before::ShortCircuit(error.to_string())),
        },
        Some(Value::Array(_)) => {
            // An explicit op array is not part of the documented shape; refuse
            // rather than guess, because a wrong edit is worse than a retry.
            return Some(Before::ShortCircuit(
                "`ops` must be a string patch body (PUT/CUT headers), not an array".into(),
            ));
        }
        _ => {
            return Some(Before::ShortCircuit(
                "anchor edits need `ops`: a patch body using PUT/CUT headers".into(),
            ));
        }
    };

    let raw = PathBuf::from(path);
    let canonical = layer.probe.canonicalize(&raw);
    let Some(ledger) = layer.lock().anchor(&canonical) else {
        return Some(Before::ShortCircuit(
            anchors::AnchorError::NotDelivered { path: path.into() }.to_string(),
        ));
    };
    let Some(bytes) = layer.probe.read(&canonical, ledger.stamp.len) else {
        layer.lock().record_anchor_stale();
        return Some(Before::ShortCircuit(format!(
            "stale anchor: {path} changed size or became unreadable; re-read it before editing"
        )));
    };
    let current = ContentStamp::of_bytes(&bytes);
    let patch = AnchorPatch {
        tag: anchor.to_string(),
        ops,
    };
    let latest = layer.lock().anchor(&canonical);
    if let Err(error) = anchors::verify(path, &patch, latest, current) {
        layer.lock().record_anchor_stale();
        return Some(Before::ShortCircuit(error.to_string()));
    }
    let Ok(original) = std::str::from_utf8(&bytes) else {
        return Some(Before::ShortCircuit(
            "Anchor edits require UTF-8 text.".into(),
        ));
    };
    if !visible(&ledger.call_id, original) {
        return Some(Before::ShortCircuit(
            "This anchor's full read is no longer in context. Re-read the file for a usable tag."
                .into(),
        ));
    }
    let normalized = original
        .strip_prefix('\u{feff}')
        .unwrap_or(original)
        .replace("\r\n", "\n");
    let (updated, pre_image) = match anchors::apply(&normalized, &patch.ops) {
        Ok(result) => result,
        Err(error) => return Some(Before::ShortCircuit(error.to_string())),
    };
    layer.lock().record_anchor_expansion();
    layer.add_saved(pre_image.saturating_sub(anchor.len() + patch.ops.len()));
    Some(Before::Rewrite(json!({
        "path": path,
        "edits": [{"oldText": original, "newText": updated}],
        "matchEntireFile": true,
    })))
}

/// Replays are ordered: every previous successful step reached the prompt.
pub fn observe_result(
    layer: &TokenEfficiency,
    tool: &str,
    args: &Value,
    text: &str,
    is_error: bool,
) -> After {
    if is_error {
        return After::Continue;
    }
    match observe_delivery(layer, tool, args, text, &Value::Null, "", |_| true) {
        After::Anchor(_) => After::Continue,
        other => other,
    }
}

fn incomplete(details: &Value, text: &str) -> bool {
    ["partial", "outline", "lines_truncated"]
        .iter()
        .any(|key| details.get(*key) == Some(&Value::Bool(true)))
        || ["search_complete", "counts_complete"]
            .iter()
            .any(|key| details.get(*key) == Some(&Value::Bool(false)))
        || [
            "truncation",
            "next_offset",
            "match_limit_reached",
            "result_limit_reached",
            "entry_limit_reached",
        ]
        .iter()
        .any(|key| details.get(*key).is_some_and(|value| !value.is_null()))
        || text.lines().next_back().is_some_and(|line| {
            line.starts_with('[')
                && (line.contains("lines elided")
                    || line.contains("limit reached")
                    || line.contains("Limit reached")
                    || line.contains("Use offset=")
                    || line.contains("Continue with offset=")
                    || line.contains("Some lines truncated"))
        })
        || text.starts_with("Read image file [")
}

/// `visible` checks the prior call's exact body, not just an ID that may have
/// survived compaction. Never dedupe a search that was itself minimized.
pub(super) fn observe_delivery(
    layer: &TokenEfficiency,
    tool: &str,
    args: &Value,
    text: &str,
    details: &Value,
    call_id: &str,
    visible: impl FnOnce(&str) -> bool,
) -> After {
    let settings = &layer.settings;
    if !settings.enabled {
        return After::Continue;
    }
    let read = tool == "read";
    let search = matches!(tool, "grep" | "find" | "ls");
    let fresh = args.get("fresh").and_then(Value::as_bool) == Some(true);
    if (read || search) && incomplete(details, text) {
        return After::Continue;
    }
    if settings.minimize_output
        && minimize::is_minimizable_tool(tool)
        && !(search && fresh)
        && let minimized @ After::Replace(_) = maybe_minimize(layer, text)
    {
        return minimized;
    }
    let dedupe = text.len() >= 64
        && if read {
            settings.read_dedupe
        } else {
            search && settings.search_cache
        };
    let anchor = read
        && settings.anchor_edits
        && !text.as_bytes().contains(&0)
        && text
            .match_indices('\r')
            .all(|(i, _)| text.as_bytes().get(i + 1) == Some(&b'\n'));
    if !dedupe && !anchor {
        return After::Continue;
    }
    let path = if read {
        let Some(path) = args.get("path").and_then(Value::as_str) else {
            return After::Continue;
        };
        // A selected window is not a byte snapshot of the file. Older tool
        // results and benchmark fixtures may not carry a structured partial flag.
        if ["limit", "ranges", "symbol"]
            .iter()
            .any(|key| args.get(*key).is_some_and(|v| !v.is_null()))
            || args
                .get("offset")
                .and_then(Value::as_u64)
                .is_some_and(|n| n > 1)
        {
            return After::Continue;
        }
        Some(
            layer
                .probe
                .canonicalize(Path::new(path.strip_suffix(":raw").unwrap_or(path))),
        )
    } else {
        None
    };
    let stamp = ContentStamp::of_bytes(text.as_bytes());
    let request = if dedupe {
        Request::new(tool, args, path.clone())
    } else {
        None
    };
    let mut cache = layer.lock();
    if let Some(key) = request
        && let Some(stub) = cache.observe(key, stamp, fresh, call_id, visible)
    {
        layer.add_saved(text.len() - stub.len());
        return After::Replace(stub);
    }
    if anchor && let Some(path) = path {
        cache.set_anchor(path, stamp, call_id);
        return After::Anchor(anchors::tag_of(&stamp.digest));
    }
    After::Continue
}

fn maybe_minimize(layer: &TokenEfficiency, text: &str) -> After {
    if text.len() <= layer.settings.minimize_over_bytes {
        return After::Continue;
    }
    let (out, stats) = minimize::minimize(text, layer.settings.minimize_max_bytes);
    if stats.saved() == 0 {
        return After::Continue;
    }
    layer.add_saved(stats.saved());
    After::Replace(out)
}

// ---- write invalidation -------------------------------------------------

/// A mutating tool changed `args.path`; drop everything that described the old
/// bytes.
pub fn note_write(layer: &TokenEfficiency, tool: &str, args: &Value) {
    if matches!(tool, "edit_many" | "ast_edit") {
        layer.invalidate_all();
        return;
    }
    if !matches!(tool, "write" | "edit") {
        return;
    }
    let Some(path) = args.get("path").and_then(Value::as_str) else {
        return;
    };
    let canonical = layer.probe.canonicalize(Path::new(path));
    layer.lock().invalidate_path(&canonical);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::token_efficiency::fsprobe::testing::FakeFs;

    fn layer_with(settings: TokenEfficiencySettings) -> (TokenEfficiency, Arc<FakeFs>) {
        let fs = Arc::new(FakeFs::new());
        let layer = TokenEfficiency::with_probe(settings, fs.clone());
        (layer, fs)
    }

    fn layer() -> (TokenEfficiency, Arc<FakeFs>) {
        layer_with(TokenEfficiencySettings::default())
    }

    fn read_args(path: &str) -> Value {
        json!({ "path": path })
    }

    // ---- read dedupe -----------------------------------------------------

    #[test]
    fn a_repeated_read_is_replaced_by_a_stub() {
        let (layer, fs) = layer();
        let body = "fn main() {}\n".repeat(40);
        fs.write("/a.rs", &body);
        layer.begin_turn(3);

        let first = observe_result(&layer, "read", &read_args("/a.rs"), &body, false);
        assert_eq!(
            first,
            After::Continue,
            "the first read must return the body"
        );

        let second = observe_result(&layer, "read", &read_args("/a.rs"), &body, false);
        match second {
            After::Replace(stub) => {
                assert!(stub.starts_with("[unchanged since turn 3,"), "got {stub:?}");
                assert!(stub.contains("sha "));
                assert!(stub.contains("fresh"));
                assert!(stub.len() < body.len());
            }
            other => panic!("expected a stub, got {other:?}"),
        }
    }

    #[test]
    fn an_edited_file_is_returned_in_full_again() {
        let (layer, fs) = layer();
        // Disk already contains the second version when the first result arrives.
        let old = "one\n".repeat(100);
        let new = "two\n".repeat(100);
        fs.write("/a.rs", &new);
        observe_result(&layer, "read", &read_args("/a.rs"), &old, false);
        let after_edit = observe_result(&layer, "read", &read_args("/a.rs"), &new, false);
        assert_eq!(
            after_edit,
            After::Continue,
            "changed content is never stubbed"
        );
    }

    #[test]
    fn a_write_tool_invalidates_before_the_next_read() {
        let (layer, fs) = layer();
        let body = "one\n".repeat(100);
        fs.write("/a.rs", &body);
        observe_result(&layer, "read", &read_args("/a.rs"), &body, false);
        note_write(&layer, "edit", &json!({ "path": "/a.rs" }));
        let next = observe_result(&layer, "read", &read_args("/a.rs"), &body, false);
        assert_eq!(next, After::Continue, "an edit must force a real re-read");
    }

    #[test]
    fn an_error_result_is_never_stubbed() {
        let (layer, fs) = layer();
        let body = "body\n".repeat(100);
        fs.write("/a.rs", &body);
        for tool in ["read", "grep"] {
            for (error, replaced) in [(true, false), (false, false), (true, false), (false, true)] {
                let after = observe_result(&layer, tool, &read_args("/a.rs"), &body, error);
                assert_eq!(matches!(after, After::Replace(_)), replaced);
            }
        }
    }

    #[test]
    fn a_fresh_read_escapes_the_stub() {
        let (layer, fs) = layer();
        let body = "body\n".repeat(100);
        fs.write("/a.rs", &body);
        observe_result(&layer, "read", &read_args("/a.rs"), &body, false);
        layer.begin_turn(1);
        let forced = observe_result(
            &layer,
            "read",
            &json!({"path":"/a.rs","fresh":true}),
            &body,
            false,
        );
        assert_eq!(forced, After::Continue);
        assert!(
            matches!(observe_result(&layer, "read", &read_args("/a.rs"), &body, false),
            After::Replace(stub) if stub.contains("turn 1"))
        );
    }

    #[test]
    fn a_ranged_read_does_not_collide_with_a_full_read() {
        let (layer, fs) = layer();
        let body = "same line\n".repeat(60);
        fs.write("/a.rs", &body);
        for args in [
            json!({"path":"/a.rs", "offset":2}),
            json!({"path":"/a.rs", "limit":60}),
            json!({"path":"/a.rs", "ranges":"1-60"}),
            json!({"path":"/a.rs", "symbol":"main"}),
        ] {
            assert_eq!(
                observe_result(&layer, "read", &args, &body, false),
                After::Continue
            );
            assert!(layer.lock().anchor(Path::new("/a.rs")).is_none());
        }
        assert_eq!(
            observe_result(&layer, "read", &read_args("/a.rs"), &body, false),
            After::Continue
        );
    }

    #[test]
    fn observation_never_rereads_file_bytes_or_probes_partial_results() {
        struct Probe;
        impl FileProbe for Probe {
            fn canonicalize(&self, path: &Path) -> PathBuf {
                assert_eq!(path, Path::new("a.rs"));
                path.to_owned()
            }
            fn read(&self, _: &Path, _: u64) -> Option<Vec<u8>> {
                panic!("post-execution dedupe must not read the file again")
            }
        }
        let layer =
            TokenEfficiency::with_probe(TokenEfficiencySettings::default(), Arc::new(Probe));
        let body = "same body\n".repeat(100);
        let page = json!({"path":"large.rs", "offset":500});
        assert_eq!(
            observe_result(&layer, "read", &page, &body, false),
            After::Continue
        );
        let args = read_args("a.rs");
        assert_eq!(
            observe_result(&layer, "read", &args, &body, false),
            After::Continue
        );
        assert!(matches!(
            observe_result(&layer, "read", &args, &body, false),
            After::Replace(_)
        ));
        let raw = json!({"path":"a.rs", "raw":true});
        assert_eq!(
            observe_result(&layer, "read", &raw, &body, false),
            After::Continue
        );
    }

    #[test]
    fn compaction_invalidates_every_stub() {
        let (layer, fs) = layer();
        let body = "body\n".repeat(100);
        fs.write("/a.rs", &body);
        observe_result(&layer, "read", &read_args("/a.rs"), &body, false);
        layer.invalidate_all();
        let next = observe_result(&layer, "read", &read_args("/a.rs"), &body, false);
        assert_eq!(
            next,
            After::Continue,
            "after compaction the body is gone from context"
        );
    }

    #[test]
    fn savings_are_reported_per_turn() {
        let (layer, fs) = layer();
        fs.write("/a.rs", &"x".repeat(2000));
        let body = "x".repeat(2000);
        observe_result(&layer, "read", &read_args("/a.rs"), &body, false);
        assert_eq!(layer.take_bytes_saved(), 0);

        let After::Replace(stub) =
            observe_result(&layer, "read", &read_args("/a.rs"), &body, false)
        else {
            panic!("expected a stub")
        };
        assert_eq!(layer.take_bytes_saved(), (body.len() - stub.len()) as u64);
        assert_eq!(layer.take_bytes_saved(), 0, "taking resets the counter");
    }

    #[test]
    fn read_dedupe_off_does_nothing() {
        let (layer, fs) = layer_with(TokenEfficiencySettings {
            read_dedupe: false,
            ..TokenEfficiencySettings::default()
        });
        let body = "body\n".repeat(100);
        fs.write("/a.rs", &body);
        observe_result(&layer, "read", &read_args("/a.rs"), &body, false);
        let again = observe_result(&layer, "read", &read_args("/a.rs"), &body, false);
        assert_eq!(again, After::Continue);
        assert!(layer.lock().anchor(Path::new("/a.rs")).is_some());
    }

    #[test]
    fn the_whole_layer_can_be_switched_off() {
        let (layer, fs) = layer_with(TokenEfficiencySettings {
            enabled: false,
            ..TokenEfficiencySettings::default()
        });
        fs.write("/a.rs", "body\n");
        observe_result(&layer, "read", &read_args("/a.rs"), "body\n", false);
        assert_eq!(
            observe_result(&layer, "read", &read_args("/a.rs"), "body\n", false),
            After::Continue
        );
        assert_eq!(
            intercept(&layer, "grep", &json!({"pattern": "x"})),
            Before::Continue
        );
    }

    // ---- anchors ---------------------------------------------------------

    #[test]
    fn an_anchor_edit_becomes_an_edits_array() {
        let (layer, fs) = layer();
        let body = "one\r\none\r\nthree";
        fs.write("/a.rs", body);
        let After::Anchor(tag) = observe_delivery(
            &layer,
            "read",
            &read_args("/a.rs"),
            body,
            &Value::Null,
            "read-1",
            |_| false,
        ) else {
            panic!("complete read did not expose an anchor");
        };

        let args = json!({
            "path": "/a.rs",
            "anchor": tag,
            "ops": "PUT 2.==2:\nTWO"
        });
        assert!(
            matches!(intercept_visible(&layer, "edit", &args, |_, _| false),
            Before::ShortCircuit(message) if message.contains("no longer in context"))
        );
        let before = intercept_visible(&layer, "edit", &args, |id, source| {
            id == "read-1" && source == body
        });
        match before {
            Before::Rewrite(args) => {
                assert!(args.get("anchor").is_none(), "the anchor must not survive");
                assert!(args.get("ops").is_none());
                let edits = args["edits"].as_array().expect("edits array");
                assert_eq!(edits.len(), 1);
                assert_eq!(edits[0]["oldText"], json!(body));
                assert_eq!(edits[0]["newText"], json!("one\nTWO\nthree"));
                assert_eq!(args["matchEntireFile"], true);
                assert_eq!(args["path"], json!("/a.rs"));
            }
            other => panic!("expected a rewrite, got {other:?}"),
        }
    }

    #[test]
    fn a_stale_anchor_is_refused_with_the_current_tag() {
        let (layer, fs) = layer();
        fs.write("/a.rs", "one\ntwo");
        observe_result(&layer, "read", &read_args("/a.rs"), "one\ntwo", false);
        // The file changes after the read.
        fs.write("/a.rs", "one\ntwo\nthree");

        let before = intercept(
            &layer,
            "edit",
            &json!({ "path": "/a.rs", "anchor": "0000", "ops": "PUT 1:\nONE" }),
        );
        match before {
            Before::ShortCircuit(message) => assert!(message.contains("stale"), "got {message}"),
            other => panic!("expected a refusal, got {other:?}"),
        }
        assert_eq!(layer.counters().anchor_stale, 1);
    }

    #[test]
    fn an_anchor_checks_delivered_bytes_even_when_the_length_is_unchanged() {
        let (layer, fs) = layer();
        fs.write("/a.rs", "two");
        observe_result(&layer, "read", &read_args("/a.rs"), "one", false);
        let tag = ContentStamp::of_bytes(b"one").digest.tag(4);
        let edit = json!({"path":"/a.rs", "anchor":tag, "ops":"PUT 1:\nONE"});
        assert!(matches!(
            intercept(&layer, "edit", &edit),
            Before::ShortCircuit(_)
        ));
        assert_eq!(layer.counters().anchor_stale, 1);
    }

    #[test]
    fn an_anchor_for_an_unread_file_is_refused() {
        let (layer, fs) = layer();
        fs.write("/never-read.rs", "x");
        let before = intercept(
            &layer,
            "edit",
            &json!({ "path": "/never-read.rs", "anchor": "abcd", "ops": "PUT 1:\ny" }),
        );
        match before {
            Before::ShortCircuit(message) => assert!(message.contains("has not been read")),
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    #[test]
    fn an_anchor_edit_to_a_missing_file_is_refused() {
        let (layer, _fs) = layer();
        let before = intercept(
            &layer,
            "edit",
            &json!({ "path": "/gone.rs", "anchor": "abcd", "ops": "PUT 1:\ny" }),
        );
        assert!(matches!(before, Before::ShortCircuit(_)));
    }

    #[test]
    fn a_plain_edit_is_left_alone() {
        let (layer, _fs) = layer();
        let args = json!({ "path": "/a.rs", "edits": [{ "oldText": "a", "newText": "b" }] });
        assert_eq!(intercept(&layer, "edit", &args), Before::Continue);
    }

    #[test]
    fn an_anchor_edit_saves_the_pre_image_bytes() {
        let (layer, fs) = layer();
        let body = "one\ntwo\nthree\nfour";
        fs.write("/a.rs", body);
        observe_result(&layer, "read", &read_args("/a.rs"), body, false);
        let tag = layer
            .lock()
            .anchor(Path::new("/a.rs"))
            .expect("ledger")
            .stamp
            .digest
            .tag(4);
        layer.take_bytes_saved();

        let ops = "PUT 2.==3:\nTWO\nTHREE";
        intercept(
            &layer,
            "edit",
            &json!({ "path": "/a.rs", "anchor": tag, "ops": ops }),
        );
        // The model sent the header plus the new text; it did not send
        // "two\nthree". That difference is the saving.
        let saved = layer.take_bytes_saved();
        assert!(saved > 0, "the pre-image it did not send must be counted");
    }

    #[test]
    fn anchor_edits_off_leaves_the_call_alone() {
        let (layer, fs) = layer_with(TokenEfficiencySettings {
            anchor_edits: false,
            ..TokenEfficiencySettings::default()
        });
        fs.write("/a.rs", "one");
        observe_result(&layer, "read", &read_args("/a.rs"), "one", false);
        let before = intercept(
            &layer,
            "edit",
            &json!({ "path": "/a.rs", "anchor": "abcd", "ops": "PUT 1:\nx" }),
        );
        assert_eq!(before, Before::Continue);
    }

    // ---- search ----------------------------------------------------------

    #[test]
    fn searches_execute_before_deduplication_and_report_new_files() {
        let (layer, _) = layer();
        let args = json!({"pattern":"fn", "path":"src"});
        let old = "a.rs:1:fn main() {}\n".repeat(20);
        let new = format!("{old}new.rs:1:fn main() {{}}");
        for tool in ["grep", "find", "ls"] {
            for (body, duplicate) in [(&old, false), (&old, true), (&new, false), (&new, true)] {
                assert_eq!(intercept(&layer, tool, &args), Before::Continue);
                let result = observe_result(&layer, tool, &args, body, false);
                assert_eq!(matches!(result, After::Replace(_)), duplicate);
            }
        }
        assert_eq!(layer.counters().search_invalidated, 3);
    }

    #[test]
    fn incomplete_results_never_seed_or_consume_a_hit() {
        let (layer, _) = layer();
        let args = json!({"path":"a.rs"});
        let body = "foo\n".repeat(100);
        for (tool, details) in [
            ("read", json!({"partial":true})),
            ("read", json!({"outline":true})),
            ("read", json!({"truncation":{"truncated":true}})),
            ("grep", json!({"search_complete":false})),
            ("grep", json!({"counts_complete":false})),
            ("grep", json!({"match_limit_reached":100})),
            ("grep", json!({"lines_truncated":true})),
            ("grep", json!({"next_offset":100})),
            ("find", json!({"result_limit_reached":100})),
            ("ls", json!({"entry_limit_reached":100})),
        ] {
            layer.invalidate_all();
            for meta in [&details, &Value::Null, &details] {
                let outcome = observe_delivery(&layer, tool, &args, &body, meta, "id", |_| true);
                if tool == "read" && meta.is_null() {
                    assert!(matches!(outcome, After::Anchor(_)));
                } else {
                    assert_eq!(outcome, After::Continue);
                }
            }
        }
        for notice in [
            "lines elided",
            "100 matches limit reached",
            "Continue with offset=20",
        ] {
            let text = format!("{body}\n[{notice}]");
            for _ in 0..2 {
                assert_eq!(
                    observe_result(&layer, "grep", &args, &text, false),
                    After::Continue
                );
            }
        }
    }

    #[test]
    fn a_fresh_search_resends_the_unminimized_result() {
        let (layer, _) = layer();
        let text = "a.rs:1:match\n".repeat(1000);
        let args = json!({"pattern":"match"});
        assert!(matches!(
            observe_result(&layer, "grep", &args, &text, false),
            After::Replace(_)
        ));
        let fresh = json!({"pattern":"match", "fresh":true});
        assert_eq!(
            observe_result(&layer, "grep", &fresh, &text, false),
            After::Continue
        );
        assert_eq!(layer.counters().search_hits, 0);
    }

    #[test]
    fn search_arguments_and_pages_have_independent_histories() {
        let (layer, _) = layer();
        let text = "src/a.rs:1:one\n".repeat(20);
        for args in [
            json!({"pattern":"one"}),
            json!({"pattern":"one","offset":1}),
            json!({"pattern":"one","context":1}),
            json!({"pattern":"one","beforeContext":2}),
            json!({"pattern":"one","afterContext":2}),
            json!({"pattern":"one","mode":"files"}),
            json!({"pattern":"one","mode":"count"}),
            json!({"pattern":"one","limit":250}),
            json!({"pattern":"one","ignoreCase":true}),
            json!({"pattern":"one","literal":true}),
            json!({"pattern":"one","glob":"*.rs"}),
            json!({"pattern":"one","path":"src"}),
            json!({"pattern":"other"}),
        ] {
            assert_eq!(
                observe_result(&layer, "grep", &args, &text, false),
                After::Continue
            );
            assert!(matches!(
                observe_result(&layer, "grep", &args, &text, false),
                After::Replace(_)
            ));
        }
    }

    // ---- minimization ----------------------------------------------------

    #[test]
    fn noisy_bash_output_is_minimized_and_measured() {
        let (layer, _fs) = layer();
        let text = format!("{}\nDone\n", "Compiling a".repeat_same(400));
        let after = observe_result(&layer, "bash", &json!({}), &text, false);
        match after {
            After::Replace(out) => {
                assert!(out.len() < text.len());
                assert!(out.contains("×400") || out.contains("×"));
            }
            other => panic!("expected minimization, got {other:?}"),
        }
        assert!(layer.take_bytes_saved() > 0);
    }

    #[test]
    fn small_output_is_untouched() {
        let (layer, _fs) = layer();
        assert_eq!(
            observe_result(&layer, "bash", &json!({}), "ok\n", false),
            After::Continue
        );
    }

    #[test]
    fn read_output_is_never_minimized() {
        let (layer, fs) = layer();
        let body = "x\n".repeat(5000);
        fs.write("/big.txt", &body);
        let after = observe_result(&layer, "read", &read_args("/big.txt"), &body, false);
        assert_eq!(
            after,
            After::Continue,
            "read's own truncation is authoritative"
        );
    }

    #[test]
    fn minimize_off_leaves_output_alone() {
        let (layer, _fs) = layer_with(TokenEfficiencySettings {
            minimize_output: false,
            ..TokenEfficiencySettings::default()
        });
        let text = "y\n".repeat(5000);
        assert_eq!(
            observe_result(&layer, "bash", &json!({}), &text, false),
            After::Continue
        );
    }

    /// `"s".repeat(n)` joined by newlines, without pulling in a helper crate.
    trait RepeatSame {
        fn repeat_same(self, count: usize) -> String;
    }

    impl RepeatSame for &str {
        fn repeat_same(self, count: usize) -> String {
            (0..count).map(|_| self).collect::<Vec<_>>().join("\n")
        }
    }
}
