//! Plain-text queue syntax from Oh My Pi's modes/view-model/prompt/queue-input.ts.
use std::sync::LazyLock;

fn ordinal(marker: &str) -> [Option<u64>; 3] {
    static ROMAN: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new("(?i)^M{0,3}(CM|CD|D?C{0,3})(XC|XL|L?X{0,3})(IX|IV|V?I{0,3})$").unwrap()
    });
    let decimal = marker.parse::<u64>().ok();
    let alpha = marker.bytes().try_fold(0u64, |n, b| {
        if !b.is_ascii_alphabetic() {
            return None;
        }
        n.checked_mul(26)?
            .checked_add(u64::from(b.to_ascii_uppercase() - b'A' + 1))
    });
    let roman = ROMAN.is_match(marker).then(|| {
        let mut next = 0;
        let mut total = 0;
        for b in marker.bytes().rev() {
            let n = match b.to_ascii_uppercase() {
                b'I' => 1,
                b'V' => 5,
                b'X' => 10,
                b'L' => 50,
                b'C' => 100,
                b'D' => 500,
                _ => 1000,
            };
            if n < next {
                total -= n;
            } else {
                total += n;
            }
            next = n;
        }
        total
    });
    [decimal, alpha, roman]
}

fn marker(line: &str) -> Option<(&str, u8)> {
    let end = line.find(['.', ')'])?;
    let name = &line[..end];
    let tail = &line[end + 1..];
    if name.is_empty()
        || !(tail.is_empty() || tail.starts_with([' ', '\t', '\r']))
        || !(name.bytes().all(|b| b.is_ascii_digit())
            || name.bytes().all(|b| b.is_ascii_alphabetic()))
    {
        return None;
    }
    Some((name, line.as_bytes()[end]))
}

/// Reject an overflowing list as a whole, never send just its first entries.
pub(crate) fn split(text: &str) -> Result<Vec<&str>, &'static str> {
    let source = text.trim();
    if source.is_empty() || source.len() > 64 * 1024 {
        return Err("Queue up to 64 KiB of text at a time.");
    }
    let Some((first, punctuation)) = marker(source.lines().next().unwrap()) else {
        return Ok(vec![source]);
    };
    let mut sequences = ordinal(first);
    let mut upper = true;
    let mut lower = true;
    let mut start = first.len() + 1;
    let mut items = Vec::new();
    let mut offset = 0;
    for line in source.split_inclusive('\n') {
        if let Some((name, mark)) = marker(line.trim_end_matches(['\r', '\n'])) {
            upper &= !name.bytes().any(|b| b.is_ascii_lowercase());
            lower &= !name.bytes().any(|b| b.is_ascii_uppercase());
            if mark != punctuation || !(upper || lower) {
                return Ok(vec![source]);
            }
            if offset != 0 {
                for (prev, next) in sequences.iter_mut().zip(ordinal(name)) {
                    *prev = next.filter(|n| prev.and_then(|p| p.checked_add(1)) == Some(*n));
                }
                if sequences.iter().all(Option::is_none) {
                    return Ok(vec![source]);
                }
                if items.len() == 16 {
                    return Err("Queue at most 16 messages at once.");
                }
                items.push(source[start..offset].trim());
                start = offset + name.len() + 1;
            }
        }
        offset += line.len();
    }
    if items.is_empty() {
        return Ok(vec![source]);
    }
    items.push(source[start..].trim());
    while items.last() == Some(&"") {
        items.pop();
    }
    if items.is_empty() || items.contains(&"") {
        return Ok(vec![source]);
    }
    if items.len() > 16 {
        return Err("Queue at most 16 messages at once.");
    }
    Ok(items)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_lists_preserve_nested_lines_and_reject_overflow() {
        assert_eq!(
            split("1. alpha\r\n   2. nested\r\n2. β").unwrap(),
            ["alpha\r\n   2. nested", "β"]
        );
        assert_eq!(split("iv) one\nv) two").unwrap(), ["one", "two"]);
        assert_eq!(split("Z. one\nAA. two\nAB.").unwrap(), ["one", "two"]);
        for text in [
            "1. single",
            "1. a\n3. b",
            "a. one\nB. two",
            "1. a\n2.\n3. b",
        ] {
            assert_eq!(split(text).unwrap(), [text]);
        }
        let many: String = (1..=17).map(|n| format!("{n}. task\n")).collect();
        assert!(split(&many).is_err());
    }
}
