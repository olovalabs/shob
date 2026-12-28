//! Native port of the bundled Paradee misaki-lite frontend (Apache-2.0),
//! derived from misaki 0.9's American English G2P.

use super::plx::{Lexicon, Pronunciation};
use regex::Regex;
use std::{borrow::Cow, sync::LazyLock};
use unicode_normalization::UnicodeNormalization;

#[path = "misaki/numbers.rs"]
mod numbers;

const VOWELS: &str = "AIOQWYaiuæɑɒɔəɛɜɪʊʌᵻ";
const CONSONANTS: &str = "bdfhjklmnpstvwzðŋɡɹɾʃʒʤʧθ";
const TAUS: &str = "AIOWYiuæɑəɛɪɹʊʌ";
const PUNCTS: &str = ";:,.!?—…";
const JUNK: &str = "',-._‘’/";
const ABBREVS: &str = "Adm Ala Apr Ariz Ark Aug Bros Calif Capt Cmdr Co Col Colo Conn Corp Dec Del Dr Feb Fla Ft Ga Gen Gov Ill Inc Ind Jan Jr Jul Jun Kan Kans Ky La Lt Ltd Mar Mass Md Messrs Mfg Mich Minn Miss Mo Mont Mr Mrs Ms Mt Neb Nebr Nev Nov Oct Okla Ore Pa Ph Prof Rep Rev Sen Sep Sept Sgt Sr St Tenn Va Wash Wis co vs etc";

static LETTER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\p{L}$").unwrap());
static SUBTOKEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^(?:(?P<acronym>\p{Lu})\p{Lu}\p{Ll}|(?:[0-9]?[,.]?[0-9])+|[-_]+|['‘’]{2,}|",
        r"(?P<camel>\p{L}*?(?:['‘’]\p{L})*?\p{Ll})\p{Lu}|",
        r"\p{L}+(?:['‘’]\p{L})*|[^-_\p{L}'‘’0-9]|['‘’]+$)"
    ))
    .unwrap()
});

fn letter(c: char) -> bool {
    c.is_ascii_alphabetic() || (!c.is_ascii() && LETTER.is_match(c.encode_utf8(&mut [0; 4])))
}

fn apply_stress(mut ps: String, stress: Option<f32>) -> String {
    let Some(stress) = stress else { return ps };
    if stress < -1.0 {
        ps.retain(|c| !"ˈˌ".contains(c));
    } else if stress == -1.0 || ((stress == 0.0 || stress == -0.5) && ps.contains('ˈ')) {
        ps.retain(|c| c != 'ˌ');
        return ps.replace('ˈ', "ˌ");
    } else if !ps.contains(['ˈ', 'ˌ']) {
        if (stress >= 0.5 || stress == 0.0)
            && let Some(i) = ps.find(|c| VOWELS.contains(c))
        {
            ps.insert(i, if stress > 1.0 { 'ˈ' } else { 'ˌ' });
        }
    } else if stress >= 1.0 && !ps.contains('ˈ') {
        return ps.replace('ˌ', "ˈ");
    }
    ps
}

#[derive(Clone, Copy, Default)]
struct Context {
    vowel: Option<bool>,
    next_word: bool,
}

impl Context {
    fn advance(&mut self, ps: &str, next_word: bool) {
        for c in ps.chars() {
            if PUNCTS.contains(c) {
                self.vowel = None;
                break;
            }
            if VOWELS.contains(c) {
                self.vowel = Some(true);
                break;
            }
            if CONSONANTS.contains(c) {
                self.vowel = Some(false);
                break;
            }
        }
        self.next_word = next_word;
    }
}

struct Frontend<'a>(&'a mut Lexicon);

type Stress = Option<f32>;

fn upper(w: &str) -> bool {
    if w.is_ascii() {
        !w.bytes().any(|b| b.is_ascii_lowercase())
    } else {
        w == w.to_uppercase()
    }
}
fn lower(w: &str) -> Cow<'_, str> {
    if w.is_ascii() && !w.bytes().any(|b| b.is_ascii_uppercase()) {
        Cow::Borrowed(w)
    } else {
        Cow::Owned(w.to_lowercase())
    }
}
fn tail(w: &str) -> &str {
    &w[w.chars().next().map_or(0, char::len_utf8)..]
}
fn length(w: &str) -> usize {
    if w.is_ascii() {
        w.len()
    } else {
        w.encode_utf16().count()
    }
}

fn symbol(w: &str) -> Option<&'static str> {
    match w {
        "%" => Some("percent"),
        "&" => Some("and"),
        "+" => Some("plus"),
        "@" => Some("at"),
        _ => None,
    }
}

impl Frontend<'_> {
    fn spell(&mut self, w: &str) -> Option<String> {
        let mut out = String::new();
        for c in w.chars().filter(|&c| letter(c)) {
            let Pronunciation::Plain(p) = self.0.get(&c.to_uppercase().to_string())? else {
                return None;
            };
            out.push_str(&p);
        }
        let mut ps = apply_stress(out, Some(0.0));
        if let Some(i) = ps.rfind('ˌ') {
            ps.replace_range(i..i + 'ˌ'.len_utf8(), "ˈ");
        }
        Some(ps)
    }

    fn lookup(&mut self, w: &str, stress: Stress, ctx: Option<Context>) -> Option<String> {
        let lc;
        let w = if upper(w) && !self.0.has(w) {
            lc = lower(w);
            &lc
        } else {
            w
        };
        let p = match self.0.get(w) {
            Some(Pronunciation::Plain(p)) => return Some(apply_stress(p, stress)),
            Some(Pronunciation::Context(p)) => p,
            None => return self.spell(w),
        };
        if length(w) > 1 && upper(w) && p.get("NOUN").is_some_and(serde_json::Value::is_null) {
            return self.spell(w);
        }
        let key = if ctx.is_some_and(|c| c.vowel.is_none()) && p.get("None").is_some() {
            "None"
        } else {
            "DEFAULT"
        };
        match p[key].as_str() {
            Some(ps) => Some(apply_stress(ps.to_owned(), stress)),
            None => self.spell(w),
        }
    }

    fn known(&mut self, w: &str) -> bool {
        self.0.has(w)
            || symbol(w).is_some()
            || (!w.is_empty()
                && w.bytes().all(|b| b.is_ascii_alphabetic())
                && (w.len() == 1 || (upper(w) && self.0.has(&lower(w))) || upper(&w[1..])))
    }

    fn stem_s(&mut self, w: &str, stress: Stress, ctx: Option<Context>) -> Option<String> {
        let n = length(w);
        let stem = w.strip_suffix('s')?;
        if n < 3 {
            return None;
        }
        let y;
        let stem = if !w.ends_with("ss") && self.known(stem) {
            stem
        } else if let Some(s) = w
            .strip_suffix("'s")
            .or_else(|| {
                (n > 4 && !w.ends_with("ies"))
                    .then(|| w.strip_suffix("es"))
                    .flatten()
            })
            .filter(|s| self.known(s))
        {
            s
        } else if n > 4
            && let Some(s) = w.strip_suffix("ies")
        {
            y = format!("{s}y");
            if !self.known(&y) {
                return None;
            }
            &y
        } else {
            return None;
        };
        inflect_s(self.lookup(stem, stress, ctx)?)
    }

    fn stem_ed(&mut self, w: &str, stress: Stress, ctx: Option<Context>) -> Option<String> {
        let n = length(w);
        let stem = w.strip_suffix('d')?;
        if n < 4 {
            return None;
        }
        let stem = if !w.ends_with("dd") && self.known(stem) {
            stem
        } else if n > 4 && !w.ends_with("eed") {
            w.strip_suffix("ed").filter(|s| self.known(s))?
        } else {
            return None;
        };
        inflect_ed(self.lookup(stem, stress, ctx)?)
    }

    fn stem_ing(&mut self, w: &str, stress: Stress, ctx: Option<Context>) -> Option<String> {
        let n = length(w);
        let stem = w.strip_suffix("ing")?;
        if n < 5 {
            return None;
        }
        let e;
        let stem = if n > 5 && self.known(stem) {
            stem
        } else {
            e = format!("{stem}e");
            if self.known(&e) {
                &e
            } else {
                let (i, last) = stem.char_indices().next_back()?;
                let cut = &stem[..i];
                if n > 5
                    && (stem.ends_with("ck")
                        || ("bcdgklmnprstvxz".contains(last) && cut.ends_with(last)))
                    && self.known(cut)
                {
                    cut
                } else {
                    return None;
                }
            }
        };
        inflect_ing(self.lookup(stem, stress, ctx)?)
    }

    fn special(&mut self, w: &str, ctx: Context) -> Option<String> {
        if let Some(s) = symbol(w) {
            return self.lookup(s, None, Some(ctx));
        }
        if w.trim_matches('.').contains('.')
            && w.chars().all(|c| c == '.' || letter(c))
            && w.split('.').all(|s| length(s) < 3)
        {
            return self.spell(w);
        }
        let fixed = match w {
            "a" | "A" => {
                if ctx.next_word {
                    "ɐ"
                } else {
                    "ˈA"
                }
            }
            "am" if ctx.vowel.is_some() => "ɐm",
            "am" | "Am" | "AM" => return self.plain("am"),
            "an" | "An" | "AN" => "ɐn",
            "I" => "ˌI",
            "to" | "To" => match ctx.vowel {
                None => return self.plain("to"),
                Some(true) => "tʊ",
                Some(false) => "tə",
            },
            "in" | "In" | "IN" => {
                if ctx.vowel.is_none() {
                    "ˈɪn"
                } else {
                    "ɪn"
                }
            }
            "the" | "The" | "THE" => {
                if ctx.vowel == Some(true) {
                    "ði"
                } else {
                    "ðə"
                }
            }
            "used" | "Used" | "USED" => {
                let Pronunciation::Context(p) = self.0.get("used")? else {
                    return None;
                };
                return p["DEFAULT"].as_str().map(str::to_owned);
            }
            _ if w.trim_end_matches('.').eq_ignore_ascii_case("vs") && !w.ends_with("..") => {
                return self.lookup("versus", None, Some(ctx));
            }
            _ => return None,
        };
        Some(fixed.to_owned())
    }

    fn plain(&mut self, w: &str) -> Option<String> {
        match self.0.get(w)? {
            Pronunciation::Plain(p) => Some(p),
            Pronunciation::Context(_) => None,
        }
    }

    fn word(&mut self, w: &str, lc: &str, stress: Stress, ctx: Context) -> Option<String> {
        if let Some(p) = self.special(w, ctx) {
            return Some(p);
        }
        let ctx = Some(ctx);
        let w = if length(w) > 1
            && w != lc
            && w.chars().any(letter)
            && w.chars().all(|c| c == '\'' || letter(c))
            && !self.0.has(w)
            && (upper(w) || tail(w) == lower(tail(w)))
            && (self.0.has(lc)
                || self.stem_s(lc, stress, ctx).is_some()
                || self.stem_ed(lc, stress, ctx).is_some()
                || self.stem_ing(lc, stress, ctx).is_some())
        {
            lc
        } else {
            w
        };
        if self.known(w) {
            return self.lookup(w, stress, ctx);
        }
        if let Some(s) = w.strip_suffix("s'") {
            let possessive = format!("{s}'s");
            if self.known(&possessive) {
                return self.lookup(&possessive, stress, ctx);
            }
        }
        if let Some(s) = w.strip_suffix('\'').filter(|s| self.known(s)) {
            return self.lookup(s, stress, ctx);
        }
        self.stem_s(w, stress, ctx)
            .or_else(|| self.stem_ed(w, stress, ctx))
            .or_else(|| self.stem_ing(w, stress.or(Some(0.5)), ctx))
            .or_else(|| {
                (w.len() > 126 && w.bytes().all(|b| b.is_ascii_alphabetic()))
                    .then(|| self.spell(w))
                    .flatten()
            })
    }

    fn resolve(
        &mut self,
        w: &str,
        head: bool,
        currency: Option<Currency>,
        ctx: Context,
    ) -> Option<String> {
        let normalized;
        let w = if w.is_ascii() {
            w
        } else {
            normalized = w
                .chars()
                .map(|c| if "‘’".contains(c) { '\'' } else { c })
                .nfkc()
                .collect::<String>();
            &normalized
        };
        let lc = lower(w);
        let stress = if w == lc {
            None
        } else if upper(w) {
            Some(2.0)
        } else {
            Some(0.5)
        };
        if let Some(mut ps) = self.word(w, &lc, stress, ctx) {
            if let Some(currency) = currency {
                ps.push(' ');
                let unit = format!("{}s", currency.units().0);
                ps.push_str(&self.stem_s(&unit, None, None)?);
            }
            return Some(ps);
        }
        self.number(w, head, currency)
    }
}

fn inflect_s(mut p: String) -> Option<String> {
    let c = p.chars().next_back()?;
    p.push_str(if "ptkfθ".contains(c) {
        "s"
    } else if "szʃʒʧʤ".contains(c) {
        "ᵻz"
    } else {
        "z"
    });
    Some(p)
}

fn inflect_ed(mut p: String) -> Option<String> {
    let mut cs = p.chars().rev();
    let c = cs.next()?;
    let suffix = if "pkfθʃsʧ".contains(c) {
        "t"
    } else if c == 'd' {
        "ᵻd"
    } else if c != 't' {
        "d"
    } else {
        match cs.next() {
            None => "ɪd",
            Some(c) if TAUS.contains(c) => {
                p.pop();
                "ɾᵻd"
            }
            _ => "ᵻd",
        }
    };
    p.push_str(suffix);
    Some(p)
}

fn inflect_ing(mut p: String) -> Option<String> {
    let mut cs = p.chars().rev();
    if cs.next()? == 't' && cs.next().is_some_and(|c| TAUS.contains(c)) {
        p.pop();
        p.push('ɾ');
    }
    p.push_str("ɪŋ");
    Some(p)
}

#[derive(Clone, Copy)]
enum Currency {
    Dollar,
    Pound,
    Euro,
}

impl Currency {
    fn from_char(c: char) -> Option<Self> {
        match c {
            '$' => Some(Self::Dollar),
            '£' => Some(Self::Pound),
            '€' => Some(Self::Euro),
            _ => None,
        }
    }
    fn units(self) -> (&'static str, &'static str) {
        match self {
            Self::Dollar => ("dollar", "cent"),
            Self::Pound => ("pound", "pence"),
            Self::Euro => ("euro", "cent"),
        }
    }
}

struct Token<'a> {
    kind: Kind<'a>,
    space: bool,
    currency: Option<Currency>,
}

enum Kind<'a> {
    Punct(&'static str),
    Group(Vec<&'a str>),
}

impl<'a> Token<'a> {
    fn new(kind: Kind<'a>, currency: Option<Currency>) -> Self {
        Self {
            kind,
            currency,
            space: false,
        }
    }
    fn number_like(&self) -> bool {
        let Kind::Group(subs) = &self.kind else {
            return false;
        };
        subs.first()
            .is_some_and(|w| w.bytes().any(|b| b.is_ascii_digit()))
            || matches!(
                subs.concat().to_lowercase().as_str(),
                "hundred" | "thousand" | "million" | "billion" | "trillion"
            )
    }
}

fn subtokenize<'a>(piece: &'a str, subs: &mut Vec<&'a str>) {
    let mut rest = piece;
    if let Some(pos) = rest.strip_prefix('-')
        && let Some(m) = SUBTOKEN.find(pos)
        && m.as_str()
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_digit() || b == b'.' || b == b',')
        && m.as_str().bytes().any(|b| b.is_ascii_digit())
    {
        let end = 1 + m.end();
        subs.push(&rest[..end]);
        rest = &rest[end..];
    }
    while !rest.is_empty() {
        // The original regexp is global, not sticky: unmatched characters are skipped.
        if rest.len() == piece.len() && rest.starts_with(['\'', '‘', '’']) {
            let end = rest.find(|c| !"'‘’".contains(c)).unwrap_or(rest.len());
            subs.push(&rest[..end]);
            rest = &rest[end..];
        } else if let Some(caps) = SUBTOKEN.captures(rest) {
            let m = caps
                .name("acronym")
                .or_else(|| caps.name("camel"))
                .unwrap_or_else(|| caps.get(0).unwrap());
            subs.push(m.as_str());
            rest = &rest[m.end()..];
        } else {
            rest = tail(rest);
        }
    }
}

fn abbreviation(s: &str) -> bool {
    let letters =
        |x: &str| !x.is_empty() && x.len() <= 2 && x.bytes().all(|b| b.is_ascii_alphabetic());
    (s.len() == 1 && letters(s))
        || (s.contains('.') && s.split('.').all(letters))
        || ABBREVS.split_ascii_whitespace().any(|a| a == s)
}

fn js_space(c: char) -> bool {
    matches!(c, '\u{0009}'..='\u{000d}' | ' ' | '\u{00a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}')
}

fn tokenize(text: &str) -> Vec<Token<'_>> {
    let mut toks = Vec::<Token>::new();
    let mut quote_open = false;
    for mut chunk in text.split(js_space).filter(|s| !s.is_empty()) {
        let mut close = Vec::new();
        while let Some(c) = chunk.chars().next().filter(|c| "\"“‘([{$£€".contains(*c)) {
            let ps = match c {
                '"' => {
                    quote_open = !(quote_open
                        && !tail(chunk).chars().any(|c| letter(c) || c.is_ascii_digit()));
                    if quote_open { "“" } else { "”" }
                }
                '“' | '‘' => {
                    quote_open = true;
                    "“"
                }
                '(' | '[' | '{' => "(",
                _ => "",
            };
            toks.push(Token::new(Kind::Punct(ps), Currency::from_char(c)));
            chunk = tail(chunk);
        }
        while let Some(c) = chunk
            .chars()
            .next_back()
            .filter(|c| "\"”)]}.,;:!?…".contains(*c))
        {
            if c == '.' {
                if abbreviation(&chunk[..chunk.len() - 1]) {
                    break;
                }
                if let Some(prefix) = chunk.strip_suffix("...") {
                    close.push("...");
                    chunk = prefix;
                    continue;
                }
            }
            close.push(match c {
                '"' | '”' => "”",
                ')' | ']' | '}' => ")",
                '.' => ".",
                ',' => ",",
                ';' => ";",
                ':' => ":",
                '!' => "!",
                '?' => "?",
                '…' => "…",
                _ => unreachable!(),
            });
            chunk = &chunk[..chunk.len() - c.len_utf8()];
        }
        static DASH: LazyLock<Regex> = LazyLock::new(|| Regex::new("—|–|…|--").unwrap());
        let mut start = 0;
        for m in DASH.find_iter(chunk) {
            let piece = &chunk[start..m.start()];
            push_group(&mut toks, piece);
            toks.push(Token::new(
                Kind::Punct(if m.as_str() == "…" { "…" } else { "—" }),
                None,
            ));
            start = m.end();
        }
        push_group(&mut toks, &chunk[start..]);
        for ps in close.into_iter().rev() {
            if ps == "”" {
                quote_open = false;
            }
            toks.push(Token::new(Kind::Punct(ps), None));
        }
        if let Some(last) = toks.last_mut() {
            last.space = true;
        }
    }
    for i in 0..toks.len() {
        if matches!(toks[i].kind, Kind::Punct(_))
            && let Some(currency) = toks[i].currency
        {
            let mut j = i + 1;
            while toks.get(j + 1).is_some_and(Token::number_like) {
                j += 1;
            }
            if toks.get(j).is_some_and(Token::number_like) {
                toks[j].currency = Some(currency);
            }
        }
    }
    toks
}

fn push_group<'a>(toks: &mut Vec<Token<'a>>, piece: &'a str) {
    if piece.is_empty() {
        return;
    }
    if piece == "-" {
        toks.push(Token::new(Kind::Punct("—"), None));
        return;
    }
    let mut subs = Vec::new();
    subtokenize(piece, &mut subs);
    toks.push(Token::new(Kind::Group(subs), None));
}

fn resolve_group(subs: &[&str], mut ps: Vec<String>) -> String {
    let mut kinds = 0u8;
    let mut slash = false;
    for c in subs.iter().flat_map(|s| s.chars()) {
        slash |= c == '/';
        if !JUNK.contains(c) {
            kinds |= if letter(c) {
                1
            } else if c.is_ascii_digit() {
                2
            } else {
                4
            };
        }
    }
    let prespace = slash || kinds.count_ones() > 1;
    if !prespace {
        let mut ranks: Vec<_> = ps
            .iter()
            .enumerate()
            .filter(|(_, p)| !p.is_empty())
            .map(|(i, p)| {
                (
                    p.contains('ˈ'),
                    p.chars()
                        .map(|c| if "AIOQWYʤʧ".contains(c) { 2 } else { 1 })
                        .sum::<usize>(),
                    i,
                )
            })
            .collect();
        if ranks.len() == 2 && length(subs[ranks[0].2]) == 1 {
            let i = ranks[1].2;
            ps[i] = apply_stress(std::mem::take(&mut ps[i]), Some(-0.5));
        } else if ranks.len() >= 2 && ranks.iter().filter(|r| r.0).count() > ranks.len().div_ceil(2)
        {
            let n = ranks.len() / 2;
            ranks.sort_unstable();
            for (_, _, i) in ranks.into_iter().take(n) {
                ps[i] = apply_stress(std::mem::take(&mut ps[i]), Some(-0.5));
            }
        }
    }
    let mut out = String::new();
    for p in ps {
        if prespace && !p.is_empty() && !out.is_empty() && !out.ends_with(js_space) {
            out.push(' ');
        }
        out.push_str(&p);
    }
    out
}

pub(super) fn phonemize(lexicon: &mut Lexicon, text: &str) -> String {
    let mut frontend = Frontend(lexicon);
    let toks = tokenize(text);
    let mut ctx = Context::default();
    let mut resolved = Vec::with_capacity(toks.len());
    for t in toks.into_iter().rev() {
        let p = match t.kind {
            Kind::Punct(p) => {
                ctx.advance(p, false);
                p.to_owned()
            }
            Kind::Group(subs) => {
                let mut ps = vec![String::new(); subs.len()];
                let mut right = subs.len();
                while right != 0 {
                    for left in 0..right {
                        let merged = if left + 1 == right {
                            Cow::Borrowed(subs[left])
                        } else {
                            Cow::Owned(subs[left..right].concat())
                        };
                        let currency = if right == subs.len() {
                            t.currency
                        } else {
                            None
                        };
                        if let Some(p) = frontend.resolve(&merged, left == 0, currency, ctx) {
                            ctx.advance(&p, true);
                            ps[left] = p;
                            right = left;
                            break;
                        }
                        if left + 1 == right {
                            // The server never configured the JS eSpeak fallback. Keep
                            // resolvable parts without depending on an external phonemizer.
                            right -= 1;
                            break;
                        }
                    }
                }
                if ps.len() == 1 {
                    ps.pop().unwrap()
                } else {
                    resolve_group(&subs, ps)
                }
            }
        };
        resolved.push((p, t.space));
    }
    let mut out = String::new();
    for (p, space) in resolved.into_iter().rev() {
        for c in p.chars() {
            out.push(match c {
                'ɾ' => 'T',
                'ʔ' => 't',
                _ => c,
            });
        }
        if space {
            out.push(' ');
        }
    }
    out.truncate(out.trim_end_matches(js_space).len());
    let leading = out.len() - out.trim_start_matches(js_space).len();
    if leading != 0 {
        out.drain(..leading);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_english_matches_misaki_lite() {
        let mut lex = Lexicon::new(&wasmi::Engine::default()).unwrap();
        // Captured from g2p() with the bundled us.plx2 and plx2_nn.wasm.
        let fixtures = [
            (
                "A cat, an owl, the ant, the dog.",
                "ɐ kˈæt, ɐn ˈWl, ði ˈænt, ðə dˈɔɡ.",
            ),
            (
                "I am in, and I am going to Edinburgh.",
                "ˌI ɐm ˈɪn, ænd ˌI ɐm ɡˈOɪŋ tʊ ˈɛdənbəɹə.",
            ),
            (
                "NASA, US, IT, U.S.A., and Dr. Jones.",
                "nˈæsə, jˌuˈɛs, ˌItˈi, jˌuˌɛsˈA, ænd dˈɑktəɹ ʤˈOnz.",
            ),
            (
                "The cats walked, waited, and started running.",
                "ðə kˈæts wˈɔkt, wˈATᵻd, ænd stˈɑɹTᵻd ɹˈʌnɪŋ.",
            ),
            (
                "In 1905, 2024, and 2001: the 21st and 103rd.",
                "ɪn nˌIntˈin ˈO fˈIv, twˈɛnti twˈɛnti fˈɔɹ, ænd tˈu θˈWzᵊnd wˈʌn: ðə twˈɛnti fˈɜɹst ænd wˈʌn hˈʌndɹəd θˈɜɹd.",
            ),
            (
                "$1.05, £2.50, €0.02, $5 million, 50%, and -12.30.",
                "wˈʌn dˈɑləɹ ænd fˈIv sˈɛnts, tˈu pˈWndz ænd fˈɪfti pˈɛns, tˈu sˈɛnts, fˈIv mˈɪljᵊn dˈɑləɹz, fˈɪfti pəɹsˈɛnt, ænd mˈInəs twˈɛlv pYnt θɹˈi.",
            ),
            (
                "“Well-known” — CamelCase / fooBar... A/B & C+D @ home.",
                "“wˌɛlnˈOn” — kˌæmˈɪlkˌAs  fˈʊbəɹ... ɐ bˈi ænd sˈi plˈʌs dˈi æt hˈOm.",
            ),
            (
                "Blorfington glorped the snazzlewhumps.",
                "blˈɔɹfɪŋtᵊn ɡlˈɔɹpt ðə snˈæzᵊlhhˌʌmps.",
            ),
            (
                "v2.0 abc123 xyz012 1990s 2nd .05 0012 1.2.3",
                "vˈi tˈu zˈɪɹO æbk wˈʌn twˈɛnti θɹˈi zˈɪz zˈɪɹO wˈʌn tˈu nˌIntˈin nˈIndiz sˈɛkənd pYnt zˈɪɹO fˈIv twˈɛlv wˈʌn tˈu θɹˈi",
            ),
            (
                "A. to. in. am. used vs. used.",
                "ɐ tu. ˈɪn. æm. jˈuzd vˈɜɹsəs jˈuzd.",
            ),
            (
                "Jean-Luc met McDonald and O’Reilly.",
                "ʤˈinlˌuk mˈɛt məkdˈɑnəld ænd ˌOɹˈIᵊli.",
            ),
        ];
        for (text, expected) in fixtures {
            assert_eq!(phonemize(&mut lex, text), expected, "{text}");
        }
        assert_eq!(phonemize(&mut lex, "Ａ cat."), "ɐ kˈæt.");
    }

    #[test]
    fn words_beyond_the_neural_limit_are_spelled() {
        let mut lex = Lexicon::new(&wasmi::Engine::default()).unwrap();
        let letters = "q".repeat(127);
        let p = phonemize(&mut lex, &letters);
        assert_eq!(p.matches('k').count(), 127);
        assert_eq!(p.matches('ˈ').count(), 1);
        assert!(p.ends_with("kjˈu"));
    }
}
