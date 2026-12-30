use super::files::{Change, Image, MAX_FILE};
use anyhow::{Result, ensure};
use std::{ops::Range, sync::Arc};

#[derive(Clone)]
pub(super) enum Pick {
    Keep,
    Whole,
    Partial(Arc<[Hunk]>, Vec<bool>),
}

impl Pick {
    pub fn includes(&self, i: usize) -> bool {
        match self {
            Self::Keep => false,
            Self::Whole => true,
            Self::Partial(_, selected) => selected[i],
        }
    }

    pub fn toggle(&mut self, hunks: &Arc<[Hunk]>, index: usize) {
        if !matches!(self, Self::Partial(..)) {
            *self = Self::Partial(hunks.clone(), vec![self.includes(index); hunks.len()]);
        }
        let Self::Partial(_, selected) = self else {
            unreachable!()
        };
        selected[index] = !selected[index];
        if selected.iter().all(|&v| v) {
            *self = Self::Whole;
        } else if !selected.iter().any(|&v| v) {
            *self = Self::Keep;
        }
    }

    pub fn partial(&self, change: &Change) -> Result<Option<Image>> {
        let Self::Partial(hunks, selected) = self else {
            return Ok(None);
        };
        let from = change.from.as_ref().unwrap();
        let to = change.to.as_ref().unwrap();
        let chosen = hunks
            .iter()
            .zip(selected)
            .filter_map(|(h, &v)| v.then_some(h));
        Ok(Some(splice(from, &to.bytes, chosen)?))
    }
}

fn splice<'a>(
    from: &Image,
    to: &[u8],
    chosen: impl Iterator<Item = &'a Hunk> + Clone,
) -> Result<Image> {
    let len = chosen
        .clone()
        .fold(from.bytes.len(), |n, h| n - h.old.len() + h.new.len());
    ensure!(len <= MAX_FILE, "Selected hunks exceed the 4 MiB limit");
    let mut bytes = Vec::with_capacity(len);
    let mut at = 0;
    for h in chosen {
        bytes.extend_from_slice(&from.bytes[at..h.old.start]);
        bytes.extend_from_slice(&to[h.new.clone()]);
        at = h.old.end;
    }
    bytes.extend_from_slice(&from.bytes[at..]);
    Ok(Image {
        bytes,
        mode: from.mode,
    })
}

// Project an inverse journal edit through later changes. Only copy a complete
// hunk if its source still lies in an unchanged span; never search for similar
// text or guess a new insertion point when its surroundings changed.
pub(super) fn rebase(change: &mut Change, disk: Image) -> Option<()> {
    let recorded = std::str::from_utf8(&change.from.as_ref()?.bytes).ok()?;
    let target = std::str::from_utf8(&change.to.as_ref()?.bytes).ok()?;
    let live = std::str::from_utf8(&disk.bytes).ok()?;
    if live.contains('\0') {
        return None;
    }
    let later = diff(recorded, live)?;
    let mut undo = diff(recorded, target)?;
    undo.retain_mut(|h| {
        let first = later.partition_point(|edit| {
            edit.old.end < h.old.start
                || (edit.old.end == h.old.start && !edit.old.is_empty() && !h.old.is_empty())
        });
        if let Some(edit) = later.get(first)
            && (edit.old.start < h.old.end
                || (edit.old.start == h.old.end && (edit.old.is_empty() || h.old.is_empty())))
        {
            return false;
        }
        if first > 0 {
            let prev = &later[first - 1];
            let start = prev.new.end + (h.old.start - prev.old.end);
            h.old = start..start + h.old.len();
        }
        true
    });
    if undo.is_empty() {
        return None;
    }
    let merged = splice(&disk, target.as_bytes(), undo.iter()).ok()?;
    if merged == disk {
        return None;
    }
    change.to = Some(merged);
    change.from = Some(disk);
    Some(())
}

pub(super) struct Hunk {
    pub old: Range<usize>,
    pub new: Range<usize>,
    pub old_line: usize,
    pub new_line: usize,
}

// Byte spans include line terminators. Never normalize CRLF, BOMs or final newlines.
pub(super) fn diff(old: &str, new: &str) -> Option<Vec<Hunk>> {
    const LIMIT: usize = 128 * 1024;
    let lines = |text: &str| {
        let mut offsets = vec![0];
        for line in text.split_inclusive('\n') {
            if offsets.len() > LIMIT {
                return None;
            }
            offsets.push(offsets.last().unwrap() + line.len());
        }
        Some(offsets)
    };
    let a = lines(old)?;
    let b = lines(new)?;
    let equal = |x: usize, y: usize| old[a[x]..a[x + 1]] == new[b[y]..b[y + 1]];
    let mut n = a.len() - 1;
    let mut m = b.len() - 1;
    while n > 0 && m > 0 && equal(n - 1, m - 1) {
        n -= 1;
        m -= 1;
    }
    // Myers shortest edit path. Bound both the trace and the amount of text
    // compared on repetitive inputs; larger rewrites remain whole-file only.
    let mut trace = Vec::<Vec<usize>>::new();
    let mut budget = 32 * 1024 * 1024usize;
    for d in 0..=1024 {
        let mut row = Vec::with_capacity(d + 1);
        for i in 0..=d {
            // i deletions, d-i insertions. Each cell holds the furthest old offset.
            let mut x = if d == 0 {
                0
            } else {
                previous(&trace[d - 1], i).0
            };
            let mut y = x + d - 2 * i;
            while x < n && y < m {
                budget = budget.checked_sub(a[x + 1] - a[x])?;
                if !equal(x, y) {
                    break;
                }
                x += 1;
                y += 1;
            }
            if x == n && y == m {
                let mut hunks = Vec::<Hunk>::new();
                let mut i = i;
                for row in trace.iter().rev() {
                    let (end, deletion) = previous(row, i);
                    i -= usize::from(deletion);
                    let x = row[i];
                    let y = x + row.len() - 1 - 2 * i;
                    let next = y + usize::from(!deletion);
                    if let Some(last) = hunks.last_mut()
                        && last.old.start == a[end]
                        && last.new.start == b[next]
                    {
                        last.old.start = a[x];
                        last.new.start = b[y];
                        last.old_line = x + 1;
                        last.new_line = y + 1;
                    } else {
                        hunks.push(Hunk {
                            old: a[x]..a[end],
                            new: b[y]..b[next],
                            old_line: x + 1,
                            new_line: y + 1,
                        });
                    }
                }
                hunks.reverse();
                return Some(hunks);
            }
            row.push(x);
        }
        trace.push(row);
    }
    None
}

fn previous(row: &[usize], i: usize) -> (usize, bool) {
    if i > 0 && (i == row.len() || row[i - 1] >= row[i]) {
        (row[i - 1] + 1, true)
    } else {
        (row[i], false)
    }
}

#[cfg(test)]
mod tests {
    use super::super::files::{apply, current};
    use super::*;
    use std::fs;

    fn image(text: &str) -> Image {
        Image {
            bytes: text.as_bytes().to_vec(),
            mode: 0o600,
        }
    }

    #[test]
    fn selected_hunks_preserve_line_endings_and_ignore_unselected_file_conflicts() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let file = root.join("a");
        let old = "\u{feff}α\r\nremove\r\nanchor\r\nedited";
        let new = "\u{feff}α\r\nanchor\r\nrestored\r\n";
        fs::write(&file, old).unwrap();
        let changes = [
            Change::new("a".into(), current(&file).unwrap(), Some(image(new))),
            Change::new("b".into(), None, Some(image("checkpoint"))),
        ];
        fs::write(root.join("b"), "mine").unwrap();
        let hunks: Arc<[Hunk]> = diff(old, new).unwrap().into();
        let mut picks = [Pick::Whole, Pick::Keep];
        picks[0].toggle(&hunks, 1);
        assert_eq!(apply(&root, &changes, Some(&picks)).unwrap(), 1);
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            "\u{feff}α\r\nanchor\r\nedited"
        );
        assert_eq!(fs::read_to_string(root.join("b")).unwrap(), "mine");
        assert!(apply(&root, &changes, Some(&picks)).is_err());
    }

    #[test]
    fn undo_skips_overlaps_and_preserves_shifted_later_lines() {
        let mut change = Change::new(
            "a".into(),
            Some(image("first\nanchor\nsecond\nend\n")),
            Some(image("old\nanchor\nolder\nend\n")),
        );
        rebase(&mut change, image("prefix\nmine\nanchor\nsecond\nend\n")).unwrap();
        assert_eq!(
            change.to.unwrap().bytes,
            b"prefix\nmine\nanchor\nolder\nend\n"
        );
    }
}
