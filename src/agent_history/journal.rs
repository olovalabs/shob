//! Read the bundled runtime's selective journal without starting or resuming a worker.
use super::files::{Change, Image, MAX_FILE, checked_path, current, read_limited};
use anyhow::{Context, Result, ensure};
use flate2::read::GzDecoder;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const MAX_JOURNAL: usize = 8 * 1024 * 1024;
const MAX_CHAIN: usize = 1024;
const MAX_LINES: usize = 128 * 1024;
const REPLAY_BYTES: usize = 64 * 1024 * 1024;

pub(crate) struct TravelFiles {
    root: PathBuf,
    changes: Vec<Change>,
    fingerprint: [u8; 32],
}

impl TravelFiles {
    pub(crate) fn prepare(cwd: &Path, session: &str, since: u64) -> Result<Self> {
        Self::load(cwd, session, since, false)
    }

    pub(crate) fn prepare_redo(cwd: &Path, session: &str, since: u64) -> Result<Self> {
        Self::load(cwd, session, since, true)
    }

    fn load(cwd: &Path, session: &str, since: u64, redo: bool) -> Result<Self> {
        let root = cwd.canonicalize()?;
        let journal = Journal::open(cwd, Some(session))?;
        let text = journal.as_ref().map_or("", |j| j.text.as_str());
        let fingerprint = Sha256::digest(text.as_bytes()).into();
        let changes = match journal {
            Some(journal) => journal.travel(&root, cwd, since, redo)?,
            None => Vec::new(),
        };
        Ok(Self {
            root,
            changes,
            fingerprint,
        })
    }

    pub(crate) fn fingerprint(&self) -> [u8; 32] {
        self.fingerprint
    }

    pub(crate) fn paths(&self) -> impl Iterator<Item = &Path> {
        self.changes.iter().map(|c| c.path.as_path())
    }

    pub(crate) fn len(&self) -> usize {
        self.changes.len()
    }

    pub(crate) fn apply(&mut self) -> Result<usize> {
        let count = super::files::apply(&self.root, &self.changes, None)?;
        for change in &mut self.changes {
            std::mem::swap(&mut change.from, &mut change.to);
        }
        Ok(count)
    }
}

pub(super) struct Journal {
    dir: PathBuf,
    text: String,
}

#[derive(Deserialize)]
pub(super) struct Record {
    pub path: PathBuf,
    pub at: u64,
    pub agent: String,
    pub tool: String,
    pub sum: Option<String>,
}

#[derive(Clone)]
pub(super) struct Write {
    journal: Arc<Journal>,
    end: usize,
}

impl Journal {
    pub fn open(cwd: &Path, session: Option<&str>) -> Result<Option<Arc<Self>>> {
        let Some(id) = session else { return Ok(None) };
        let (_, Some(file)) = crate::shob_storage::parked_rpc_session(cwd, Some(id))? else {
            return Ok(None);
        };
        let dir = file.with_extension("");
        let path = dir.join("changes.jsonl");
        if !path.try_exists()? {
            return Ok(None);
        }
        ensure!(dir.symlink_metadata()?.is_dir(), "Not a session folder");
        let text = String::from_utf8(read_limited(&path, MAX_JOURNAL)?)?;
        Ok(Some(Arc::new(Self { dir, text })))
    }

    pub fn writes(self: &Arc<Self>) -> impl Iterator<Item = (Record, Write)> + '_ {
        let mut end = self.text.len();
        self.text
            .split_inclusive('\n')
            .rev()
            .filter_map(move |line| {
                let at = end;
                end -= line.len();
                let record = serde_json::from_str::<Record>(line).ok()?;
                Some((
                    record,
                    Write {
                        journal: self.clone(),
                        end: at,
                    },
                ))
            })
    }

    fn blob(&self, key: &str) -> Result<String> {
        let (len, hash) = key.split_once('-').context("Invalid snapshot key")?;
        let len = usize::from_str_radix(len, 36)?;
        ensure!(
            len <= MAX_FILE && key.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-'),
            "Invalid or oversized snapshot"
        );
        let dir = self.dir.join("blobs");
        ensure!(dir.symlink_metadata()?.is_dir(), "Invalid snapshot folder");
        let bytes = read_limited(&dir.join(key), MAX_FILE + 4096)?;
        let mut text = String::with_capacity(len);
        GzDecoder::new(&*bytes)
            .take(len as u64 + 1)
            .read_to_string(&mut text)?;
        ensure!(
            text.len() == len && checksum(&text) == u64::from_str_radix(hash, 36)?,
            "Damaged snapshot"
        );
        Ok(text)
    }

    fn delta(&self, before: Option<&str>, delta: &serde_json::Value) -> Result<Option<String>> {
        let decoded;
        let delta = if let Some(key) = delta.as_str() {
            decoded = serde_json::from_str(&self.blob(key)?)?;
            &decoded
        } else {
            delta
        };
        let mut source = before.into_iter().flat_map(|s| s.split('\n'));
        let mut index = 0;
        let mut rows = 0;
        let mut output = String::new();
        let mut push = |line: &str| -> Result<()> {
            ensure!(
                rows < MAX_LINES && output.len() + line.len() + usize::from(rows > 0) <= MAX_FILE,
                "Snapshot exceeds replay limits"
            );
            if rows > 0 {
                output.push('\n');
            }
            output.push_str(line);
            rows += 1;
            Ok(())
        };
        for region in delta.as_array().context("Missing edit data")? {
            let number = |i: usize| {
                region[i]
                    .as_u64()
                    .and_then(|n| usize::try_from(n).ok())
                    .context("Invalid line offset")
            };
            let start = number(0)?;
            let remove = number(1)?;
            ensure!(
                index <= start && start <= MAX_LINES && remove <= MAX_LINES,
                "Invalid edit range"
            );
            while index < start {
                push(source.next().context("Short snapshot")?)?;
                index += 1;
            }
            for _ in 0..remove {
                source.next().context("Short snapshot")?;
                index += 1;
            }
            for added in region[2].as_array().context("Invalid edit")? {
                push(added.as_str().context("Invalid inserted line")?)?;
            }
        }
        for line in source {
            push(line)?;
        }
        Ok((rows != 0).then_some(output))
    }
    fn travel(&self, root: &Path, cwd: &Path, since: u64, redo: bool) -> Result<Vec<Change>> {
        // Retain just the chain from the last base up to the first selected write,
        // then every subsequent write (including fresh bases after restarts).
        let mut chains = BTreeMap::<PathBuf, (Vec<&str>, Option<usize>)>::new();
        let mut selected = 0;
        for line in self.text.lines() {
            let record: Record = serde_json::from_str(line).context("Damaged change journal")?;
            let (chain, start) = chains.entry(record.path).or_default();
            if start.is_none()
                && serde_json::from_str::<serde_json::Value>(line)?
                    .get("base")
                    .is_some()
            {
                chain.clear();
            }
            if record.at >= since {
                selected += 1;
                ensure!(selected <= MAX_CHAIN, "Too many writes to revert safely");
                start.get_or_insert(chain.len());
            } else {
                ensure!(start.is_none(), "Out-of-order journal writes");
            }
            chain.push(line);
        }
        let mut budget = REPLAY_BYTES;
        let mut changes = BTreeMap::new();
        for (path, (chain, start)) in chains {
            let Some(start) = start else { continue };
            let (before, after) = self
                .replay(&chain, start, &mut budget)
                .with_context(|| format!("Cannot replay {}", path.display()))?;
            let (from, to) = if redo {
                (before, after)
            } else {
                (after, before)
            };
            let (change, disk) = reviewed(root, cwd, &path, from, to)?;
            ensure!(
                matches!(disk, Disk::Matches),
                "{} no longer matches the journal",
                path.display()
            );
            if change.from != change.to {
                ensure!(
                    changes.insert(change.path.clone(), change).is_none(),
                    "Ambiguous journal paths"
                );
            }
        }
        Ok(changes.into_values().collect())
    }

    fn replay(
        &self,
        chain: &[&str],
        start: usize,
        budget: &mut usize,
    ) -> Result<(Option<String>, Option<String>)> {
        ensure!(
            chain.len() <= MAX_CHAIN,
            "Too many changes to replay safely"
        );
        let mut original = None;
        let mut after = None;
        for (i, line) in chain.iter().enumerate() {
            let entry: serde_json::Value = serde_json::from_str(line)?;
            let before = if let Some(base) = entry.get("base") {
                ensure!(entry.get("gap").is_none(), "Ambiguous snapshot");
                let snapshot = if base.is_null() {
                    None
                } else {
                    Some(self.blob(base.as_str().context("Invalid base")?)?)
                };
                ensure!(
                    i <= start || snapshot == after,
                    "Unrecorded changes between writes"
                );
                snapshot
            } else if let Some(gap) = entry.get("gap") {
                ensure!(i != 0, "No original snapshot");
                ensure!(i <= start, "Unrecorded changes between writes");
                self.delta(after.as_deref(), gap)?
            } else {
                ensure!(i != 0, "No original snapshot");
                after.take()
            };
            after = self.delta(before.as_deref(), &entry["edit"])?;
            let sum = entry["sum"]
                .as_str()
                .context("No complete snapshot for this edit")?;
            let valid = match &after {
                Some(text) => checksum(text) == u64::from_str_radix(sum, 36)?,
                None => sum == "-",
            };
            ensure!(
                valid,
                "Incomplete change history; cannot reconstruct this edit"
            );
            *budget = budget
                .checked_sub(
                    before.as_ref().map_or(0, String::len) + after.as_ref().map_or(0, String::len),
                )
                .context("Replay size limit reached")?;
            if i == start {
                original = before;
            }
        }
        ensure!(
            ![&original, &after]
                .into_iter()
                .flatten()
                .any(|s| s.contains(['\0', '\u{fffd}'])),
            "Not a lossless text snapshot"
        );
        Ok((original, after))
    }
}

enum Disk {
    Matches,
    Changed(Option<Image>),
}

pub(super) enum Undo {
    Exact,
    NonOverlapping,
    Blocked,
}

impl Write {
    pub fn undo(&self, root: &Path, cwd: &Path) -> Result<(Change, Undo)> {
        let mut lines = self.journal.text[..self.end].lines().rev();
        let selected = lines.next().context("Missing journal entry")?;
        let record = serde_json::from_str::<Record>(selected)?;
        let mut chain = Vec::new();
        for line in std::iter::once(selected).chain(lines) {
            let meta: serde_json::Value = serde_json::from_str(line)?;
            if meta["path"].as_str() != record.path.to_str() {
                continue;
            }
            ensure!(chain.len() < MAX_CHAIN, "Too many changes to replay safely");
            chain.push(line);
            if meta.get("base").is_some() {
                break;
            }
        }
        chain.reverse();
        let mut budget = REPLAY_BYTES;
        let (before, after) = self.journal.replay(&chain, chain.len() - 1, &mut budget)?;
        let (mut change, disk) = reviewed(root, cwd, &record.path, after, before)?;
        let status = match disk {
            Disk::Matches => Undo::Exact,
            Disk::Changed(Some(file)) => match super::hunks::rebase(&mut change, file) {
                Some(()) => Undo::NonOverlapping,
                None => Undo::Blocked,
            },
            Disk::Changed(None) => Undo::Blocked,
        };
        Ok((change, status))
    }
}

fn reviewed(
    root: &Path,
    cwd: &Path,
    path: &Path,
    after: Option<String>,
    before: Option<String>,
) -> Result<(Change, Disk)> {
    let relative = path
        .strip_prefix(cwd)
        .or_else(|_| path.strip_prefix(root))
        .context("Edit outside this project")?;
    let disk = current(&checked_path(root, relative)?)?;
    let safe =
        disk.as_ref().map(|file| file.bytes.as_slice()) == after.as_deref().map(str::as_bytes);
    let mode = disk.as_ref().map_or(0o600, |file| file.mode);
    let image = |text: String| Image {
        bytes: text.into_bytes(),
        mode,
    };
    Ok((
        Change::new(relative.to_owned(), after.map(image), before.map(image)),
        if safe {
            Disk::Matches
        } else {
            Disk::Changed(disk)
        },
    ))
}

// Bun.hash stores seed-zero Wyhash in base 36, both for blobs and for every replayed tip.
fn checksum(text: &str) -> u64 {
    const K: [u64; 4] = [
        0xa0761d6478bd642f,
        0xe7037ed1a0b428db,
        0x8ebc6af09c88c6e3,
        0x589965cc75374cc3,
    ];
    let mix = |a: u64, b: u64| {
        let v = u128::from(a) * u128::from(b);
        v as u64 ^ (v >> 64) as u64
    };
    let bytes = text.as_bytes();
    let n = bytes.len();
    let mut seed = mix(K[0], K[1]);
    let (a, b) = match n {
        0 => (0, 0),
        1..=3 => (
            (u64::from(bytes[0]) << 16) | (u64::from(bytes[n / 2]) << 8) | u64::from(bytes[n - 1]),
            0,
        ),
        4..=16 => {
            let word =
                |p: usize| u64::from(u32::from_le_bytes(bytes[p..p + 4].try_into().unwrap()));
            let q = (n / 8) * 4;
            (
                (word(0) << 32) | word(q),
                (word(n - 4) << 32) | word(n - 4 - q),
            )
        }
        _ => {
            let word = |p: usize| u64::from_le_bytes(bytes[p..p + 8].try_into().unwrap());
            let mut lanes = [seed; 3];
            let mut at = 0;
            while n - at > 48 {
                for i in 0..3 {
                    lanes[i] = mix(word(at) ^ K[i + 1], word(at + 8) ^ lanes[i]);
                    at += 16;
                }
            }
            seed = lanes[0] ^ lanes[1] ^ lanes[2];
            while n - at > 16 {
                seed = mix(word(at) ^ K[1], word(at + 8) ^ seed);
                at += 16;
            }
            (word(n - 16), word(n - 8))
        }
    };
    let v = u128::from(a ^ K[1]) * u128::from(b ^ seed);
    mix(v as u64 ^ K[0] ^ n as u64, (v >> 64) as u64 ^ K[1])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn journal_replays_unrecorded_gap_and_rejects_intervening_edits() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let path = root.join("a.txt");
        let first = serde_json::json!({"path":path, "agent":"Main", "tool":"write", "at":1, "base":null, "edit":[[0,0,["header","old",""]]], "sum":"36nj1tbopyglw"});
        let second = serde_json::json!({"path":path, "agent":"Main", "tool":"edit", "at":2, "gap":[[1,1,["my line"]]], "edit":[[1,1,["new"]]], "sum":"f0t9qy2i593d"});
        let journal = Arc::new(Journal {
            dir: root.clone(),
            text: format!("{first}\n{second}\n"),
        });
        let write = journal.writes().next().unwrap().1;
        std::fs::write(&path, "header\nnew\n").unwrap();
        let (change, safe) = write.undo(&root, &root).unwrap();
        assert!(matches!(safe, Undo::Exact));
        assert_eq!(change.to.unwrap().bytes, b"header\nmy line\n");
        std::fs::write(&path, "mine\nheader\nnew\n").unwrap();
        let (change, status) = write.undo(&root, &root).unwrap();
        assert!(matches!(status, Undo::NonOverlapping));
        assert_eq!(change.to.unwrap().bytes, b"mine\nheader\nmy line\n");
        std::fs::write(path, "header\nnew\r\n").unwrap();
        assert!(matches!(write.undo(&root, &root).unwrap().1, Undo::Blocked));
    }

    #[test]
    fn travel_combines_writes_inclusively_and_toggles_only_after_success() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let path = root.join("a.txt");
        let first = serde_json::json!({"path":path, "agent":"Main", "tool":"write", "at":1, "base":null, "edit":[[0,0,["header","old",""]]], "sum":"36nj1tbopyglw"});
        let second = serde_json::json!({"path":path, "agent":"Main", "tool":"edit", "at":2, "gap":[[1,1,["mine"]]], "edit":[[1,1,["new"]]], "sum":"f0t9qy2i593d"});
        let third = serde_json::json!({"path":path, "agent":"Child", "tool":"bash", "at":3, "edit":[[0,3,[]]], "sum":"-"});
        let journal = Journal {
            dir: root.clone(),
            text: format!("{first}\n{second}\n{third}\n"),
        };
        assert!(journal.travel(&root, &root, 1, false).is_err());
        let mut travel = TravelFiles {
            changes: journal.travel(&root, &root, 2, false).unwrap(),
            fingerprint: Sha256::digest(journal.text.as_bytes()).into(),
            root: root.clone(),
        };
        assert_eq!(travel.len(), 1);
        std::fs::write(&path, "unrelated").unwrap();
        assert!(travel.apply().is_err());
        assert!(journal.travel(&root, &root, 2, false).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"unrelated");
        std::fs::remove_file(&path).unwrap();
        assert_eq!(travel.apply().unwrap(), 1);
        assert_eq!(std::fs::read(&path).unwrap(), b"header\nmine\n");
        let redo = journal.travel(&root, &root, 2, true).unwrap();
        assert!(travel.changes[0].from == redo[0].from);
        travel.apply().unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn runtime_hash_preserves_bom_and_last_block() {
        for (text, expected) in [
            ("\u{feff}héllo\r\n".into(), "z2qoaxdl8qp0"),
            ("x".repeat(48), "2aqe7o80phxou"),
            ("x".repeat(49), "3pc7qi655mct1"),
        ] {
            assert_eq!(checksum(&text), u64::from_str_radix(expected, 36).unwrap());
        }
    }
}
