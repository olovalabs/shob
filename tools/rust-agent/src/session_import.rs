use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, NaiveDateTime};
use serde_json::{Map, Value, json};
use tempfile::NamedTempFile;

const MAX_INPUT: u64 = 64 * 1024 * 1024;
const MAX_LINE: u64 = 16 * 1024 * 1024;
const MAX_OUTPUT: usize = 128 * 1024 * 1024;
const MAX_ENTRIES: usize = 100_000;
const MAX_TAIL_STEPS: usize = 1_000_000;
const JS_MAX_INTEGER: i64 = (1 << 53) - 1;

/// Convert only durable history. Do not recreate operations, tool approvals, or provider state.
/// The destination directory must exist; a destination file (including a symlink) is never replaced.
pub(crate) fn import_pi_session(source: &Path, target: &Path, cwd: &Path) -> Result<()> {
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    match target.symlink_metadata() {
        Ok(_) => bail!("session import target already exists: {}", target.display()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err).context("inspect session import target"),
    }
    ensure!(
        source.metadata()?.is_file(),
        "Pi session source is not a regular file"
    );
    let file =
        File::open(source).with_context(|| format!("open Pi session {}", source.display()))?;
    let before = file.metadata()?;
    ensure!(
        before.is_file() && before.len() <= MAX_INPUT,
        "invalid or oversized Pi session source"
    );
    let mut input = BufReader::new(&file).take(MAX_INPUT + 1);
    let mut temp = NamedTempFile::new_in(parent).context("stage Rust session import")?;
    let mut output = Output {
        writer: BufWriter::new(temp.as_file_mut()),
        remaining: MAX_OUTPUT,
    };
    convert(&mut input, &mut output, cwd, named_session_id(target))?;
    let after = file.metadata()?;
    ensure!(input.limit() > 0, "Pi session exceeds the input size limit");
    ensure!(
        before.len() == after.len() && before.modified()? == after.modified()?,
        "Pi session changed during import"
    );
    output.flush()?;
    drop(output);
    temp.as_file().sync_all()?;
    temp.persist_noclobber(target)
        .with_context(|| format!("publish imported session {}", target.display()))?;
    Ok(())
}

struct Output<W> {
    writer: W,
    remaining: usize,
}

impl<W: Write> Write for Output<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.remaining {
            return Err(io::Error::other(
                "Rust session exceeds the import output size limit",
            ));
        }
        let written = self.writer.write(bytes)?;
        self.remaining -= written;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.writer.flush()
    }
}

fn line(output: &mut impl Write, value: &Value) -> Result<()> {
    serde_json::to_writer(&mut *output, value)?;
    output.write_all(b"\n")?;
    Ok(())
}

fn read_record(
    input: &mut impl BufRead,
    buf: &mut Vec<u8>,
    number: usize,
) -> Result<Option<Map<String, Value>>> {
    buf.clear();
    if input.take(MAX_LINE + 1).read_until(b'\n', buf)? == 0 {
        return Ok(None);
    }
    ensure!(
        buf.len() as u64 <= MAX_LINE,
        "Pi session line {number} exceeds the line size limit"
    );
    ensure!(
        buf.ends_with(b"\n"),
        "Pi session line {number} is unterminated"
    );
    serde_json::from_slice(buf)
        .with_context(|| format!("parse Pi session line {number}"))
        .map(Some)
}

// The native repository resolves paths by the ID suffix in its timestamped filenames.
fn named_session_id(target: &Path) -> Option<&str> {
    let (stamp, id) = target
        .file_name()?
        .to_str()?
        .strip_suffix(".jsonl")?
        .split_once('_')?;
    NaiveDateTime::parse_from_str(stamp, "%Y-%m-%dT%H-%M-%S-%3fZ").ok()?;
    Some(id)
}

fn convert(
    input: &mut impl BufRead,
    output: &mut impl Write,
    cwd: &Path,
    expected_id: Option<&str>,
) -> Result<()> {
    let mut buf = Vec::new();
    let mut number = 1;
    let mut header = read_record(input, &mut buf, number)?.context("empty Pi session")?;
    let slot_title = if string(&header, "type")? == "title" {
        ensure!(
            header.get("v").and_then(Value::as_u64) == Some(1),
            "unsupported Pi title slot version"
        );
        timestamp(&header, "updatedAt")?;
        string(&header, "pad")?;
        if let Some(source) = header.get("source") {
            ensure!(
                matches!(source.as_str(), Some("auto" | "user")),
                "invalid Pi title source"
            );
        }
        let title = string(&header, "title")?.to_owned();
        number += 1;
        header = read_record(input, &mut buf, number)?.context("missing Pi session header")?;
        Some(title)
    } else {
        None
    };
    ensure!(
        string(&header, "type")? == "session"
            && header.get("version").and_then(Value::as_u64) == Some(3),
        "expected a Pi v3 session header"
    );
    let id = nonempty(&header, "id")?;
    ensure!(
        expected_id.is_none_or(|expected| expected == id),
        "Pi session header ID does not match the target filename"
    );
    let source_cwd = Path::new(nonempty(&header, "cwd")?);
    ensure!(
        source_cwd.is_absolute() && cwd.is_absolute(),
        "session working directories must be absolute"
    );
    let resolved_cwd = fs::canonicalize(cwd).context("resolve requested working directory")?;
    ensure!(
        resolved_cwd.is_dir(),
        "requested working directory is not a directory"
    );
    ensure!(
        fs::canonicalize(source_cwd).context("resolve Pi session working directory")?
            == resolved_cwd,
        "Pi session cwd does not match the requested working directory"
    );
    ensure!(
        empty_array(header.get("additionalDirectories")),
        "cannot import a multi-root Pi session"
    );
    let mut native = json!({
        "kind": "header", "version": 4,
        "id": id, "createdAt": timestamp(&header, "timestamp")?,
        "cwd": cwd.to_str().context("working directory is not UTF-8")?,
    });
    if let Some(parent) = optional_string(header.get("parentSession"), "parentSession")? {
        ensure!(!parent.is_empty(), "invalid parentSession");
        let key = if Path::new(parent).is_absolute() {
            "legacyParentSessionPath"
        } else {
            "parentSessionId"
        };
        native[key] = json!(parent);
    }
    line(output, &native)?;
    let mut seq = 1;
    let title = match slot_title.as_deref() {
        Some(title) => Some(title),
        None => optional_string(header.get("title"), "title")?,
    };
    if let Some(title) = title.filter(|title| !title.is_empty()) {
        line(
            output,
            &json!({"kind": "fact", "seq": seq, "fact": "name", "name": title}),
        )?;
        seq += 1;
    }

    let mut graph = Graph::default();
    let mut leaf = None;
    let mut last_self_selected = None;
    loop {
        number += 1;
        let Some(record) = read_record(input, &mut buf, number)? else {
            break;
        };
        ensure!(
            graph.nodes.len() < MAX_ENTRIES,
            "Pi session exceeds the entry count limit"
        );
        let (id, selected) = graph
            .append(record, output, &mut seq)
            .with_context(|| format!("import Pi session line {number}"))?;
        if selected.as_deref() == Some(id.as_str()) {
            last_self_selected = Some(id);
        }
        leaf = selected;
    }
    // Pi only validates the last captured leaf, with a documented fallback for a stale ID.
    let leaf = leaf
        .as_deref()
        .filter(|id| graph.ids.contains_key(*id))
        .or_else(|| leaf.as_ref().and(last_self_selected.as_deref()));
    line(
        output,
        &json!({"kind": "lane", "seq": seq, "lane": "main", "leafId": leaf}),
    )
}

#[derive(Default)]
struct Graph {
    ids: HashMap<String, usize>,
    nodes: Vec<Node>,
    tail_steps: usize,
}

struct Node {
    parent: Option<usize>,
    message: Option<Value>,
    fallback_model: bool,
}

impl Graph {
    fn append(
        &mut self,
        mut record: Map<String, Value>,
        output: &mut impl Write,
        seq: &mut u64,
    ) -> Result<(String, Option<String>)> {
        let id = nonempty(&record, "id")?.to_owned();
        ensure!(!self.ids.contains_key(&id), "duplicate entry ID {id}");
        let parent_id = record.remove("parentId").context("missing parentId")?;
        let parent = self.index(optional_string(Some(&parent_id), "parentId")?)?;
        let selected = match record.get("activeLeafId") {
            None => Some(id.clone()),
            value => optional_string(value, "activeLeafId")?.map(str::to_owned),
        };
        ensure!(selected.as_deref() != Some(""), "empty activeLeafId");
        let at = timestamp(&record, "timestamp")?;
        let kind = take(&mut record, "type")?;
        let kind = kind.as_str().context("invalid entry type")?;
        let mut native = json!({"kind": "entry", "lane": null, "type": kind,
            "seq": *seq, "id": id, "parentId": parent_id, "timestamp": at});
        let mut message = None;
        let mut fallback_model = false;
        let mut label = None;
        let mut tail = None;
        match kind {
            "message" => {
                entry_keys(&record, &["message"])?;
                let converted = convert_message(take(&mut record, "message")?)?;
                if pi_empty_error(&converted) {
                    // Pi preserves this in its transcript but removes it from provider context.
                    archive(&mut native, "empty-assistant-error", Some(converted));
                } else {
                    native["message"] = converted;
                }
            }
            "model_change" => {
                entry_keys(
                    &record,
                    &["model", "role", "resolvedModelIsFallback", "fallback"],
                )?;
                let model = nonempty(&record, "model")?;
                let (provider, model_id) = model
                    .split_once('/')
                    .context("expected provider/model in Pi model change")?;
                ensure!(
                    !provider.is_empty() && !model_id.is_empty(),
                    "invalid provider/model in Pi model change"
                );
                let role = optional_string(record.get("role"), "role")?.unwrap_or("default");
                let fallback = optional_bool(
                    record.get("resolvedModelIsFallback"),
                    "resolvedModelIsFallback",
                )?;
                fallback_model = role == "fallback" || fallback;
                if role == "default" && !fallback_model {
                    native["provider"] = json!(provider);
                    native["modelId"] = json!(model_id);
                } else {
                    archive(
                        &mut native,
                        "model_change",
                        Some(json!({"model": model, "role": role, "fallback": fallback_model})),
                    );
                }
            }
            "thinking_level_change" => {
                entry_keys(&record, &["thinkingLevel", "configured"])?;
                let level =
                    optional_string(record.get("thinkingLevel"), "thinkingLevel")?.unwrap_or("off");
                let configured =
                    optional_string(record.get("configured"), "configured")?.unwrap_or(level);
                if parent.is_some_and(|p| self.nodes[p].fallback_model)
                    || level != configured
                    || !matches!(
                        level,
                        "off" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max"
                    )
                {
                    archive(
                        &mut native,
                        kind,
                        Some(json!({"thinkingLevel": level, "configured": configured})),
                    );
                } else {
                    native["thinkingLevel"] = json!(level);
                }
            }
            "compaction" => {
                entry_keys(
                    &record,
                    &[
                        "summary",
                        "shortSummary",
                        "firstKeptEntryId",
                        "tokensBefore",
                        "details",
                        "preserveData",
                        "fromExtension",
                        "warning",
                        "tokensAfter",
                        "method",
                        "idle",
                        "providerReplayThroughEntryId",
                    ],
                )?;
                ensure!(
                    empty_object(record.get("preserveData"))
                        && !present(record.get("providerReplayThroughEntryId")),
                    "unsupported Pi compaction replay payload"
                );
                ensure!(
                    !optional_bool(record.get("fromExtension"), "fromExtension")?,
                    "unsupported extension compaction"
                );
                let method = optional_string(record.get("method"), "method")?;
                ensure!(
                    matches!(method, None | Some("soft" | "handoff")),
                    "unsupported Pi compaction method"
                );
                let from = string(&record, "firstKeptEntryId")?;
                let mut retained = Vec::new();
                if !from.is_empty() {
                    let start = self.index(Some(from))?.expect("non-null entry ID");
                    ensure!(
                        self.branch_tail(parent, start, &mut retained)?,
                        "compaction firstKeptEntryId is not an ancestor"
                    );
                }
                native["summary"] = json!(string(&record, "summary")?);
                native["tokensBefore"] = json!(integer(&record, "tokensBefore")?);
                copy_summary_details(&mut record, &mut native)?;
                tail = Some(retained);
            }
            "branch_summary" => {
                entry_keys(&record, &["fromId", "summary", "details", "fromExtension"])?;
                ensure!(
                    !optional_bool(record.get("fromExtension"), "fromExtension")?,
                    "unsupported extension branch summary"
                );
                let summary = string(&record, "summary")?;
                let from = nonempty(&record, "fromId")?;
                native["fromId"] = json!(from);
                native["summary"] = json!(summary);
                if !summary.is_empty() {
                    message = Some(
                        json!({"kind": "custom", "role": "branchSummary", "content": [],
                        "timestamp": at, "data": {"summary": summary, "fromId": from}}),
                    );
                }
                copy_summary_details(&mut record, &mut native)?;
            }
            "label" => {
                entry_keys(&record, &["targetId", "label"])?;
                let target = nonempty(&record, "targetId")?;
                self.index(Some(target))?;
                label = Some(json!({"kind": "fact", "fact": "label", "targetId": target,
                    "label": optional_string(record.get("label"), "label")?}));
                archive(&mut native, kind, None);
            }
            "title_change" => {
                entry_keys(&record, &["title", "previousTitle", "source", "trigger"])?;
                archive(
                    &mut native,
                    kind,
                    Some(json!({"title": string(&record, "title")?})),
                );
            }
            "model_usage" => {
                // Off-transcript accounting remains inspectable without inventing a native run.
                entry_keys(
                    &record,
                    &[
                        "purpose",
                        "role",
                        "api",
                        "provider",
                        "model",
                        "usage",
                        "stopReason",
                        "errorMessage",
                        "cacheRefresh",
                        "duration",
                        "ttft",
                        "judgment",
                        "completion",
                    ],
                )?;
                for key in ["id", "timestamp", "activeLeafId", "runtime"] {
                    record.remove(key);
                }
                archive(&mut native, kind, Some(Value::Object(record)));
            }
            "custom" => {
                entry_keys(&record, &["customType", "data"])?;
                let custom = string(&record, "customType")?;
                match custom {
                    // These Pi records either describe a previous process or carry private/live
                    // request state. Keep their position, but never expose their payload to Rust.
                    "session_activation"
                    | "session_exit"
                    | "date-cwd-reminder"
                    | "committed-head"
                    | "tool_execution_start"
                    | "tool_approval_requested"
                    | "tool_approval_resolved" => {
                        archive(&mut native, custom, None);
                    }
                    _ => bail!("unsupported Pi custom entry {custom:?}"),
                }
            }
            _ => bail!("unsupported Pi entry type {kind:?}"),
        }
        if let Some(retained) = tail {
            // Only the small entry header is buffered. The retained messages already live in the
            // graph and can be serialized by reference even when several compactions retain them.
            output.write_all(b"{\"retainedTail\":[")?;
            for (offset, idx) in retained.into_iter().rev().enumerate() {
                if offset != 0 {
                    output.write_all(b",")?;
                }
                serde_json::to_writer(
                    &mut *output,
                    self.nodes[idx]
                        .message
                        .as_ref()
                        .expect("tail node contains a message"),
                )?;
            }
            output.write_all(b"],")?;
            output.write_all(&serde_json::to_vec(&native)?[1..])?;
            output.write_all(b"\n")?;
        } else {
            line(output, &native)?;
        }
        if kind == "message" {
            message = native
                .as_object_mut()
                .and_then(|entry| entry.remove("message"));
        }
        *seq += 1;
        if let Some(mut fact) = label {
            fact["seq"] = json!(*seq);
            line(output, &fact)?;
            *seq += 1;
        }
        self.ids.insert(id.clone(), self.nodes.len());
        self.nodes.push(Node {
            parent,
            message,
            fallback_model,
        });
        Ok((id, selected))
    }

    fn index(&self, id: Option<&str>) -> Result<Option<usize>> {
        id.map(|id| {
            self.ids
                .get(id)
                .copied()
                .with_context(|| format!("unknown prior entry ID {id:?}"))
        })
        .transpose()
    }

    fn branch_tail(
        &mut self,
        mut next: Option<usize>,
        start: usize,
        retained: &mut Vec<usize>,
    ) -> Result<bool> {
        while let Some(idx) = next {
            // A migrated tree can contain many overlapping retained tails. Bound the work even
            // if almost all visited entries are context-invisible and emit no output bytes.
            self.tail_steps += 1;
            ensure!(
                self.tail_steps <= MAX_TAIL_STEPS,
                "Pi session exceeds the retained-tail traversal limit"
            );
            let node = &self.nodes[idx];
            if node.message.is_some() {
                retained.push(idx);
            }
            if idx == start {
                return Ok(true);
            }
            if idx < start {
                return Ok(false);
            }
            next = node.parent;
        }
        Ok(false)
    }
}

fn archive(native: &mut Value, source_type: &str, data: Option<Value>) {
    native["type"] = json!("custom");
    native["customType"] = json!(format!("pi-import-v1:{source_type}"));
    if let Some(data) = data {
        native["data"] = data;
    }
}

fn copy_summary_details(record: &mut Map<String, Value>, native: &mut Value) -> Result<()> {
    if let Some(details) = record.remove("details").filter(|v| !v.is_null()) {
        let obj = details.as_object().context("invalid Pi summary details")?;
        keys(obj, &["readFiles", "modifiedFiles"], &[])?;
        for value in obj.values() {
            ensure!(
                value
                    .as_array()
                    .is_some_and(|paths| paths.iter().all(Value::is_string)),
                "invalid Pi summary file list"
            );
        }
        native["details"] = details;
    }
    Ok(())
}

fn convert_message(value: Value) -> Result<Value> {
    let Value::Object(mut msg) = value else {
        bail!("invalid Pi message")
    };
    integer(&msg, "timestamp")?;
    let role = match string(&msg, "role")? {
        "user" => "user",
        "assistant" => "assistant",
        "toolResult" => "tool_result",
        unsupported => bail!("unsupported Pi message role {unsupported:?}"),
    };
    let keep: &[&str] = match role {
        "user" => {
            for field in ["liveSteered", "steering"] {
                ensure!(
                    !optional_bool(msg.get(field), field)?,
                    "unsupported Pi user message {field}"
                );
            }
            for field in ["richText", "providerPayload", "historyRewriteAt"] {
                ensure!(
                    !present(msg.get(field)),
                    "unsupported Pi user message {field}"
                );
            }
            keys(
                &msg,
                &["role", "content", "timestamp"],
                &[
                    "attribution",
                    "parentIrc",
                    "synthetic",
                    "duringLiveCall",
                    "liveSteered",
                    "steering",
                    "richText",
                    "providerPayload",
                    "historyRewriteAt",
                ],
            )?;
            &["role", "content", "timestamp"]
        }
        "assistant" => {
            for field in ["api", "provider", "model"] {
                nonempty(&msg, field)?;
            }
            for field in [
                "responseId",
                "responseModel",
                "upstreamModel",
                "errorMessage",
                "rawStopReason",
            ] {
                optional_string(msg.get(field), field)?;
            }
            optional_bool(msg.get("endTurn"), "endTurn")?;
            validate_usage(msg.get("usage").context("missing usage")?)?;
            let stop = string(&msg, "stopReason")?;
            let stop = match stop {
                "stop" => "stop",
                "length" => "length",
                "toolUse" => "tooluse",
                "error" => "error",
                "aborted" => "aborted",
                _ => bail!("unsupported Pi assistant stop reason {stop:?}"),
            };
            let keep = &[
                "role",
                "content",
                "timestamp",
                "api",
                "provider",
                "model",
                "responseId",
                "responseModel",
                "usage",
                "stopReason",
                "errorMessage",
                "rawStopReason",
                "endTurn",
            ];
            keys(
                &msg,
                keep,
                &[
                    "credentialId",
                    "contextSnapshot",
                    "responseId",
                    "requestId",
                    "refusalTimeline",
                    "upstreamProvider",
                    "upstreamModel",
                    "serviceTier",
                    "elidedOutputTokens",
                    "stopDetails",
                    "errorClassificationMessage",
                    "requestBodyReadTimeoutFullReplay",
                    "errorStatus",
                    "errorId",
                    "errorModelScoped",
                    "errorFromAgentLoop",
                    "errorInternal",
                    "disabledFeatures",
                    "inputTransformations",
                    "demotedReasoningBlocks",
                    "duration",
                    "ttft",
                    "completedAt",
                    "providerRetries",
                    "longestSilenceMs",
                ],
            )?;
            msg.insert("stopReason".into(), json!(stop));
            if !present(msg.get("responseModel")) {
                if let Some(upstream_model) = msg.remove("upstreamModel") {
                    msg.insert("responseModel".into(), upstream_model);
                }
            }
            keep
        }
        "tool_result" => {
            nonempty(&msg, "toolCallId")?;
            nonempty(&msg, "toolName")?;
            ensure!(
                msg.get("isError").is_some_and(Value::is_boolean),
                "invalid tool result isError"
            );
            if let Some(usage) = msg.get("usage").filter(|v| !v.is_null()) {
                validate_usage(usage)?;
            }
            let keep = &[
                "role",
                "content",
                "timestamp",
                "toolCallId",
                "toolName",
                "isError",
                "details",
                "usage",
            ];
            keys(
                &msg,
                keep,
                &[
                    "attribution",
                    "prunedAt",
                    "collapsedStub",
                    "useless",
                    "noop",
                ],
            )?;
            keep
        }
        _ => unreachable!(),
    };
    let content = msg.get_mut("content").context("missing message content")?;
    if role != "user" || !content.is_string() {
        let blocks = content.as_array_mut().context("invalid message content")?;
        for block in blocks {
            convert_block(block, role == "assistant")?;
        }
    }
    msg.retain(|key, _| keep.contains(&key.as_str()));
    msg.insert("kind".into(), json!(role));
    Ok(Value::Object(msg))
}

fn pi_empty_error(message: &Value) -> bool {
    message["role"] == "assistant"
        && message["stopReason"] == "error"
        && message["content"].as_array().is_some_and(|blocks| {
            !blocks.iter().any(|block| {
                let nonblank =
                    |field: &str| block[field].as_str().is_some_and(|s| !s.trim().is_empty());
                match block["type"].as_str() {
                    Some("text") => nonblank("text"),
                    Some("thinking") => nonblank("thinking") || nonblank("thinkingSignature"),
                    _ => true,
                }
            })
        })
}

fn convert_block(block: &mut Value, assistant: bool) -> Result<()> {
    let obj = block.as_object_mut().context("invalid content block")?;
    match string(obj, "type")? {
        "text" => {
            keys(obj, &["type", "text", "textSignature"], &[])?;
            string(obj, "text")?;
            optional_string(obj.get("textSignature"), "textSignature")?;
        }
        "image" => {
            keys(obj, &["type", "data", "mimeType"], &[])?;
            nonempty(obj, "data")?;
            nonempty(obj, "mimeType")?;
        }
        "thinking" if assistant => {
            keys(
                obj,
                &[
                    "type",
                    "thinking",
                    "thinkingSignature",
                    "duration",
                    "durationMs",
                    "redacted",
                ],
                &["itemId", "summary"],
            )?;
            string(obj, "thinking")?;
            optional_string(obj.get("thinkingSignature"), "thinkingSignature")?;
            optional_bool(obj.get("redacted"), "redacted")?;
            ensure!(
                !(obj.contains_key("duration") && obj.contains_key("durationMs")),
                "ambiguous thinking duration"
            );
            if let Some(duration) = obj.remove("duration") {
                let ms = duration
                    .as_f64()
                    .filter(|v| (0.0..=JS_MAX_INTEGER as f64).contains(v))
                    .context("invalid thinking duration")?;
                obj.insert("durationMs".into(), json!(ms.round() as u64));
            }
            if present(obj.get("durationMs")) {
                integer(obj, "durationMs")?;
            }
            obj.remove("summary");
            obj.remove("itemId");
        }
        "redactedThinking" if assistant => {
            keys(obj, &["type", "data"], &[])?;
            let signature = take(obj, "data")?;
            ensure!(signature.is_string(), "invalid redacted thinking data");
            *block = json!({"type": "thinking", "thinking": "", "thinkingSignature": signature, "redacted": true});
        }
        "toolCall" if assistant => {
            keys(
                obj,
                &[
                    "type",
                    "id",
                    "name",
                    "arguments",
                    "thoughtSignature",
                    "namespace",
                ],
                &["intent"],
            )?;
            nonempty(obj, "id")?;
            nonempty(obj, "name")?;
            ensure!(
                obj.get("arguments").is_some_and(Value::is_object),
                "invalid tool call arguments"
            );
            optional_string(obj.get("thoughtSignature"), "thoughtSignature")?;
            optional_string(obj.get("namespace"), "namespace")?;
            obj.remove("intent");
        }
        kind => bail!("unsupported Pi content block {kind:?}"),
    }
    Ok(())
}

fn validate_usage(value: &Value) -> Result<()> {
    let usage = value.as_object().context("invalid usage")?;
    // Native usage counters are accumulated as i64, so guard both per-turn and
    // cumulative arithmetic within the journal's entry-count bound.
    for field in [
        "input",
        "output",
        "cacheRead",
        "cacheWrite",
        "totalTokens",
        "cacheWrite1h",
        "reasoning",
    ] {
        if !matches!(field, "cacheWrite1h" | "reasoning") || present(usage.get(field)) {
            ensure!(
                integer(usage, field)? <= i64::MAX / (MAX_ENTRIES as i64 * 16),
                "oversized usage {field}"
            );
        }
    }
    let cost = usage
        .get("cost")
        .and_then(Value::as_object)
        .context("invalid usage cost")?;
    for field in ["input", "output", "cacheRead", "cacheWrite", "total"] {
        ensure!(
            cost.get(field)
                .and_then(Value::as_f64)
                .is_some_and(|v| v >= 0.0),
            "invalid usage cost {field}"
        );
    }
    Ok(())
}

fn entry_keys(value: &Map<String, Value>, allowed: &[&str]) -> Result<()> {
    keys(
        value,
        allowed,
        &["id", "timestamp", "runtime", "activeLeafId"],
    )
}

fn keys(value: &Map<String, Value>, allowed: &[&str], metadata: &[&str]) -> Result<()> {
    for key in value.keys() {
        ensure!(
            allowed.contains(&key.as_str()) || metadata.contains(&key.as_str()),
            "unsupported Pi field {key:?}"
        );
    }
    Ok(())
}

fn take(value: &mut Map<String, Value>, field: &str) -> Result<Value> {
    value
        .remove(field)
        .with_context(|| format!("missing {field}"))
}

fn string<'a>(value: &'a Map<String, Value>, field: &str) -> Result<&'a str> {
    value
        .get(field)
        .and_then(Value::as_str)
        .with_context(|| format!("invalid {field}"))
}

fn nonempty<'a>(value: &'a Map<String, Value>, field: &str) -> Result<&'a str> {
    let s = string(value, field)?;
    ensure!(!s.is_empty(), "empty {field}");
    Ok(s)
}

fn optional_string<'a>(value: Option<&'a Value>, field: &str) -> Result<Option<&'a str>> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_str()
            .map(Some)
            .with_context(|| format!("invalid {field}")),
    }
}

fn optional_bool(value: Option<&Value>, field: &str) -> Result<bool> {
    match value {
        None => Ok(false),
        Some(value) => value.as_bool().with_context(|| format!("invalid {field}")),
    }
}

fn integer(value: &Map<String, Value>, field: &str) -> Result<i64> {
    value
        .get(field)
        .and_then(Value::as_i64)
        .filter(|n| (0..=JS_MAX_INTEGER).contains(n))
        .with_context(|| format!("invalid {field}"))
}

fn timestamp(value: &Map<String, Value>, field: &str) -> Result<i64> {
    let ms = DateTime::parse_from_rfc3339(string(value, field)?)
        .with_context(|| format!("invalid {field}"))?
        .timestamp_millis();
    ensure!((0..=JS_MAX_INTEGER).contains(&ms), "invalid {field}");
    Ok(ms)
}

fn present(value: Option<&Value>) -> bool {
    value.is_some_and(|v| !v.is_null())
}

fn empty_object(value: Option<&Value>) -> bool {
    !present(value) || value.and_then(Value::as_object).is_some_and(Map::is_empty)
}

fn empty_array(value: Option<&Value>) -> bool {
    !present(value) || value.and_then(Value::as_array).is_some_and(Vec::is_empty)
}

#[cfg(test)]
mod tests {
    use super::*;

    const AT: &str = "2027-01-01T23:09:47.098Z";

    fn header(cwd: &Path) -> Value {
        json!({"type": "session", "version": 3, "id": "session-one", "timestamp": AT, "cwd": cwd})
    }

    fn entry(spec: Value, id: &str, parent: Option<&str>) -> Value {
        let mut spec = spec;
        spec["id"] = json!(id);
        spec["parentId"] = json!(parent);
        spec["timestamp"] = json!(AT);
        spec
    }

    fn message(msg: Value, id: &str, parent: Option<&str>) -> Value {
        let mut msg = msg;
        msg["timestamp"] = json!(1798844987098_i64);
        entry(json!({"type": "message", "message": msg}), id, parent)
    }

    fn convert_rows(cwd: &Path, rows: &[Value]) -> Result<Vec<Value>> {
        let mut input = Vec::new();
        for row in rows {
            line(&mut input, row)?;
        }
        let mut result = Vec::new();
        convert(&mut input.as_slice(), &mut result, cwd, None)?;
        result
            .strip_suffix(b"\n")
            .context("missing final newline")?
            .split(|b| *b == b'\n')
            .map(|row| Ok(serde_json::from_slice(row)?))
            .collect()
    }

    #[test]
    fn v4_retains_tool_exchange_and_explicit_off_branch_leaf() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let cwd = temp.path();
        let rows = [
            json!({"type": "title", "v": 1, "title": "Saved title", "updatedAt": AT, "pad": ""}),
            header(cwd),
            entry(
                json!({"type": "model_change", "model": "gateway/ns/model", "resolvedModelIsFallback": false}),
                "model",
                None,
            ),
            message(
                json!({"role": "user", "content": "Read this"}),
                "prompt",
                Some("model"),
            ),
            message(
                json!({
                    "role": "assistant", "api": "openai-completions", "provider": "gateway",
                    "model": "ns/model", "stopReason": "toolUse",
                    "usage": {"input": 20, "output": 4, "cacheRead": 0, "cacheWrite": 0,
                        "totalTokens": 24, "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0}},
                    "content": [{"type": "toolCall", "id": "call-123", "name": "read", "arguments": {"path": "foo"}}]
                }),
                "tool-call",
                Some("prompt"),
            ),
            message(
                json!({"role": "toolResult", "toolName": "read", "toolCallId": "call-123",
                "isError": false, "content": [{"type": "text", "text": "contents"}]}),
                "result",
                Some("tool-call"),
            ),
            entry(
                json!({"type": "model_usage", "activeLeafId": "result", "purpose": "title"}),
                "off-branch",
                Some("prompt"),
            ),
        ];
        let out = convert_rows(cwd, &rows)?;
        assert_eq!(out[0]["createdAt"], 1798844987098_i64);
        assert_eq!(out[1]["name"], "Saved title");
        assert_eq!(out[2]["modelId"], "ns/model");
        let assistant: embedded::AgentMessage = serde_json::from_value(out[4]["message"].clone())?;
        assert!(assistant.is_assistant());
        assert_eq!(out[4]["message"]["content"][0]["id"], "call-123");
        let _: embedded::AgentMessage = serde_json::from_value(out[5]["message"].clone())?;
        assert_eq!(out[5]["message"]["content"][0]["text"], "contents");
        assert_eq!(out[6]["parentId"], "prompt");
        assert_eq!(
            out[7],
            json!({"kind": "lane", "seq": 7, "lane": "main", "leafId": "result"})
        );
        Ok(())
    }

    #[test]
    fn compaction_retains_only_messages_on_its_own_ancestor_path() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let cwd = temp.path();
        let rows = [
            header(cwd),
            message(
                json!({"role": "user", "content": "summarized"}),
                "root",
                None,
            ),
            message(
                json!({"role": "user", "content": "wrong branch"}),
                "sibling",
                Some("root"),
            ),
            message(
                json!({"role": "user", "content": "kept"}),
                "kept",
                Some("root"),
            ),
            entry(
                json!({"type": "compaction", "firstKeptEntryId": "kept", "summary": "overview",
                "tokensBefore": 100}),
                "summary",
                Some("kept"),
            ),
            entry(
                json!({"type": "custom", "customType": "session_exit", "activeLeafId": "missing"}),
                "exit",
                Some("sibling"),
            ),
        ];
        let out = convert_rows(cwd, &rows)?;
        assert_eq!(out[4]["retainedTail"], json!([out[3]["message"]]));
        assert_eq!(out[4]["parentId"], "kept");
        assert_eq!(out[6]["leafId"], "summary");
        Ok(())
    }

    #[test]
    fn unsupported_context_never_publishes_a_target_or_rewrites_the_source() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let cwd = dir.path();
        let source = cwd.join("pi.jsonl");
        let target = cwd.join("rust.jsonl");
        let mut bytes = Vec::new();
        line(&mut bytes, &header(cwd))?;
        line(
            &mut bytes,
            &message(
                json!({"role": "user", "content": "retained"}),
                "prompt",
                None,
            ),
        )?;
        line(
            &mut bytes,
            &entry(
                json!({"type": "custom_message", "content": "must not disappear"}),
                "unsupported",
                Some("prompt"),
            ),
        )?;
        fs::write(&source, &bytes)?;
        let error = import_pi_session(&source, &target, cwd).unwrap_err();
        assert!(format!("{error:#}").contains("unsupported Pi entry type \"custom_message\""));
        assert!(!target.exists());
        assert_eq!(fs::read(&source)?, bytes);
        Ok(())
    }

    #[test]
    fn explicit_null_clears_the_active_leaf_and_an_existing_target_is_not_replaced() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let cwd = dir.path();
        let source = cwd.join("pi.jsonl");
        let target = cwd.join("rust.jsonl");
        let rows = [
            header(cwd),
            message(json!({"role": "user", "content": "history"}), "old", None),
            entry(
                json!({"type": "custom", "customType": "session_exit", "activeLeafId": null}),
                "exit",
                Some("old"),
            ),
        ];
        assert_eq!(
            convert_rows(cwd, &rows)?.last().unwrap()["leafId"],
            Value::Null
        );
        let mut input = Vec::new();
        for row in &rows {
            line(&mut input, row)?;
        }
        fs::write(&source, &input)?;
        fs::write(&target, b"existing target")?;
        assert!(import_pi_session(&source, &target, cwd).is_err());
        assert_eq!(fs::read(&target)?, b"existing target");
        Ok(())
    }

    #[test]
    fn mismatched_id_is_not_published_under_a_native_session_filename() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let cwd = dir.path();
        let source = cwd.join("pi.jsonl");
        let target = cwd.join("1970-01-01T00-00-00-000Z_other-session.jsonl");
        let mut bytes = Vec::new();
        line(&mut bytes, &header(cwd))?;
        fs::write(&source, &bytes)?;
        let error = import_pi_session(&source, &target, cwd).unwrap_err();
        assert!(format!("{error:#}").contains("header ID does not match"));
        assert!(!target.exists());
        Ok(())
    }
}
