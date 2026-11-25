//! One-time model download from Hugging Face (Supertone/supertonic-3, ~410 MB).

use std::path::{Path, PathBuf};

use futures_util::StreamExt;
use tokio::io::AsyncWriteExt;

pub const REPO: &str = "https://huggingface.co/Supertone/supertonic-3/resolve/main";

pub const VOICES: &[&str] = &["F1", "F2", "F3", "F4", "F5", "M1", "M2", "M3", "M4", "M5"];

/// (relative path, approximate size in bytes)
pub const FILES: &[(&str, u64)] = &[
    ("onnx/tts.json", 8_253),
    ("onnx/unicode_indexer.json", 277_676),
    ("onnx/duration_predictor.onnx", 3_700_147),
    ("onnx/text_encoder.onnx", 36_416_150),
    ("onnx/vocoder.onnx", 101_424_195),
    ("onnx/vector_estimator.onnx", 256_534_781),
    ("voice_styles/F1.json", 292_046),
    ("voice_styles/F2.json", 292_423),
    ("voice_styles/F3.json", 290_794),
    ("voice_styles/F4.json", 291_808),
    ("voice_styles/F5.json", 291_479),
    ("voice_styles/M1.json", 291_748),
    ("voice_styles/M2.json", 292_055),
    ("voice_styles/M3.json", 290_198),
    ("voice_styles/M4.json", 291_522),
    ("voice_styles/M5.json", 291_469),
];

pub fn total_bytes() -> u64 {
    FILES.iter().map(|f| f.1).sum()
}

/// True when every file is present with roughly the expected size.
pub fn is_installed(dir: &Path) -> bool {
    FILES.iter().all(|(p, size)| std::fs::metadata(dir.join(p)).is_ok_and(|m| m.len() + 1024 >= *size * 9 / 10))
}

/// Download missing files into `dir`. `progress(done_bytes, total_bytes)` is called as data arrives.
pub async fn install(dir: PathBuf, mut progress: impl FnMut(u64, u64) + Send) -> anyhow::Result<()> {
    let http = reqwest::Client::builder().user_agent("Kite").build()?;
    let total = total_bytes();
    let mut done = 0u64;
    for (rel, size) in FILES {
        let dest = dir.join(rel);
        if std::fs::metadata(&dest).is_ok_and(|m| m.len() + 1024 >= *size * 9 / 10) {
            done += size;
            progress(done, total);
            continue;
        }
        if let Some(p) = dest.parent() {
            tokio::fs::create_dir_all(p).await?;
        }
        let part = dest.with_extension("part");
        let resp = http.get(format!("{REPO}/{rel}")).send().await?;
        if !resp.status().is_success() {
            anyhow::bail!("download {rel}: HTTP {}", resp.status());
        }
        let mut f = tokio::fs::File::create(&part).await?;
        let mut body = resp.bytes_stream();
        let mut got = 0u64;
        while let Some(chunk) = body.next().await {
            let chunk = chunk?;
            f.write_all(&chunk).await?;
            got += chunk.len() as u64;
            progress(done + got.min(*size), total);
        }
        f.flush().await?;
        drop(f);
        tokio::fs::rename(&part, &dest).await?;
        done += size;
        progress(done, total);
    }
    Ok(())
}
