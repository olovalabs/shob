// Rust port of mesmer.tools' mesm-tts PLX2 frontend (Copyright 2026
// mesmer.tools, Apache-2.0), including the re-encoded Misaki US lexicon.
// See voice_call_heart/NOTICE and LICENSE for upstream credits and terms.

use std::{borrow::Cow, cmp::Ordering, collections::HashMap};

use anyhow::{Context, Result, ensure};
use serde_json::Value;
use wasmi::{Engine, Instance, Memory, Module, Store, TypedFunc};

const LEXICON: &[u8] = include_bytes!("frontend/us.plx2");
const G2P_WASM: &[u8] = include_bytes!("frontend/plx2_nn.wasm");
const BLOCK_SIZE: usize = 32;
const MAX_IDS: usize = 128;
const MAX_PHONES: usize = 2 * MAX_IDS;
const CACHE_LIMIT: usize = 4096;
const FULL: u8 = 254;
const CONTEXT: u8 = 255;
const TAUS: &str = "AIOWYiuæɑəɛɪɹʊʌ";

const SUFFIXES: &[(&str, &str, bool)] = &[
    ("ness", "nəs", true),
    ("less", "ləs", true),
    ("ment", "mənt", true),
    ("ly", "li", true),
    ("ful", "fəl", true),
    ("ship", "ʃɪp", false),
    ("like", "lIk", false),
    ("hood", "hʊd", false),
    ("ward", "wəɹd", false),
    ("wards", "wəɹdz", false),
    ("wise", "wIz", false),
    ("able", "əbəl", false),
    ("ist", "ɪst", false),
    ("ism", "ɪzəm", false),
    ("est", "əst", true),
    ("er", "əɹ", true),
    ("ers", "əɹz", false),
    ("ing", "ɪŋ", false),
    ("ings", "ɪŋz", false),
    ("ed", "d", false),
];
const PREFIXES: &[(&str, &str)] = &[
    ("un", "ʌn"),
    ("non", "nɑn"),
    ("re", "ɹi"),
    ("pre", "pɹi"),
    ("dis", "dɪs"),
    ("mis", "mɪs"),
    ("over", "ˌOvəɹ"),
    ("under", "ˌʌndəɹ"),
    ("out", "ˌWt"),
    ("sub", "sʌb"),
    ("anti", "ˌænti"),
    ("semi", "sˌɛmi"),
    ("super", "sˌupəɹ"),
    ("inter", "ˌɪntəɹ"),
    ("multi", "mˌʌlti"),
    ("post", "pˌOst"),
    ("auto", "ˌɔtO"),
];

#[derive(Clone)]
pub(super) enum Pronunciation {
    Plain(String),
    Context(Value),
}

pub(super) struct Lexicon {
    dictionary: Dictionary,
    neural: Neural,
    lower_title: bool,
    cache: HashMap<String, Pronunciation>,
}

impl Lexicon {
    pub(super) fn new(engine: &Engine) -> Result<Self> {
        let mut bytes = Bytes(LEXICON);
        ensure!(bytes.take(4)? == b"PLX2", "invalid PLX2 magic");
        let flags = bytes.number()?;
        ensure!((flags >> 8) & 255 == 2, "unsupported PLX2 version");
        let dim = bytes.number()?;
        let layers = bytes.number()?;
        let n_chars = bytes.number()?;
        let n_phones = bytes.number()?;
        let entries = bytes.number()?;
        let chars_len = bytes.number()?;
        let phones_len = bytes.number()?;
        let alphabet_len = bytes.number()?;
        let weights_len = bytes.number()?;
        let keys_len = bytes.number()?;
        let patches = bytes.number()?;
        let mids_len = bytes.number()?;
        let contexts_len = bytes.number()?;

        let chars = bytes.take(chars_len)?;
        let phones = bytes.text(phones_len)?.chars().collect::<Vec<_>>();
        let alphabet = bytes.text(alphabet_len)?.chars().collect::<Vec<_>>();
        ensure!(
            chars.is_ascii() && chars.len() == n_chars,
            "invalid PLX2 input alphabet"
        );
        ensure!(
            phones.len() == n_phones && !phones.is_empty(),
            "invalid PLX2 output alphabet"
        );
        // Patches count JavaScript UTF-16 units; every bundled phone is a single unit.
        ensure!(
            phones.iter().all(|c| c.len_utf16() == 1),
            "invalid PLX2 patch alphabet"
        );
        let weights = bytes.take(weights_len)?;
        let prefixes = bytes.take(entries)?;
        let keys = bytes.take(keys_len)?;
        let modes = bytes.take(entries)?;
        let patch_front = bytes.take(patches)?;
        let patch_back = bytes.take(patches)?;
        let mids = bytes.take(mids_len)?;
        let contexts = bytes
            .text(contexts_len)?
            .lines()
            .map(serde_json::from_str)
            .collect::<serde_json::Result<Vec<Value>>>()
            .context("invalid PLX2 context JSON")?;
        ensure!(bytes.0.is_empty(), "trailing PLX2 data");
        ensure!(
            contexts.iter().all(Value::is_object),
            "invalid PLX2 context value"
        );
        let mut dictionary = Dictionary {
            prefixes,
            keys,
            modes,
            patch_front,
            patch_back,
            mids,
            alphabet,
            contexts,
            blocks: Vec::with_capacity(entries.div_ceil(BLOCK_SIZE)),
            max_key: 0,
        };
        dictionary.index()?;
        let neural = Neural::new(engine, dim, layers, flags, chars, phones, weights)?;
        Ok(Self {
            dictionary,
            neural,
            lower_title: flags & 2 != 0,
            cache: HashMap::new(),
        })
    }

    pub(super) fn get(&mut self, word: &str) -> Option<Pronunciation> {
        // A case twin can shrink a Unicode character to ASCII (for example K → k),
        // but a long input cannot fit the neural buffer or match an inflected key.
        if word.len() > 4 * (MAX_IDS - 2).max(self.dictionary.max_key + 5) {
            return None;
        }
        if let Some(hit) = self.cache.get(word) {
            return Some(hit.clone());
        }
        let result = self.resolve(word)?;
        remember(&mut self.cache, word, result.clone());
        Some(result)
    }

    pub(super) fn has(&mut self, word: &str) -> bool {
        // Membership of a patched entry is available without reconstructing it.
        if self.dictionary.find(word).is_some() {
            return true;
        }
        let bytes = word.as_bytes();
        bytes.len() >= 2
            && bytes.iter().all(|c| c.is_ascii_alphabetic() || *c == b'\'')
            && bytes.iter().any(u8::is_ascii_lowercase)
            && has_vowel(bytes)
    }

    fn resolve(&mut self, word: &str) -> Option<Pronunciation> {
        if let Some(result) = self.exact(word) {
            return Some(result);
        }
        let twin = case_twin(word);
        if let Some((twin, _)) = &twin
            && let Some(result) = self.exact(twin)
        {
            return Some(result);
        }
        let morph = match &twin {
            Some((other, true)) => self.morph(other).or_else(|| self.morph(word)),
            Some((other, false)) => self.morph(word).or_else(|| self.morph(other)),
            None => self.morph(word),
        };
        morph
            .or_else(|| self.predict(word))
            .map(Pronunciation::Plain)
    }

    fn predict(&mut self, word: &str) -> Option<String> {
        let word = if self.lower_title {
            if word.is_ascii() {
                let bytes = word.as_bytes();
                if bytes.len() >= 2
                    && bytes[0].is_ascii_uppercase()
                    && !bytes[1..].iter().any(u8::is_ascii_uppercase)
                {
                    Cow::Owned(word.to_ascii_lowercase())
                } else {
                    Cow::Borrowed(word)
                }
            } else {
                match case_twin(word) {
                    Some((other, true)) => Cow::Owned(other),
                    _ => Cow::Borrowed(word),
                }
            }
        } else {
            Cow::Borrowed(word)
        };
        self.neural.predict(&word)
    }

    fn exact(&mut self, word: &str) -> Option<Pronunciation> {
        let entry = self.dictionary.find(word)?;
        let dict = &self.dictionary;
        let ids = &dict.mids[entry.mid..];
        if entry.mode == CONTEXT {
            let index = u16::from_le_bytes([ids[0], ids[1]]);
            return Some(Pronunciation::Context(
                dict.contexts[usize::from(index)].clone(),
            ));
        }
        if entry.mode == FULL {
            let sound = ids
                .iter()
                .take_while(|&&id| id != 0)
                .map(|&id| dict.alphabet[usize::from(id) - 1])
                .collect();
            return Some(Pronunciation::Plain(sound));
        }
        let mut prediction = self.predict(word)?;
        let dict = &self.dictionary;
        let front = usize::from(dict.patch_front[entry.patch]);
        let back = usize::from(dict.patch_back[entry.patch]);
        if entry.mode == 0 && front + back == prediction.chars().count() {
            return Some(Pronunciation::Plain(prediction));
        }
        let keep = prediction
            .char_indices()
            .nth(front)
            .map_or(prediction.len(), |(i, _)| i);
        // JS slice(pr.length - back) uses an end-relative index if back exceeds
        // the length. The bundled patches normally fit their predictions.
        let tail = if back == 0 {
            prediction.len()
        } else {
            let mut chars = prediction.char_indices().rev();
            match chars.nth(back - 1) {
                Some((i, _)) => i,
                None => {
                    let n = prediction.chars().count();
                    prediction
                        .char_indices()
                        .nth(n.saturating_mul(2).saturating_sub(back))
                        .map_or(prediction.len(), |(i, _)| i)
                }
            }
        };
        // Move only the suffix (if present) to a fresh string when it must
        // survive truncating the prefix of the prediction.
        let suffix = &prediction[tail..];
        let middle = dict.mids[entry.mid..][..usize::from(entry.mode)]
            .iter()
            .map(|&id| dict.alphabet[usize::from(id) - 1]);
        if suffix.is_empty() {
            prediction.truncate(keep);
            prediction.extend(middle);
            Some(Pronunciation::Plain(prediction))
        } else {
            let mut sound = String::with_capacity(keep + usize::from(entry.mode) + suffix.len());
            sound.push_str(&prediction[..keep]);
            sound.extend(middle);
            sound.push_str(suffix);
            Some(Pronunciation::Plain(sound))
        }
    }

    fn plain(&mut self, word: &str) -> Option<String> {
        match self.exact(word)? {
            Pronunciation::Plain(sound) if !sound.is_empty() => Some(sound),
            _ => None,
        }
    }

    fn morph(&mut self, word: &str) -> Option<String> {
        let n = if word.is_ascii() {
            word.len()
        } else {
            word.encode_utf16().count()
        };
        if let Some(stem) = word.strip_suffix('s').filter(|_| n >= 3) {
            if !stem.ends_with('s')
                && let Some(sound) = self.plain(stem)
            {
                return Some(inflect_s(sound));
            }
            if let Some(base) = stem.strip_suffix('\'').or_else(|| {
                (n > 4 && !word.ends_with("ies"))
                    .then(|| stem.strip_suffix('e'))
                    .flatten()
            }) && let Some(sound) = self.plain(base)
            {
                return Some(inflect_s(sound));
            }
            if n > 4
                && let Some(base) = word.strip_suffix("ies")
                && let Some(sound) = self.stem_with(base, 'y')
            {
                return Some(inflect_s(sound));
            }
        }
        if let Some(stem) = word.strip_suffix('d').filter(|_| n >= 4) {
            if !stem.ends_with('d')
                && let Some(sound) = self.plain(stem)
            {
                return Some(inflect_ed(sound));
            }
            if n > 4
                && !word.ends_with("eed")
                && let Some(base) = stem.strip_suffix('e')
                && let Some(sound) = self.plain(base)
            {
                return Some(inflect_ed(sound));
            }
            if n > 5
                && let Some(base) = word.strip_suffix("ied")
                && let Some(sound) = self.stem_with(base, 'y')
            {
                return Some(inflect_ed(sound));
            }
        }
        if let Some(base) = word.strip_suffix("ing").filter(|_| n >= 5) {
            if let Some(sound) = (n > 5)
                .then(|| self.plain(base))
                .flatten()
                .or_else(|| self.stem_with(base, 'e'))
            {
                return Some(inflect_ing(sound));
            }
            if n > 6 && base.is_ascii() {
                let bytes = base.as_bytes();
                if bytes[bytes.len() - 1] == bytes[bytes.len() - 2]
                    && let Some(sound) = self.plain(&base[..base.len() - 1])
                {
                    return Some(inflect_ing(sound));
                }
            }
        }
        for &(suffix, phones, change_i) in SUFFIXES {
            if n > suffix.len() + 2
                && let Some(base) = word.strip_suffix(suffix)
            {
                let sound = self.plain(base).or_else(|| {
                    if change_i {
                        self.stem_with(base.strip_suffix('i')?, 'y')
                    } else {
                        None
                    }
                });
                if let Some(mut sound) = sound {
                    sound.push_str(phones);
                    return Some(sound);
                }
            }
        }
        for &(prefix, phones) in PREFIXES {
            if n > prefix.len() + 2
                && let Some(base) = word.strip_prefix(prefix)
                && let Some(sound) = self.plain(base)
            {
                let mut out = String::with_capacity(phones.len() + sound.len());
                out.push_str(phones);
                out.push_str(&sound);
                return Some(out);
            }
        }
        None
    }

    fn stem_with(&mut self, stem: &str, last: char) -> Option<String> {
        if !stem.is_ascii() || stem.len() >= self.dictionary.max_key {
            return None;
        }
        let mut word = String::with_capacity(stem.len() + last.len_utf8());
        word.push_str(stem);
        word.push(last);
        self.plain(&word)
    }
}

fn inflect_s(mut sound: String) -> String {
    let last = sound.chars().next_back().unwrap();
    sound.push_str(if "ptkfθ".contains(last) {
        "s"
    } else if "szʃʒʧʤ".contains(last) {
        "ᵻz"
    } else {
        "z"
    });
    sound
}

fn inflect_ed(mut sound: String) -> String {
    let mut chars = sound.chars().rev();
    let last = chars.next().unwrap();
    let ending = if "pkfθʃsʧ".contains(last) {
        "t"
    } else if last == 'd' {
        "ᵻd"
    } else if last != 't' {
        "d"
    } else {
        match chars.next() {
            None => "ɪd",
            Some(c) if TAUS.contains(c) => {
                sound.pop();
                "ɾᵻd"
            }
            Some(_) => "ᵻd",
        }
    };
    sound.push_str(ending);
    sound
}

fn inflect_ing(mut sound: String) -> String {
    let mut chars = sound.chars().rev();
    if chars.next() == Some('t') && chars.next().is_some_and(|c| TAUS.contains(c)) {
        sound.pop();
        sound.push('ɾ');
    }
    sound.push_str("ɪŋ");
    sound
}

fn case_twin(word: &str) -> Option<(String, bool)> {
    if word.is_ascii() {
        let bytes = word.as_bytes();
        if bytes.len() < 2 || bytes[1..].iter().any(u8::is_ascii_uppercase) {
            return None;
        }
        if bytes[0].is_ascii_uppercase() {
            return Some((word.to_ascii_lowercase(), true));
        }
        if bytes[0].is_ascii_lowercase() {
            let mut twin = word.to_owned();
            twin[..1].make_ascii_uppercase();
            return Some((twin, false));
        }
        return None;
    }
    let first = word.chars().next()?;
    let rest = word.get(first.len_utf8()..)?;
    if rest.is_empty() && first.len_utf16() == 1 {
        return None;
    }
    let lower = word.to_lowercase();
    let mut title: String = first.to_uppercase().collect();
    title.push_str(&rest.to_lowercase());
    if word == title && word != lower {
        Some((lower, true))
    } else if word == lower && word != title {
        Some((title, false))
    } else {
        None
    }
}

fn has_vowel(bytes: &[u8]) -> bool {
    bytes
        .iter()
        .any(|c| b"aeiouy".contains(&c.to_ascii_lowercase()))
}

fn remember<T>(cache: &mut HashMap<String, T>, word: &str, result: T) {
    if cache.len() == CACHE_LIMIT {
        cache.clear();
    }
    cache.insert(word.to_owned(), result);
}

struct Bytes<'a>(&'a [u8]);

impl<'a> Bytes<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (value, rest) = self
            .0
            .split_at_checked(n)
            .context("truncated PLX2 section")?;
        self.0 = rest;
        Ok(value)
    }

    fn text(&mut self, n: usize) -> Result<&'a str> {
        std::str::from_utf8(self.take(n)?).context("invalid PLX2 UTF-8")
    }

    fn number(&mut self) -> Result<usize> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into()?) as usize)
    }
}

struct Block {
    head: &'static [u8],
    lower: Box<[u8]>,
    key: usize,
    mid: usize,
    patch: usize,
}

struct Entry {
    mode: u8,
    mid: usize,
    patch: usize,
}

struct Dictionary {
    prefixes: &'static [u8],
    keys: &'static [u8],
    modes: &'static [u8],
    patch_front: &'static [u8],
    patch_back: &'static [u8],
    mids: &'static [u8],
    alphabet: Vec<char>,
    contexts: Vec<Value>,
    blocks: Vec<Block>,
    max_key: usize,
}

impl Dictionary {
    fn index(&mut self) -> Result<()> {
        ensure!(self.keys.is_ascii(), "bundled PLX2 keys must be ASCII");
        let (mut key, mut mid, mut patch, mut previous_len) = (0, 0, 0, 0);
        for (i, (&prefix, &mode)) in self.prefixes.iter().zip(self.modes).enumerate() {
            let (suffix, _) = nul_terminated(&self.keys[key..]).context("unterminated PLX2 key")?;
            let prefix = usize::from(prefix);
            ensure!(prefix <= previous_len, "invalid PLX2 key prefix");
            if i % BLOCK_SIZE == 0 {
                ensure!(prefix == 0, "invalid PLX2 block head");
                self.blocks.push(Block {
                    head: suffix,
                    lower: suffix.to_ascii_lowercase().into_boxed_slice(),
                    key,
                    mid,
                    patch,
                });
            }
            previous_len = prefix + suffix.len();
            self.max_key = self.max_key.max(previous_len);
            key += suffix.len() + 1;
            let rest = &self.mids[mid..];
            if mode == CONTEXT {
                let ids = rest.get(..2).context("truncated PLX2 context index")?;
                let index = u16::from_le_bytes([ids[0], ids[1]]);
                ensure!(
                    usize::from(index) < self.contexts.len(),
                    "invalid PLX2 context index"
                );
                mid += 2;
            } else {
                let phones = if mode == FULL {
                    nul_terminated(rest).context("unterminated PLX2 phones")?.0
                } else {
                    patch += 1;
                    rest.get(..usize::from(mode))
                        .context("truncated PLX2 patch")?
                };
                ensure!(
                    phones
                        .iter()
                        .all(|&id| id != 0 && usize::from(id) <= self.alphabet.len()),
                    "invalid PLX2 phone ID"
                );
                mid += phones.len() + usize::from(mode == FULL);
            }
        }
        ensure!(
            key == self.keys.len() && mid == self.mids.len() && patch == self.patch_front.len(),
            "PLX2 section lengths do not match entry table"
        );
        Ok(())
    }

    fn find(&self, word: &str) -> Option<Entry> {
        let word = word.as_bytes();
        if word.is_empty() || word.len() > self.max_key || !word.is_ascii() {
            return None;
        }
        let i = self
            .blocks
            .partition_point(|block| {
                match block
                    .lower
                    .iter()
                    .copied()
                    .cmp(word.iter().map(u8::to_ascii_lowercase))
                {
                    Ordering::Less => true,
                    Ordering::Equal => block.head <= word,
                    Ordering::Greater => false,
                }
            })
            .checked_sub(1)?;
        let block = &self.blocks[i];
        let start = i * BLOCK_SIZE;
        let end = (start + BLOCK_SIZE).min(self.modes.len());
        let (mut keys, mut mid, mut patch) = (&self.keys[block.key..], block.mid, block.patch);
        let mut matched = 0;
        for (&prefix, &mode) in self.prefixes[start..end]
            .iter()
            .zip(&self.modes[start..end])
        {
            let (suffix, remaining) = nul_terminated(keys)?;
            let prefix = usize::from(prefix);
            // An inherited mismatch remains a mismatch. Otherwise compare just
            // the stored suffix, without allocating or expanding any key.
            if matched >= prefix {
                matched = prefix
                    + suffix
                        .iter()
                        .zip(&word[prefix..])
                        .take_while(|(a, b)| a == b)
                        .count();
                if matched == word.len() && matched == prefix + suffix.len() {
                    return Some(Entry { mode, mid, patch });
                }
            }
            keys = remaining;
            match mode {
                CONTEXT => mid += 2,
                FULL => mid += self.mids[mid..].iter().position(|&b| b == 0)? + 1,
                _ => {
                    mid += usize::from(mode);
                    patch += 1;
                }
            }
        }
        None
    }
}

fn nul_terminated(bytes: &[u8]) -> Option<(&[u8], &[u8])> {
    let end = bytes.iter().position(|&b| b == 0)?;
    Some((&bytes[..end], &bytes[end + 1..]))
}

#[derive(Clone, Copy)]
enum Tensor {
    Half(usize),
    Quantized(usize, usize),
}

impl Tensor {
    fn floats(self) -> usize {
        match self {
            Self::Half(n) => n,
            Self::Quantized(rows, cols) => rows * cols,
        }
    }

    fn expand(self, source: &mut Bytes<'_>, dest: &mut [u8]) -> Result<()> {
        let mut output = dest.chunks_exact_mut(4);
        match self {
            Self::Half(n) => {
                for (src, dst) in source.take(n * 2)?.chunks_exact(2).zip(output) {
                    dst.copy_from_slice(&half(src).to_le_bytes());
                }
            }
            Self::Quantized(rows, cols) => {
                let scales = source.take(rows * 2)?;
                let quantized = source.take(rows * cols)?;
                for (scale, row) in scales.chunks_exact(2).zip(quantized.chunks_exact(cols)) {
                    let scale = half(scale);
                    for &weight in row {
                        output
                            .next()
                            .unwrap()
                            .copy_from_slice(&(f32::from(weight as i8) * scale).to_le_bytes());
                    }
                }
            }
        }
        Ok(())
    }
}

fn half(bytes: &[u8]) -> f32 {
    let bits = u32::from(u16::from_le_bytes([bytes[0], bytes[1]]));
    let exponent = (bits >> 10) & 31;
    let mantissa = bits & 1023;
    let sign = (bits & 32768) << 16;
    if exponent == 0 {
        let magnitude = (mantissa as f32 * (1.0 / 16_777_216.0)).to_bits();
        f32::from_bits(sign | magnitude)
    } else {
        let exponent = if exponent == 31 { 255 } else { exponent + 112 };
        f32::from_bits(sign | (exponent << 23) | (mantissa << 13))
    }
}

struct Neural {
    symbols: [u8; 128],
    phones: Vec<char>,
    store: Store<()>,
    memory: Memory,
    ids: i32,
    out: i32,
    predict: TypedFunc<(i32, i32, i32), i32>,
    cache: HashMap<String, String>,
}

impl Neural {
    fn new(
        engine: &Engine,
        d: usize,
        layers: usize,
        flags: usize,
        chars: &[u8],
        phones: Vec<char>,
        weights: &[u8],
    ) -> Result<Self> {
        use Tensor::{Half, Quantized};
        ensure!(
            d > 0 && d <= 256 && d % 4 == 0 && layers <= 32,
            "invalid PLX2 model dimensions"
        );
        let n_chars = chars.len();
        let vocab = phones.len() + 1;
        let embedding = if flags & 1 != 0 {
            Quantized(n_chars + 3, d)
        } else {
            Half((n_chars + 3) * d)
        };
        let tensors = [embedding, Quantized(2 * d, 3 * d), Half(2 * d)]
            .into_iter()
            .chain((0..layers).flat_map(|_| {
                [
                    Half(5 * d),
                    Half(d),
                    Half(d),
                    Half(d),
                    Quantized(2 * d, d),
                    Half(2 * d),
                    Quantized(d, 2 * d),
                    Half(d),
                ]
            }))
            .chain([Half(d), Half(d), Quantized(vocab, d), Half(vocab)]);
        let length = tensors
            .clone()
            .map(|tensor| tensor.floats() * 4)
            .sum::<usize>();
        let mut store = Store::new(engine, ());
        let module = Module::new(engine, G2P_WASM).context("compiling PLX2 G2P Wasm")?;
        let instance =
            Instance::new(&mut store, &module, &[]).context("instantiating PLX2 G2P Wasm")?;
        let memory = instance
            .get_memory(&store, "memory")
            .context("missing PLX2 Wasm memory")?;
        let alloc = instance.get_typed_func::<i32, i32>(&store, "plx2_alloc")?;
        let init =
            instance.get_typed_func::<(i32, i32, i32, i32, i32, i32), i32>(&store, "plx2_init")?;
        let predict = instance.get_typed_func::<(i32, i32, i32), i32>(&store, "plx2_predict")?;
        let weights_ptr = alloc.call(&mut store, i32::try_from(length)?)?;
        let ids = alloc.call(&mut store, (MAX_IDS * 4) as i32)?;
        let out = alloc.call(&mut store, (MAX_PHONES * 4) as i32)?;
        ensure!(
            weights_ptr > 0 && ids > 0 && out > 0,
            "PLX2 Wasm allocation failed"
        );
        let start = weights_ptr as usize;
        let buffer = memory.data_mut(&mut store);
        ensure!(
            ids as usize + MAX_IDS * 4 <= buffer.len()
                && out as usize + MAX_PHONES * 4 <= buffer.len(),
            "invalid PLX2 Wasm buffer"
        );
        let mut dest = buffer
            .get_mut(start..start + length)
            .context("invalid PLX2 Wasm weights buffer")?;
        let mut bytes = Bytes(weights);
        for tensor in tensors {
            let (current, rest) = dest.split_at_mut(tensor.floats() * 4);
            tensor.expand(&mut bytes, current)?;
            dest = rest;
        }
        ensure!(
            bytes.0.is_empty(),
            "PLX2 weight section length does not match model"
        );
        let initialized = init.call(
            &mut store,
            (
                d as i32,
                layers as i32,
                n_chars as i32,
                (vocab - 1) as i32,
                ((flags >> 2) & 1) as i32,
                weights_ptr,
            ),
        )?;
        ensure!(initialized >= 0, "PLX2 Wasm initialization failed");
        let mut symbols = [0; 128];
        for (i, &c) in chars.iter().enumerate() {
            ensure!(symbols[usize::from(c)] == 0, "duplicate PLX2 input symbol");
            symbols[usize::from(c)] = (i + 3) as u8;
        }
        Ok(Self {
            symbols,
            phones,
            store,
            memory,
            ids,
            out,
            predict,
            cache: HashMap::new(),
        })
    }

    fn predict(&mut self, word: &str) -> Option<String> {
        let bytes = word.as_bytes();
        if !(2..=MAX_IDS - 2).contains(&bytes.len()) || !has_vowel(bytes) {
            return None;
        }
        if let Some(hit) = self.cache.get(word) {
            return Some(hit.clone());
        }
        let len = bytes.len() + 2;
        let offset = self.ids as usize;
        let input = &mut self.memory.data_mut(&mut self.store)[offset..offset + len * 4];
        // The buffer starts zeroed; each ID is a positive byte in a Wasm i32.
        input[0] = 1;
        for (i, &byte) in bytes.iter().enumerate() {
            let id = *self.symbols.get(usize::from(byte))?;
            if id == 0 {
                return None;
            }
            input[(i + 1) * 4] = id;
        }
        input[(len - 1) * 4] = 2;
        let n = usize::try_from(
            self.predict
                .call(&mut self.store, (self.ids, len as i32, self.out))
                .ok()?,
        )
        .ok()?;
        if n > MAX_PHONES {
            return None;
        }
        let offset = self.out as usize;
        let output = self.memory.data(&self.store).get(offset..offset + n * 4)?;
        let mut sound = String::with_capacity(n);
        for id in output.chunks_exact(4) {
            let ix = u32::from_le_bytes(id.try_into().ok()?) as usize;
            sound.push(*self.phones.get(ix)?);
        }
        remember(&mut self.cache, word, sound.clone());
        Some(sound)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn bundled_plx2_matches_javascript_wasm_lookups() -> Result<()> {
        let mut lex = Lexicon::new(&Engine::default())?;
        for (word, expected) in [
            ("be", json!({"DEFAULT": "bi", "None": "bˈi"})),
            ("US", json!({"DEFAULT": "ˌʌs", "NOUN": null})),
        ] {
            assert!(lex.has(word), "{word}");
            let Some(Pronunciation::Context(actual)) = lex.get(word) else {
                panic!("missing contextual pronunciation for {word}");
            };
            assert_eq!(actual, expected, "{word}");
        }
        for (word, expected) in [
            ("abasement", "əbˈAsmənt"), // neural prediction ends in mᵊnt before the patch
            ("Abasements", "əbˈAsmənts"),
            ("unabasement", "ʌnəbˈAsmənt"),
            ("flibbertigibbet", "flˌɪbəɹɾiʤˈɪbət"),
            ("Flibbertigibbet", "flˌɪbəɹɾiʤˈɪbət"),
            ("NASA", "nˈæsə"),
        ] {
            let Some(Pronunciation::Plain(actual)) = lex.get(word) else {
                panic!("missing plain pronunciation for {word}");
            };
            assert_eq!(actual, expected, "{word}");
        }
        assert!(!lex.has("NASA"), "unknown uppercase words must spell out");
        assert!(lex.has("Flibbertigibbet"));
        assert!(!lex.has("ñandu"));
        assert!(lex.get("ñandu").is_none());
        Ok(())
    }
}
