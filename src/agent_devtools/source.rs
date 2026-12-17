use serde::Deserialize;
use std::{
    fs::File,
    io::{self, BufRead, BufReader, Read},
    ops::Range,
    path::Path,
};

const MAX_BYTES: u64 = 8 * 1024 * 1024;
const LINE_BYTES: usize = 600;

#[derive(Clone, Deserialize, PartialEq, Eq, Debug)]
pub(super) struct Location {
    pub file: String,
    pub line: u32,
    pub column: u32,
}

impl Location {
    pub fn parse(value: &str) -> Result<Self, &'static str> {
        let mut file = value.trim();
        let mut line = 0;
        let mut column = 0;
        for _ in 0..2 {
            let Some((prefix, suffix)) = file.rsplit_once(':') else {
                break;
            };
            if !suffix.bytes().all(|b| b.is_ascii_digit()) {
                break;
            }
            let number = suffix
                .parse::<u32>()
                .ok()
                .filter(|n| *n > 0)
                .ok_or("Lines and columns start at 1.")?;
            column = line;
            line = number;
            file = prefix;
        }
        if file.is_empty() {
            return Err("Enter a source file path.");
        }
        Ok(Self {
            file: file.into(),
            line,
            column,
        })
    }

    pub fn label(&self) -> String {
        format!("{}:{}:{}", self.file, self.line, self.column)
    }

    pub fn read(&self, root: &Path) -> Result<Vec<Line>, String> {
        let path = root.join(&self.file);
        let info = path.metadata().map_err(|e| e.to_string())?;
        if !info.is_file() || info.len() > MAX_BYTES {
            return Err("Source preview supports regular files up to 8 MiB.".into());
        }
        let file = File::open(path).map_err(|e| e.to_string())?;
        let mut reader = BufReader::new(file.take(MAX_BYTES));
        preview(&mut reader, self).map_err(|e| e.to_string())
    }
}

pub(super) struct Line {
    pub number: u32,
    pub text: gpui::SharedString,
    pub mark: Option<Range<usize>>,
}

fn preview(reader: &mut impl BufRead, target: &Location) -> io::Result<Vec<Line>> {
    let mut lines = Vec::with_capacity(7);
    let mut text = String::new();
    let first = target.line.saturating_sub(3).max(1);
    for number in 1..first {
        if reader.skip_until(b'\n')? == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                format!("Source ends before line {number}."),
            ));
        }
    }
    for number in first..=target.line.saturating_add(3) {
        text.clear();
        if reader.read_line(&mut text)? == 0 {
            if number <= target.line {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "Source line no longer exists.",
                ));
            }
            break;
        }
        let full = text.trim_end_matches(['\n', '\r']);
        let mut start = 0;
        let mut mark = None;
        if number == target.line {
            let mut column = 1;
            for (byte, c) in full.char_indices() {
                column += c.len_utf16() as u32;
                if column > target.column {
                    start = full.ceil_char_boundary(byte.saturating_sub(LINE_BYTES / 3));
                    let end = full[byte..]
                        .find(|c: char| !c.is_alphanumeric() && c != '_')
                        .unwrap_or(full.len() - byte);
                    mark = Some(byte - start..byte - start + end.max(c.len_utf8()));
                    break;
                }
            }
        }
        let row = &full[start..full.floor_char_boundary(start + LINE_BYTES)];
        if let Some(range) = &mut mark {
            range.end = range.end.min(row.len());
        }
        lines.push(Line {
            number,
            text: row.to_owned().into(),
            mark,
        });
    }
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drive_letter_is_not_a_line_and_columns_are_one_based() {
        let loc = Location::parse(r"C:\Work Folder\a.ts:42:6").unwrap();
        assert_eq!(loc.file, r"C:\Work Folder\a.ts");
        assert_eq!((loc.line, loc.column), (42, 6));
        assert_eq!(Location::parse("a.rs:17").unwrap().line, 17);
        assert!(Location::parse("a.rs:17:0").is_err());
    }

    #[test]
    fn lsp_utf16_positions_survive_clipping_and_non_bmp_prefixes() {
        let prefix = "𐍈".repeat(240);
        let source = format!("first\r\n{prefix}inspect(value)\r\nlast");
        let rows = preview(
            &mut source.as_bytes(),
            &Location::parse("src/test.ts:2:481").unwrap(),
        )
        .unwrap();
        let marked = &rows[1];
        assert_eq!(&marked.text[marked.mark.clone().unwrap()], "inspect");
        assert_eq!(rows[0].text.as_str(), "first");
        assert!(
            preview(
                &mut source.as_bytes(),
                &Location::parse("src/test.ts:4").unwrap()
            )
            .is_err()
        );
    }
}
