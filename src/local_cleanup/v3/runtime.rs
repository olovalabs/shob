// Adapted from Hex v3.7.0; see LICENSE.hex in src/local_cleanup.
use super::super::bpe::Bpe;
use super::{
    Logits,
    config::{Asr, Config},
};
use std::{path::Path, time::Instant};

pub(in crate::local_cleanup) struct Runtime {
    tokenizer: Bpe,
    pub config: Config,
    model: super::super::onnx::Loaded,
}

impl Runtime {
    pub fn load(folder: &Path) -> Result<Self, String> {
        let read =
            |name: &str| std::fs::read_to_string(folder.join(name)).map_err(|e| e.to_string());
        let config = Config::parse(&read("runtime.json")?)?;
        let tokenizer = Bpe::from_json(&read("tokenizer.json")?)?;
        if config.prefix_tokens {
            for token in [
                "<asr:qwen3>",
                "<asr:parakeet>",
                "<asr:apple>",
                "<style:prose>",
                "<style:casual>",
            ] {
                tokenizer.prefix_id(token)?;
            }
        }
        let model = super::super::onnx::Loaded::with_heads(
            &folder.join("cleanup_tagger_v3.int8.onnx"),
            &super::config::OUTPUTS,
            Some(config.expected_folded_matmuls),
        )?;
        let loaded = Self {
            tokenizer,
            config,
            model,
        };
        let words: Vec<_> = "We can, uh, ship today."
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        loaded.score(&words, Asr::Qwen3, false, None)?;
        Ok(loaded)
    }

    pub fn score(
        &self,
        words: &[String],
        asr: Asr,
        casual: bool,
        deadline: Option<Instant>,
    ) -> Result<Vec<Logits>, String> {
        let prefix = if self.config.prefix_tokens {
            vec![
                self.tokenizer.prefix_id(&format!("<asr:{}>", asr.name()))?,
                self.tokenizer.prefix_id(if casual {
                    "<style:casual>"
                } else {
                    "<style:prose>"
                })?,
            ]
        } else {
            Vec::new()
        };
        let max = self.config.max_seq_len.min(256);
        let mut logits = vec![Logits::default(); words.len()];
        let mut margins = vec![0; words.len()];
        for window in self.tokenizer.overlapping(words, max, &prefix, 16) {
            if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                return Err("cleanup deadline expired".into());
            }
            let heads = super::super::onnx::run_heads(
                &self.model,
                &window.input_ids,
                &super::config::WIDTHS,
            )?;
            if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                return Err("cleanup deadline expired".into());
            }
            let token_logits = Logits::from_heads(&heads, window.input_ids.len())?;
            for (local, &at) in window.first.iter().enumerate() {
                let i = window.words.start + local;
                let margin = local.min(window.first.len() - 1 - local) + 1;
                if margin > margins[i] {
                    logits[i] = token_logits[at].clone();
                    margins[i] = margin;
                }
            }
        }
        if margins.contains(&0) {
            return Err("cleanup v3 missing atom scores".into());
        }
        Ok(logits)
    }
}
