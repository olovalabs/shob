//! Only complete, successful tool deliveries are candidates for deduplication.
//! A candidate is not proof of delivery: the caller checks the actual model
//! history before replacing a result. No filesystem work belongs in this cache.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::hash::Digest;

const MAX_ENTRIES: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContentStamp {
    pub digest: Digest,
    pub len: u64,
    pub lines: usize,
}

impl ContentStamp {
    pub fn of_bytes(bytes: &[u8]) -> Self {
        Self {
            digest: Digest::from_bytes(bytes),
            len: bytes.len() as u64,
            lines: count_lines(bytes),
        }
    }
}

pub fn count_lines(bytes: &[u8]) -> usize {
    bytes.iter().filter(|byte| **byte == b'\n').count() + 1
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Request {
    read_path: Option<PathBuf>,
    arguments: Digest,
}

impl Request {
    pub(super) fn new(tool: &str, args: &Value, read_path: Option<PathBuf>) -> Option<Self> {
        // Include future selectors by default. Only freshness and the separately
        // resolved read path are not part of the wire argument identity.
        let fields: BTreeMap<_, _> = args
            .as_object()?
            .iter()
            .filter(|(name, _)| *name != "fresh" && !(read_path.is_some() && *name == "path"))
            .collect();
        let raw_suffix = args
            .get("path")
            .and_then(Value::as_str)
            .is_some_and(|path| path.ends_with(":raw"));
        let encoded = serde_json::to_vec(&(tool, raw_suffix, fields)).ok()?;
        Some(Self {
            read_path,
            arguments: Digest::from_bytes(&encoded),
        })
    }
}

struct Delivery {
    stamp: ContentStamp,
    turn: u64,
    call_id: Box<str>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AnchorLedger {
    pub tag: [u8; 4],
    pub stamp: ContentStamp,
    pub delivered_turn: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheCounters {
    pub read_hits: u64,
    pub read_misses: u64,
    pub read_changed: u64,
    pub read_expired: u64,
    pub search_hits: u64,
    pub search_misses: u64,
    pub search_invalidated: u64,
    pub anchor_expansions: u64,
    pub anchor_stale: u64,
    pub bytes_saved: u64,
    pub invalidations: u64,
}

pub(super) struct ToolCache {
    window: u64,
    deliveries: BTreeMap<Request, Delivery>,
    anchors: BTreeMap<PathBuf, AnchorLedger>,
    turn: u64,
    counters: CacheCounters,
}

impl ToolCache {
    pub(super) fn new(window: u32) -> Self {
        Self {
            window: u64::from(window),
            deliveries: BTreeMap::new(),
            anchors: BTreeMap::new(),
            turn: 0,
            counters: CacheCounters::default(),
        }
    }

    pub(super) fn counters(&self) -> CacheCounters {
        self.counters
    }

    pub(super) fn turn(&self) -> u64 {
        self.turn
    }

    pub(super) fn begin_turn(&mut self, turn: u64) {
        self.turn = turn;
        self.deliveries
            .retain(|_, d| turn.saturating_sub(d.turn) <= self.window * 2 + 1);
    }

    /// Hits never refresh the window. Only a full resend can renew a delivery.
    pub(super) fn observe(
        &mut self,
        key: Request,
        stamp: ContentStamp,
        fresh: bool,
        call_id: &str,
        visible: impl FnOnce(&str) -> bool,
    ) -> Option<String> {
        let read = key.read_path.is_some();
        if !fresh && let Some(old) = self.deliveries.get(&key) {
            if old.stamp != stamp {
                if read {
                    self.counters.read_changed += 1;
                } else {
                    self.counters.search_invalidated += 1;
                }
            } else if self.turn.saturating_sub(old.turn) > self.window {
                if read {
                    self.counters.read_expired += 1;
                }
            } else if visible(&old.call_id) {
                let stub = format!(
                    "[unchanged since turn {}, sha {}. Set \"fresh\": true to resend.]",
                    old.turn,
                    stamp.digest.tag(8),
                );
                if (stub.len() as u64) < stamp.len {
                    if read {
                        self.counters.read_hits += 1;
                    } else {
                        self.counters.search_hits += 1;
                    }
                    self.counters.bytes_saved += stamp.len - stub.len() as u64;
                    return Some(stub);
                }
            }
        }
        if read {
            self.counters.read_misses += 1;
        } else {
            self.counters.search_misses += 1;
        }
        if self.deliveries.len() == MAX_ENTRIES {
            self.deliveries.clear();
        }
        self.deliveries.insert(
            key,
            Delivery {
                stamp,
                turn: self.turn,
                call_id: call_id.into(),
            },
        );
        None
    }

    pub(super) fn set_anchor(&mut self, path: PathBuf, stamp: ContentStamp) {
        let tag = stamp.digest.as_bytes()[..4]
            .try_into()
            .expect("SHA-256 is 32 bytes");
        if self.anchors.len() == MAX_ENTRIES {
            self.anchors.clear();
        }
        self.anchors.insert(
            path,
            AnchorLedger {
                tag,
                stamp,
                delivered_turn: self.turn,
            },
        );
    }

    pub(super) fn anchor(&self, path: &Path) -> Option<AnchorLedger> {
        self.anchors.get(path).copied()
    }

    pub(super) fn record_anchor_expansion(&mut self) {
        self.counters.anchor_expansions += 1;
    }

    pub(super) fn record_anchor_stale(&mut self) {
        self.counters.anchor_stale += 1;
    }

    pub(super) fn invalidate_path(&mut self, path: &Path) {
        self.anchors.remove(path);
        // A newly created file need not have appeared in any previous listing.
        self.deliveries
            .retain(|key, _| key.read_path.as_deref().is_some_and(|p| p != path));
        self.counters.invalidations += 1;
    }

    pub(super) fn invalidate_all(&mut self) {
        self.deliveries.clear();
        self.anchors.clear();
        self.counters.invalidations += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn read(cache: &mut ToolCache, fresh: bool, call: &str, visible: &str) -> Option<String> {
        let key = Request::new(
            "read",
            &json!({"path":"a", "fresh":fresh}),
            Some("a".into()),
        )
        .unwrap();
        cache.observe(
            key,
            ContentStamp::of_bytes(&[b'a'; 256]),
            fresh,
            call,
            |id| id == visible,
        )
    }

    #[test]
    fn hits_do_not_renew_the_window_but_a_fresh_delivery_does() {
        let mut cache = ToolCache::new(2);
        cache.begin_turn(1);
        assert!(read(&mut cache, false, "first", "").is_none());
        cache.begin_turn(3);
        assert!(read(&mut cache, false, "repeat", "first").is_some());
        cache.begin_turn(4);
        assert!(read(&mut cache, false, "resend", "first").is_none());
        assert_eq!(cache.counters().read_expired, 1);
        cache.begin_turn(5);
        assert!(read(&mut cache, true, "fresh", "resend").is_none());
        cache.begin_turn(7);
        assert!(read(&mut cache, false, "again", "fresh").is_some());
    }

    #[test]
    fn an_unseen_or_compacted_result_requires_another_delivery() {
        let mut cache = ToolCache::new(8);
        assert!(read(&mut cache, false, "pending", "").is_none());
        assert!(read(&mut cache, false, "delivered", "").is_none());
        assert!(read(&mut cache, false, "stub", "delivered").is_some());
        assert!(read(&mut cache, false, "after-compaction", "stub").is_none());
        cache.invalidate_all();
        assert!(read(&mut cache, false, "resumed", "after-compaction").is_none());
    }

    #[test]
    fn a_write_evicts_searches_and_only_the_affected_reads_and_anchors() {
        let mut cache = ToolCache::new(8);
        let stamp = ContentStamp::of_bytes(&[b'a'; 256]);
        let search = || Request::new("find", &json!({"pattern":"*"}), None).unwrap();
        cache.observe(search(), stamp, false, "find", |_| true);
        read(&mut cache, false, "read", "");
        cache.set_anchor("a".into(), stamp);
        cache.invalidate_path(Path::new("new"));
        assert!(
            cache
                .observe(search(), stamp, false, "find2", |_| true)
                .is_none()
        );
        assert!(read(&mut cache, false, "repeat", "read").is_some());
        assert!(cache.anchor(Path::new("a")).is_some());
        cache.invalidate_path(Path::new("a"));
        assert!(cache.anchor(Path::new("a")).is_none());
        assert!(read(&mut cache, false, "recreated", "read").is_none());
    }

    #[test]
    fn content_stamp_counts_trailing_newline_like_read_does() {
        assert_eq!(ContentStamp::of_bytes(b"").lines, 1);
        assert_eq!(ContentStamp::of_bytes(b"a").lines, 1);
        assert_eq!(ContentStamp::of_bytes(b"a\n").lines, 2);
        assert_eq!(ContentStamp::of_bytes(b"a\nb").lines, 2);
    }
}
