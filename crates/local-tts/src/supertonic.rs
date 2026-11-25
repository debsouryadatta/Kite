//! Supertonic 3 inference (ONNX Runtime). Pipeline per sentence:
//! text → unicode ids → duration predictor → text encoder → N denoising steps of the vector
//! estimator (flow matching from Gaussian noise) → vocoder → mono f32 wave.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{Context, bail};
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;
use ort::value::Tensor;
use serde::Deserialize;

use crate::text;

#[derive(Debug, Clone, Deserialize)]
struct Cfg {
    ae: AeCfg,
    ttl: TtlCfg,
}
#[derive(Debug, Clone, Deserialize)]
struct AeCfg {
    sample_rate: i32,
    base_chunk_size: i32,
}
#[derive(Debug, Clone, Deserialize)]
struct TtlCfg {
    chunk_compress_factor: i32,
    latent_dim: i32,
}

/// A preset voice ("F1"…"M5"): two style embeddings.
#[derive(Clone)]
pub struct Style {
    pub name: String,
    ttl: (Vec<i64>, Vec<f32>),
    dp: (Vec<i64>, Vec<f32>),
}

#[derive(Deserialize)]
struct StyleJson {
    style_ttl: StylePart,
    style_dp: StylePart,
}
#[derive(Deserialize)]
struct StylePart {
    data: Vec<Vec<Vec<f32>>>,
    dims: Vec<i64>,
}

impl Style {
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let raw = std::fs::read(path).with_context(|| format!("voice style {}", path.display()))?;
        let j: StyleJson = serde_json::from_slice(&raw)?;
        let flat = |p: StylePart| (p.dims, p.data.into_iter().flatten().flatten().collect::<Vec<f32>>());
        let name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        Ok(Self { name, ttl: flat(j.style_ttl), dp: flat(j.style_dp) })
    }
}

pub struct Supertonic {
    cfg: Cfg,
    indexer: Vec<i64>,
    sessions: Mutex<Sessions>,
    pub dir: PathBuf,
}

struct Sessions {
    dp: Session,
    enc: Session,
    est: Session,
    voc: Session,
}

/// A small deterministic RNG (xorshift + Box-Muller) so we don't pull in `rand`.
struct Gauss(u64);
impl Gauss {
    fn next_u(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 11) as f64 + 0.5) / (1u64 << 53) as f64
    }
    fn sample(&mut self) -> f32 {
        let (u1, u2) = (self.next_u(), self.next_u());
        ((-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos()) as f32
    }
}

/// ONNX Runtime allows one environment per process.
fn environment() -> anyhow::Result<&'static ort::environment::Environment> {
    static ENV: std::sync::OnceLock<ort::environment::Environment> = std::sync::OnceLock::new();
    if let Some(e) = ENV.get() {
        return Ok(e);
    }
    let env = ort::init().with_name("Kite").build().map_err(|e| anyhow::anyhow!("onnx runtime: {e}"))?;
    Ok(ENV.get_or_init(|| env))
}

fn session(env: &ort::environment::Environment, path: &Path, threads: usize) -> anyhow::Result<Session> {
    let s = Session::builder(env)
        .map_err(|e| anyhow::anyhow!("{e}"))?
        .with_optimization_level(GraphOptimizationLevel::Level3)
        .map_err(|e| anyhow::anyhow!("{e}"))?
        .with_intra_threads(threads)
        .map_err(|e| anyhow::anyhow!("{e}"))?
        .commit_from_file(path)
        .with_context(|| format!("loading {}", path.display()))?;
    Ok(s)
}

impl Supertonic {
    /// Load from a model directory containing `onnx/` (and `voice_styles/`).
    pub fn load(dir: &Path) -> anyhow::Result<Self> {
        let onnx = dir.join("onnx");
        let cfg: Cfg = serde_json::from_slice(&std::fs::read(onnx.join("tts.json")).context("tts.json")?)?;
        let indexer: Vec<i64> = serde_json::from_slice(&std::fs::read(onnx.join("unicode_indexer.json")).context("unicode_indexer.json")?)?;
        let threads = std::thread::available_parallelism().map(|n| n.get().clamp(2, 8)).unwrap_or(4);
        let env = environment()?;
        let sessions = Sessions {
            dp: session(env, &onnx.join("duration_predictor.onnx"), threads)?,
            enc: session(env, &onnx.join("text_encoder.onnx"), threads)?,
            est: session(env, &onnx.join("vector_estimator.onnx"), threads)?,
            voc: session(env, &onnx.join("vocoder.onnx"), threads)?,
        };
        Ok(Self { cfg, indexer, sessions: Mutex::new(sessions), dir: dir.to_path_buf() })
    }

    pub fn sample_rate(&self) -> u32 {
        self.cfg.ae.sample_rate as u32
    }

    pub fn style(&self, name: &str) -> anyhow::Result<Style> {
        Style::load(&self.dir.join("voice_styles").join(format!("{name}.json")))
    }

    /// Synthesize one line. `steps` 4–10 (quality vs speed), `speed` ~1.0–1.3.
    pub fn synth(&self, line: &str, lang: &str, style: &Style, steps: usize, speed: f32) -> anyhow::Result<Vec<f32>> {
        let mut out = Vec::new();
        let max = if matches!(lang, "ko" | "ja") { 120 } else { 300 };
        for (i, chunk) in text::chunks(line, max).iter().enumerate() {
            let prepared = text::prepare(chunk, lang);
            if prepared.is_empty() {
                continue;
            }
            if i > 0 {
                out.extend(std::iter::repeat_n(0.0, (self.cfg.ae.sample_rate as f32 * 0.2) as usize));
            }
            out.extend(self.infer(&prepared, style, steps, speed)?);
        }
        Ok(out)
    }

    fn infer(&self, prepared: &str, style: &Style, steps: usize, speed: f32) -> anyhow::Result<Vec<f32>> {
        let ids: Vec<i64> = prepared
            .chars()
            .map(|c| self.indexer.get(c as usize).copied().unwrap_or(-1))
            .collect();
        let n = ids.len();
        if n == 0 {
            bail!("empty text");
        }
        let e = |e: ort::Error| anyhow::anyhow!("{e}");
        let text_ids = Tensor::from_array((vec![1i64, n as i64], ids)).map_err(e)?;
        let text_mask = Tensor::from_array((vec![1i64, 1, n as i64], vec![1f32; n])).map_err(e)?;
        let style_dp = Tensor::from_array((style.dp.0.clone(), style.dp.1.clone())).map_err(e)?;
        let style_ttl = Tensor::from_array((style.ttl.0.clone(), style.ttl.1.clone())).map_err(e)?;

        let mut s = self.sessions.lock().unwrap();
        let dur = {
            let o = s.dp.run(ort::inputs! {"text_ids" => &text_ids, "style_dp" => &style_dp, "text_mask" => &text_mask}).map_err(e)?;
            let (_, d) = o["duration"].try_extract_tensor::<f32>().map_err(e)?;
            d[0] / speed.max(0.5)
        };
        let (emb_shape, emb) = {
            let o = s.enc.run(ort::inputs! {"text_ids" => &text_ids, "style_ttl" => &style_ttl, "text_mask" => &text_mask}).map_err(e)?;
            let (sh, d) = o["text_emb"].try_extract_tensor::<f32>().map_err(e)?;
            (sh.iter().copied().collect::<Vec<i64>>(), d.to_vec())
        };

        let sr = self.cfg.ae.sample_rate as f32;
        let wav_len = (dur * sr) as usize;
        let chunk = (self.cfg.ae.base_chunk_size * self.cfg.ttl.chunk_compress_factor) as usize;
        let latent_len = wav_len.div_ceil(chunk).max(1);
        let latent_dim = (self.cfg.ttl.latent_dim * self.cfg.ttl.chunk_compress_factor) as usize;
        let mut g = Gauss(0x5EED_1234_ABCD_0001 ^ (n as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let mut xt: Vec<f32> = (0..latent_dim * latent_len).map(|_| g.sample()).collect();
        let lat_shape = vec![1i64, latent_dim as i64, latent_len as i64];
        let latent_mask = Tensor::from_array((vec![1i64, 1, latent_len as i64], vec![1f32; latent_len])).map_err(e)?;
        let text_emb = Tensor::from_array((emb_shape, emb)).map_err(e)?;
        let total = Tensor::from_array((vec![1i64], vec![steps as f32])).map_err(e)?;
        for step in 0..steps {
            let x = Tensor::from_array((lat_shape.clone(), std::mem::take(&mut xt))).map_err(e)?;
            let cur = Tensor::from_array((vec![1i64], vec![step as f32])).map_err(e)?;
            let o = s
                .est
                .run(ort::inputs! {
                    "noisy_latent" => &x, "text_emb" => &text_emb, "style_ttl" => &style_ttl,
                    "latent_mask" => &latent_mask, "text_mask" => &text_mask,
                    "current_step" => &cur, "total_step" => &total
                })
                .map_err(e)?;
            let (_, d) = o["denoised_latent"].try_extract_tensor::<f32>().map_err(e)?;
            xt = d.to_vec();
        }
        let x = Tensor::from_array((lat_shape, xt)).map_err(e)?;
        let o = s.voc.run(ort::inputs! {"latent" => &x}).map_err(e)?;
        let (_, w) = o["wav_tts"].try_extract_tensor::<f32>().map_err(e)?;
        let mut wav = w[..wav_len.min(w.len())].to_vec();
        // Short fades so lines join without clicks.
        let f = (sr * 0.006) as usize;
        let len = wav.len();
        for i in 0..f.min(len / 2) {
            let k = i as f32 / f as f32;
            wav[i] *= k;
            wav[len - 1 - i] *= k;
        }
        Ok(wav)
    }
}
