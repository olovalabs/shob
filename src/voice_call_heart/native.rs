// SPDX-License-Identifier: Apache-2.0
// Rust host for Heart v4, adapted from mesmertech/mesm-tts web/v3.
// Bundled at 40a3b2aa25ac9f1eea64b7ecb1da39891590820e. See LICENSE and NOTICE.
use anyhow::{Context as _, Result, ensure};
use regex::Regex;
use serde::Deserialize;
use std::{collections::HashMap, sync::LazyLock};

#[path = "misaki.rs"]
mod misaki;
#[path = "pdn.rs"]
mod pdn;
#[path = "plx.rs"]
mod plx;

use super::SAMPLE_RATE;

const MAX_PCM_BYTES: usize = 45 * SAMPLE_RATE as usize * size_of::<f32>();
const MAX_PHONEMES: usize = 500;

pub(super) struct Heart {
    pdn: pdn::Pdn,
    lexicon: plx::Lexicon,
    tokenizer: Tokenizer,
    ids: Vec<i32>,
}

impl Heart {
    pub(super) fn new() -> Result<Self> {
        let engine = wasmi::Engine::default();
        let mut heart = Self {
            pdn: pdn::Pdn::new(&engine).context("Loading the Heart v4 decoder")?,
            lexicon: plx::Lexicon::new(&engine).context("Loading the Heart pronunciation model")?,
            tokenizer: Tokenizer::new()?,
            ids: Vec::with_capacity(MAX_PHONEMES + 2),
        };
        ensure!(
            !heart.synthesize("Hello.")?.is_empty(),
            "Heart v4 warmup did not produce audio"
        );
        Ok(heart)
    }

    pub(super) fn synthesize(&mut self, text: &str) -> Result<Vec<u8>> {
        let mut pcm = Vec::new();
        if !text
            .chars()
            .any(|ch| ch.is_alphanumeric() || "%&+@".contains(ch))
        {
            return Ok(pcm);
        }
        for sentence in sentences(text) {
            let phonemes = misaki::phonemize(&mut self.lexicon, sentence);
            for part in phoneme_chunks(&phonemes) {
                self.tokenizer.encode(part, &mut self.ids);
                if self.ids.len() > 2 {
                    self.pdn.synthesize(&self.ids, &mut pcm)?;
                }
            }
        }
        Ok(pcm)
    }
}

struct Tokenizer {
    vocab: HashMap<char, i32>,
    strip: Regex,
}

impl Tokenizer {
    fn new() -> Result<Self> {
        #[derive(Deserialize)]
        struct Spec {
            model: Model,
            normalizer: Normalizer,
        }
        #[derive(Deserialize)]
        struct Model {
            vocab: HashMap<char, i32>,
        }
        #[derive(Deserialize)]
        struct Normalizer {
            pattern: Pattern,
        }
        #[derive(Deserialize)]
        struct Pattern {
            #[serde(rename = "Regex")]
            regex: String,
        }
        let spec: Spec = serde_json::from_str(include_str!("frontend/tokenizer.json"))?;
        Ok(Self {
            vocab: spec.model.vocab,
            strip: Regex::new(&spec.normalizer.pattern.regex)?,
        })
    }

    fn encode(&self, input: &str, ids: &mut Vec<i32>) {
        ids.clear();
        ids.push(0);
        ids.extend(
            self.strip
                .replace_all(input, "")
                .chars()
                .filter_map(|ch| self.vocab.get(&ch).copied()),
        );
        ids.push(0);
    }
}

fn sentences(mut rest: &str) -> impl Iterator<Item = &str> {
    static ABBREV: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r#"(?:^|[\s"“(])(?:Mr|Mrs|Ms|Dr|St|Jr|Sr|Prof|Rev|Gen|Gov|Sen|Rep|Capt|Lt|Col|Sgt|Adm|Mt|Ft|No|Nos|vs|etc|Inc|Ltd|Co|Corp|Bros|Jan|Feb|Mar|Apr|Jun|Jul|Aug|Sep|Sept|Oct|Nov|Dec|[A-Z]|(?:[A-Za-z]\.)+[A-Za-z])\.$"#,
    ).expect("valid Heart abbreviation pattern")
    });

    std::iter::from_fn(move || {
        rest = rest.trim();
        if rest.is_empty() {
            return None;
        }
        let split = rest
            .char_indices()
            .find_map(|(at, ch)| {
                if !ch.is_whitespace() {
                    return None;
                }
                let left = &rest[..at];
                let tail = &rest[at..];
                (left
                    .trim_end_matches(['"', '”', '’', '\'', ')', ']'])
                    .ends_with(['.', '!', '?', '…'])
                    && tail.trim_start().starts_with(|ch: char| {
                        ch.is_ascii_uppercase() || ch.is_ascii_digit() || "\"“(".contains(ch)
                    })
                    && !ABBREV.is_match(left))
                .then_some(at)
            })
            .unwrap_or(rest.len());
        let (sentence, remaining) = rest.split_at(split);
        rest = remaining;
        Some(sentence)
    })
}

fn phoneme_chunks(mut rest: &str) -> impl Iterator<Item = &str> {
    std::iter::from_fn(move || {
        rest = rest.trim();
        if rest.is_empty() {
            return None;
        }
        let end = if let Some((end, _)) = rest.char_indices().nth(MAX_PHONEMES) {
            let head = &rest[..end];
            let punctuation = head
                .match_indices([':', ',', ';', '—', '…'])
                .rev()
                .find_map(|(i, mark)| {
                    let next = i + mark.len();
                    head[next..].starts_with(' ').then_some(next)
                });
            punctuation
                .filter(|&i| head[..i].chars().count() > MAX_PHONEMES / 3)
                .or_else(|| head.rfind(' ').filter(|&i| i > 0))
                .unwrap_or(end)
        } else {
            rest.len()
        };
        let (part, remaining) = rest.split_at(end);
        rest = remaining;
        Some(part.trim_end())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voice_call_native_heart_outputs_audible_finite_pcm_without_a_process() {
        let mut heart = Heart::new().unwrap();
        assert!(heart.synthesize("... ?").unwrap().is_empty());
        for (text, seconds) in [
            ("Hello there.", 0.4..1.8),
            ("I found 42 files for Zorvellan.", 1.0..4.0),
        ] {
            let pcm = heart.synthesize(text).unwrap();
            let samples = pcm.as_chunks::<4>();
            assert!(samples.1.is_empty());
            assert!(
                seconds.contains(&(samples.0.len() as f32 / SAMPLE_RATE as f32)),
                "unexpected length for {text}"
            );
            let mut sum = 0.0;
            for &sample in samples.0 {
                let sample = f32::from_le_bytes(sample);
                assert!(sample.is_finite());
                sum += sample * sample;
            }
            assert!(
                sum / samples.0.len() as f32 > 0.00001,
                "silent speech for {text}"
            );
        }
    }

    #[test]
    fn voice_call_native_boundaries_keep_abbreviations_and_utf8() {
        let input = "  Dr.  Li arrived. \tNext is Q. Public. \n\"Are you ready?\" Yes.  ";
        assert_eq!(
            sentences(input).collect::<Vec<_>>(),
            [
                "Dr.  Li arrived.",
                "Next is Q. Public.",
                "\"Are you ready?\"",
                "Yes."
            ]
        );
        let phonemes = format!("{}, {}", "ə".repeat(380), "ɪ".repeat(400));
        let parts: Vec<_> = phoneme_chunks(&phonemes).collect();
        assert_eq!(
            parts,
            phonemes.split_once(' ').map(|(a, b)| [a, b]).unwrap()
        );
        let word = "ʃ".repeat(1001);
        assert_eq!(
            phoneme_chunks(&word)
                .map(|part| part.chars().count())
                .collect::<Vec<_>>(),
            [500, 500, 1]
        );
    }
}
