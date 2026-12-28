use super::{Currency, Frontend, inflect_ed, inflect_ing, inflect_s};

const ONES: [&str; 20] = [
    "zero",
    "one",
    "two",
    "three",
    "four",
    "five",
    "six",
    "seven",
    "eight",
    "nine",
    "ten",
    "eleven",
    "twelve",
    "thirteen",
    "fourteen",
    "fifteen",
    "sixteen",
    "seventeen",
    "eighteen",
    "nineteen",
];
const TENS: [&str; 10] = [
    "", "", "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety",
];
const ORDINALS: [&str; 4] = ["st", "nd", "rd", "th"];

type Words = Vec<&'static str>;

fn digits(s: &str, out: &mut Words) {
    out.extend(
        s.bytes()
            .filter(|d| d.is_ascii_digit())
            .map(|d| ONES[(d - b'0') as usize]),
    );
}

fn cardinal(n: u64, out: &mut Words) {
    match n {
        0..=19 => out.push(ONES[n as usize]),
        20..=99 => {
            out.push(TENS[(n / 10) as usize]);
            if n % 10 != 0 {
                out.push(ONES[(n % 10) as usize]);
            }
        }
        100..=999 => scale(n, 100, "hundred", out),
        1000..=999_999 => scale(n, 1000, "thousand", out),
        1_000_000..=999_999_999 => scale(n, 1_000_000, "million", out),
        1_000_000_000..=999_999_999_999 => scale(n, 1_000_000_000, "billion", out),
        1_000_000_000_000..=999_999_999_999_999 => scale(n, 1_000_000_000_000, "trillion", out),
        _ => digits(&n.to_string(), out),
    }
}

fn scale(n: u64, divisor: u64, unit: &'static str, out: &mut Words) {
    cardinal(n / divisor, out);
    out.push(unit);
    if n % divisor != 0 {
        cardinal(n % divisor, out);
    }
}

fn integer(s: &str) -> Option<f64> {
    if s.is_empty() {
        Some(0.0)
    } else {
        s.parse::<f64>().ok().filter(|n| n.is_finite())
    }
}

fn js_number(n: f64) -> String {
    if n != 0.0 && !(1e-6..1e21).contains(&n) {
        format!("{n:e}")
    } else {
        n.to_string()
    }
}

fn cardinal_text(s: &str, out: &mut Words) -> Option<()> {
    let n = integer(s)?;
    if n < 1e15 {
        cardinal(n as u64, out);
    } else {
        let s = js_number(n);
        if s.contains(['.', 'e']) {
            return None;
        }
        digits(&s, out);
    }
    Some(())
}

fn ordinal(s: &str, out: &mut Words) -> Option<()> {
    cardinal_text(s, out)?;
    let last = out.last_mut()?;
    *last = match *last {
        "zero" => "zeroth",
        "one" => "first",
        "two" => "second",
        "three" => "third",
        "four" => "fourth",
        "five" => "fifth",
        "six" => "sixth",
        "seven" => "seventh",
        "eight" => "eighth",
        "nine" => "ninth",
        "ten" => "tenth",
        "eleven" => "eleventh",
        "twelve" => "twelfth",
        "thirteen" => "thirteenth",
        "fourteen" => "fourteenth",
        "fifteen" => "fifteenth",
        "sixteen" => "sixteenth",
        "seventeen" => "seventeenth",
        "eighteen" => "eighteenth",
        "nineteen" => "nineteenth",
        "twenty" => "twentieth",
        "thirty" => "thirtieth",
        "forty" => "fortieth",
        "fifty" => "fiftieth",
        "sixty" => "sixtieth",
        "seventy" => "seventieth",
        "eighty" => "eightieth",
        "ninety" => "ninetieth",
        "hundred" => "hundredth",
        "thousand" => "thousandth",
        "million" => "millionth",
        "billion" => "billionth",
        "trillion" => "trillionth",
        _ => return None,
    };
    Some(())
}

fn year(n: u64, out: &mut Words) {
    let (hi, lo) = (n / 100, n % 100);
    if hi == 0 || (hi % 10 == 0 && lo < 10) || hi >= 100 {
        cardinal(n, out);
    } else {
        cardinal(hi, out);
        if lo == 0 {
            out.push("hundred");
        } else {
            if lo < 10 {
                out.push("oh");
            }
            cardinal(lo, out);
        }
    }
}

impl Frontend<'_> {
    pub(super) fn number(
        &mut self,
        w: &str,
        head: bool,
        currency: Option<Currency>,
    ) -> Option<String> {
        let suffix_start = w
            .trim_end_matches(|c: char| c.is_ascii_lowercase() || c == '\'')
            .len();
        let (w, suffix) = w.split_at(suffix_start);
        let ordinal_suffix = ORDINALS.contains(&suffix);
        if !ordinal_suffix && !matches!(suffix, "" | "ing" | "'d" | "ed" | "'s" | "s") {
            return None;
        }
        let minus = w.starts_with('-');
        let w = if minus && head { &w[1..] } else { w };
        if !w.bytes().any(|b| b.is_ascii_digit())
            || !w
                .bytes()
                .all(|b| b.is_ascii_digit() || matches!(b, b',' | b'.'))
        {
            return None;
        }
        let is_digit = w.bytes().all(|b| b.is_ascii_digit());
        let num = w.replace(',', "");
        let mut words = Words::new();
        if minus {
            words.push("minus");
        }
        if is_digit && ordinal_suffix {
            ordinal(w, &mut words)?;
        } else if !minus && w.len() == 4 && currency.is_none() && is_digit {
            year(w.parse().ok()?, &mut words);
        } else if !head && !w.contains('.') {
            if num.starts_with('0') || num.len() > 3 {
                digits(&num, &mut words);
            } else if num.len() == 3 && !num.ends_with("00") {
                digits(&num[..1], &mut words);
                if num.as_bytes()[1] == b'0' {
                    words.push("O");
                    digits(&num[2..], &mut words);
                } else {
                    cardinal_text(&num[1..], &mut words)?;
                }
            } else {
                cardinal_text(&num, &mut words)?;
            }
        } else if !head || w.bytes().filter(|&b| b == b'.').count() > 1 {
            for n in num.split('.').filter(|s| !s.is_empty()) {
                if n.starts_with('0')
                    || (n.len() != 2 && n.as_bytes()[1..].iter().any(|&d| d != b'0'))
                {
                    digits(n, &mut words);
                } else {
                    cardinal_text(n, &mut words)?;
                }
            }
        } else if let Some(currency) =
            currency.filter(|_| w.split_once('.').is_none_or(|(_, f)| f.len() < 3))
        {
            let (unit, fraction_unit) = currency.units();
            let (ip, fp) = num.split_once('.').unwrap_or((&num, ""));
            let (major, minor) = (integer(ip)?, integer(fp)?);
            if minor == 0.0 || major != 0.0 {
                cardinal_text(ip, &mut words)?;
                words.push(if major == 1.0 {
                    unit
                } else {
                    match unit {
                        "dollar" => "dollars",
                        "pound" => "pounds",
                        _ => "euros",
                    }
                });
            }
            if minor != 0.0 {
                if major != 0.0 {
                    words.push("and");
                }
                cardinal_text(fp, &mut words)?;
                words.push(if fraction_unit == "cent" && minor != 1.0 {
                    "cents"
                } else {
                    fraction_unit
                });
            }
        } else if !w.contains('.') {
            if ordinal_suffix {
                ordinal(&num, &mut words)?;
            } else {
                cardinal_text(&num, &mut words)?;
            }
        } else if w.starts_with('.') {
            words.push("point");
            digits(&w[1..], &mut words);
        } else {
            let rendered = js_number(integer(&num)?);
            let (ip, fp) = rendered.split_once('.').unwrap_or((&rendered, "0"));
            cardinal_text(ip, &mut words)?;
            if !fp.bytes().all(|d| d.is_ascii_digit()) {
                return None;
            }
            words.push("point");
            digits(fp, &mut words);
        }
        let mut ps = String::new();
        for (i, w) in words.into_iter().enumerate() {
            if i > 0 {
                ps.push(' ');
            }
            let p = match w {
                "point" | "O" => self.lookup(w, Some(-2.0), None),
                "dollars" | "pounds" | "euros" | "cents" => self.stem_s(w, None, None),
                _ => self.lookup(w, None, None),
            }?;
            ps.push_str(&p);
        }
        if ps.is_empty() {
            return None;
        }
        match suffix {
            "s" | "'s" => inflect_s(ps),
            "ed" | "'d" => inflect_ed(ps),
            "ing" => inflect_ing(ps),
            _ => Some(ps),
        }
    }
}
