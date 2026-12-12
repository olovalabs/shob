// Adapted from Hex v3.7.0; see LICENSE.hex in src/local_cleanup.
//! Schema v3 validation. Every weight is finite, every dimension exact.
use super::super::crf::{ACTION_NAMES, Crf};
use serde::Deserialize;
use std::collections::HashMap;

pub(in crate::local_cleanup) const OUTPUTS: [&str; 5] = [
    "action_logits",
    "left_punct_proj",
    "right_punct_proj",
    "case_logits",
    "span_logits",
];
pub(in crate::local_cleanup) const WIDTHS: [usize; 5] = [15, 64, 64, 4, 11];
pub(in crate::local_cleanup) const PUNCT_NAMES: [&str; 9] = [
    "KEEP_RAW",
    "STRIP_PUNCT",
    "SET_COMMA",
    "SET_PERIOD",
    "SET_QUESTION",
    "SET_EXCLAMATION",
    "SET_COLON",
    "SET_NEWLINE",
    "SET_BULLET",
];
pub(in crate::local_cleanup) const CASE_NAMES: [&str; 4] =
    ["KEEP_RAW", "CAP_FIRST", "LOWER_FIRST", "ALL_CAPS"];

#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Asr {
    #[default]
    Qwen3,
    Parakeet,
    Apple,
}
impl Asr {
    pub fn name(self) -> &'static str {
        match self {
            Self::Qwen3 => "qwen3",
            Self::Parakeet => "parakeet",
            Self::Apple => "apple",
        }
    }
    pub fn punctuated(self) -> bool {
        !matches!(self, Self::Parakeet)
    }
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(default)]
pub(in crate::local_cleanup) struct Decode {
    pub keep_bias: f64,
    pub min_span_prob: f64,
    pub min_punct_edit_prob: f64,
    #[serde(default = "default_min_nonseam_punct_edit_prob")]
    pub min_nonseam_punct_edit_prob: f32,
    pub min_case_edit_prob: f64,
    pub delete_openers: bool,
    pub use_itn: bool,
}
fn default_min_nonseam_punct_edit_prob() -> f32 {
    0.85
}

impl Default for Decode {
    fn default() -> Self {
        Self {
            keep_bias: 0.2,
            min_span_prob: 0.5,
            min_punct_edit_prob: 0.95,
            min_case_edit_prob: 0.95,
            min_nonseam_punct_edit_prob: default_min_nonseam_punct_edit_prob(),
            delete_openers: false,
            use_itn: true,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
pub(in crate::local_cleanup) struct PairReadout {
    /// [9,131]: left[64], right[64], deleted_between, raw_comma_or_dash,
    /// deleted_span_had_terminal. EOS uses an all-zero right projection.
    pub weight: Vec<Vec<f32>>,
    pub bias: Vec<f32>,
}

#[derive(Clone, Debug, Deserialize)]
pub(in crate::local_cleanup) struct Config {
    pub schema_version: u32,
    pub max_seq_len: usize,
    #[cfg_attr(
        all(target_os = "macos", not(test)),
        expect(dead_code, reason = "required bundle metadata used only by ONNX")
    )]
    pub expected_folded_matmuls: usize,
    pub action_crf: Crf<15>,
    pub punct_pair: PairReadout,
    #[serde(default)]
    pub prefix_tokens: bool,
    #[serde(default)]
    pub decode: Decode,
    #[serde(default)]
    pub decode_by_asr: HashMap<String, Decode>,
    pub schema: Schema,
}

#[derive(Clone, Debug, Deserialize)]
pub(in crate::local_cleanup) struct Schema {
    pub heads: HashMap<String, Vec<String>>,
}

impl Config {
    pub fn parse(json: &str) -> Result<Self, String> {
        let config: Self =
            serde_json::from_str(json).map_err(|e| format!("cleanup v3 runtime: {e}"))?;
        if config.schema_version != 3 || !(5..=512).contains(&config.max_seq_len) {
            return Err("cleanup v3 requires schema_version 3 and max_seq_len 5..512".into());
        }
        config.action_crf.validate()?;
        if config.punct_pair.weight.len() != 9
            || config.punct_pair.bias.len() != 9
            || config.punct_pair.weight.iter().any(|r| r.len() != 131)
            || config
                .punct_pair
                .weight
                .iter()
                .flatten()
                .chain(&config.punct_pair.bias)
                .any(|v| !v.is_finite())
        {
            return Err("cleanup v3 punct_pair must have finite weight[9,131] and bias[9]".into());
        }
        for d in std::iter::once(&config.decode).chain(config.decode_by_asr.values()) {
            if !d.keep_bias.is_finite()
                || [
                    d.min_span_prob,
                    d.min_punct_edit_prob,
                    d.min_case_edit_prob,
                    f64::from(d.min_nonseam_punct_edit_prob),
                ]
                .iter()
                .any(|v| !v.is_finite() || !(0.0..=1.0).contains(v))
            {
                return Err("cleanup v3 thresholds must be finite probabilities".into());
            }
        }
        for (name, labels) in [
            ("action", ACTION_NAMES.as_slice()),
            ("punct_edit", PUNCT_NAMES.as_slice()),
            ("case_edit", CASE_NAMES.as_slice()),
            ("span", super::super::decode::SPAN_NAMES),
        ] {
            if !config
                .schema
                .heads
                .get(name)
                .is_some_and(|found| found.iter().map(String::as_str).eq(labels.iter().copied()))
            {
                return Err(format!("cleanup v3 {name} labels do not match decoder"));
            }
        }
        Ok(config)
    }
    pub fn decode(&self, asr: Asr) -> Decode {
        self.decode_by_asr
            .get(asr.name())
            .copied()
            .unwrap_or(self.decode)
    }
}
