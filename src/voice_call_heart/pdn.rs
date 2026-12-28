// PDN ABI port of mesm-tts engine/pdn.mjs. Copyright 2026 mesmer.tools.
// SPDX-License-Identifier: Apache-2.0

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use wasmi::{Engine, Linker, Memory, Module, Store, TypedFunc};

const WASM: &[u8] = include_bytes!("engine/pdn.wasm");
const MODEL: &[u8] = include_bytes!("models/v4.pdn");
const DESC_BYTES: usize = 64;
const SAMPLE_BYTES: usize = 4;
const INT8_MODE: i32 = 2;
const Q8_ALL_EXT: i32 = 0x7f;

#[derive(Deserialize)]
struct ModelHeader<'a> {
    cfg: ModelConfig,
    #[serde(borrow)]
    tensors: Vec<Tensor<'a>>,
}

#[derive(Deserialize)]
struct ModelConfig {
    text: TextConfig,
    icfg: Vec<i32>,
    fcfg: Vec<f64>,
}

#[derive(Deserialize)]
struct TextConfig {
    max_pos: i32,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Dtype {
    F32 = 0,
    F16 = 1,
    Q8 = 2,
    Q4 = 3,
    I32 = 4,
    Q6 = 5,
}

#[derive(Deserialize)]
struct Tensor<'a> {
    name: &'a str,
    shape: Vec<i32>,
    dtype: Dtype,
    off: i32,
    #[serde(default)]
    rows: i32,
    #[serde(default)]
    cols: i32,
    #[serde(default)]
    bits: i32,
    #[serde(default)]
    group: i32,
    #[serde(default)]
    ngroups: i32,
    #[serde(default)]
    soff: i32,
}

fn write_words(dst: &mut [u8], words: impl IntoIterator<Item = [u8; 4]>) {
    for (dst, word) in dst.chunks_exact_mut(4).zip(words) {
        dst.copy_from_slice(&word);
    }
}

pub(super) struct Pdn {
    store: Store<()>,
    memory: Memory,
    ids_ptr: i32,
    max_ids: i32,
    seed: i32,
    noise_mode: TypedFunc<(i32, i32), ()>,
    text: TypedFunc<(i32, i32, f32), i32>,
    dec_begin: TypedFunc<(), i32>,
    dec_step: TypedFunc<i32, i32>,
    wave: TypedFunc<(), i32>,
}

impl Pdn {
    pub(super) fn new(engine: &Engine) -> Result<Self> {
        let model = MODEL
            .strip_prefix(b"PDN1")
            .context("Invalid PDN model tag")?;
        let (size, model) = model.split_at(4);
        let header_size = u32::from_le_bytes(size.try_into().unwrap()) as usize;
        let (header, blob) = model
            .split_at_checked(header_size)
            .context("Invalid PDN model header size")?;
        let header: ModelHeader<'_> =
            serde_json::from_slice(header).context("Invalid PDN model header")?;

        let module = Module::new(engine, WASM).context("Loading PDN module")?;
        let mut store = Store::new(engine, ());
        let instance = Linker::new(engine).instantiate_and_start(&mut store, &module)?;
        let memory = instance
            .get_memory(&store, "memory")
            .context("Missing PDN memory")?;
        let alloc = instance.get_typed_func::<i32, i32>(&store, "pdn_alloc")?;
        let init = instance
            .get_typed_func::<(i32, i32, i32, i32, i32, i32, i32), i32>(&store, "pdn_init_opt")?;

        let blob_ptr = alloc.call(&mut store, i32::try_from(blob.len())?)?;
        memory.write(&mut store, blob_ptr as usize, blob)?;

        let desc_size = header.tensors.len() * DESC_BYTES;
        let desc_ptr = alloc.call(&mut store, i32::try_from(desc_size)?)?;
        let desc = &mut memory.data_mut(&mut store)[desc_ptr as usize..][..desc_size];
        for (desc, tensor) in desc.chunks_exact_mut(DESC_BYTES).zip(header.tensors) {
            desc.fill(0);
            let name = tensor.name.as_bytes();
            let name = &name[..name.len().min(23)];
            desc[..name.len()].copy_from_slice(name);
            let numel = tensor.shape.iter().product();
            let (rows, cols) = if tensor.rows == 0 {
                (1, numel)
            } else {
                (tensor.rows, tensor.cols)
            };
            let words = [
                tensor.dtype as i32,
                rows,
                cols,
                tensor.off,
                tensor.bits,
                tensor.group,
                tensor.ngroups,
                tensor.soff,
                numel,
            ];
            write_words(&mut desc[24..], words.map(i32::to_le_bytes));
        }

        let icfg_size = (header.cfg.icfg.len() + 8) * 4;
        let icfg_ptr = alloc.call(&mut store, i32::try_from(icfg_size)?)?;
        let icfg = &mut memory.data_mut(&mut store)[icfg_ptr as usize..][..icfg_size];
        write_words(
            icfg,
            header
                .cfg
                .icfg
                .into_iter()
                .chain([0; 8])
                .map(i32::to_le_bytes),
        );
        let fcfg_size = header.cfg.fcfg.len() * 4;
        let fcfg_ptr = alloc.call(&mut store, i32::try_from(fcfg_size)?)?;
        let fcfg = &mut memory.data_mut(&mut store)[fcfg_ptr as usize..][..fcfg_size];
        write_words(
            fcfg,
            header
                .cfg
                .fcfg
                .into_iter()
                .map(|value| (value as f32).to_le_bytes()),
        );

        let max_ids = header.cfg.text.max_pos;
        let ids_ptr = alloc.call(&mut store, max_ids * 4)?;
        let tensor_count = i32::try_from(desc_size / DESC_BYTES)?;
        let missing = init.call(
            &mut store,
            (
                blob_ptr,
                desc_ptr,
                tensor_count,
                icfg_ptr,
                fcfg_ptr,
                INT8_MODE,
                Q8_ALL_EXT,
            ),
        )?;
        if missing != 0 {
            let ptr = instance
                .get_typed_func::<(), i32>(&store, "pdn_missing")?
                .call(&mut store, ())?;
            let message = &memory.data(&store)[ptr as usize..];
            let message = &message[..message.len().min(300)];
            let len = message
                .iter()
                .position(|&byte| byte == 0)
                .unwrap_or(message.len());
            bail!(
                "PDN initialization: {missing} tensors missing: {}",
                String::from_utf8_lossy(&message[..len])
            );
        }

        let mut pdn = Self {
            memory,
            ids_ptr,
            max_ids,
            seed: 1,
            noise_mode: instance.get_typed_func(&store, "pdn_noise_mode")?,
            text: instance.get_typed_func(&store, "pdn_text")?,
            dec_begin: instance.get_typed_func(&store, "pdn_dec_begin")?,
            dec_step: instance.get_typed_func(&store, "pdn_dec_step")?,
            wave: instance.get_typed_func(&store, "pdn_wave")?,
            store,
        };
        // Match the upstream engine warmup (full decode, consuming the first noise seed).
        let decode = instance.get_typed_func::<(), i32>(&pdn.store, "pdn_decode")?;
        pdn.set_text(&[0, 50, 60, 0])?;
        decode.call(&mut pdn.store, ())?;
        Ok(pdn)
    }

    fn set_text(&mut self, ids: &[i32]) -> Result<()> {
        ensure!(
            ids.len() <= self.max_ids as usize,
            "At most {} phonemes per Heart segment",
            self.max_ids
        );
        let memory = self.memory.data_mut(&mut self.store);
        let dst = &mut memory[self.ids_ptr as usize..][..ids.len() * 4];
        write_words(dst, ids.iter().map(|id| id.to_le_bytes()));
        self.noise_mode.call(&mut self.store, (0, self.seed))?;
        self.seed = self.seed.wrapping_add(1);
        self.text
            .call(&mut self.store, (self.ids_ptr, ids.len() as i32, 1.0))?;
        Ok(())
    }

    pub(super) fn synthesize(&mut self, ids: &[i32], pcm: &mut Vec<u8>) -> Result<()> {
        self.set_text(ids)?;
        let samples = self.dec_begin.call(&mut self.store, ())?;
        let count = usize::try_from(samples)?;
        ensure!(
            pcm.len() <= super::MAX_PCM_BYTES
                && count <= (super::MAX_PCM_BYTES - pcm.len()) / SAMPLE_BYTES,
            "Heart audio exceeded the per-request limit."
        );
        if count == 0 {
            return Ok(());
        }

        // Match the old worker's stream chunk sizes. Full decode uses a different schedule
        // and does not produce the same audio. Each step appends to the same Wasm buffer.
        let mut done = 0;
        let mut frames = 16;
        while done < samples {
            let next = self.dec_step.call(&mut self.store, frames)?;
            ensure!(
                next > done && next <= samples,
                "Invalid PDN decoder progress"
            );
            done = next;
            frames = 40;
        }
        let wave = self.wave.call(&mut self.store, ())? as usize;
        let output = self
            .memory
            .data(&self.store)
            .get(wave..)
            .and_then(|tail| tail.get(..count * SAMPLE_BYTES))
            .context("Invalid PDN output buffer")?;
        pcm.extend_from_slice(output);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heart_v4_matches_the_simd128_stream() -> Result<()> {
        let mut pdn = Pdn::new(&Engine::default())?;
        let mut pcm = Vec::new();
        // The old worker warmed both the engine and frontend before the first request.
        pdn.synthesize(&[0, 50, 83, 54, 156, 31, 4, 0], &mut pcm)?;
        let start = pcm.len();
        pdn.synthesize(
            &[0, 50, 83, 54, 156, 31, 16, 81, 156, 86, 123, 4, 0],
            &mut pcm,
        )?;

        // "Hello there." reference: pdn.mjs with int8=2, seed=3, chunks 16 then 40.
        let samples = &pcm[start..];
        assert_eq!(samples.len(), 31_800 * 4);
        for (index, expected) in [
            (7_000, 0.002_578_333),
            (9_400, -0.002_812_43),
            (16_000, 0.130_816_65),
            (22_000, 0.004_313_762_3),
        ] {
            let offset = index * 4;
            let actual = f32::from_le_bytes(samples[offset..offset + 4].try_into()?);
            assert!((actual - expected).abs() < 1e-6, "sample {index}: {actual}");
        }
        Ok(())
    }

    #[test]
    fn heart_v4_limits_total_audio_across_segments() -> Result<()> {
        let mut pdn = Pdn::new(&Engine::default())?;
        let max = super::super::MAX_PCM_BYTES;
        let mut pcm = vec![0; max - 25_200 * 4];
        let hello = [0, 50, 83, 54, 156, 31, 4, 0];
        pdn.synthesize(&hello, &mut pcm)?;
        assert_eq!(pcm.len(), max);
        let error = pdn.synthesize(&hello, &mut pcm).unwrap_err();
        assert_eq!(
            error.to_string(),
            "Heart audio exceeded the per-request limit."
        );
        assert_eq!(pcm.len(), max);
        Ok(())
    }
}
