//! MP4 clip finalization and lossless `dhav` -> `mp4` remuxing via `ffmpeg`.

use crate::error::NvrError;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use tokio::io::AsyncReadExt;
use tokio::process::Command;

/// Result of exporting a recorded clip to `.mp4`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ExportResult {
    pub output_path: PathBuf,
    pub bytes_downloaded: u64,
    pub source_format: String,
    pub remuxed: bool,
}

/// Finalize a downloaded NVR clip (`raw_path`) into a playable MP4 file (`mp4_path`).
///
/// If the NVR already served an ISO BMFF MP4 (`ftyp` box at bytes `4..8`), copies/moves it
/// directly without invoking `ffmpeg`. Otherwise uses `ffmpeg` to copy the video stream
/// losslessly (`-c:v copy`) and transcode audio (`-c:a aac`) if present.
pub async fn finalize_mp4(
    raw_path: &Path,
    mp4_path: &Path,
    bytes_downloaded: u64,
) -> Result<ExportResult, NvrError> {
    let mut header = [0u8; 12];
    let mut f = tokio::fs::File::open(raw_path).await?;
    let n = f.read(&mut header).await?;
    drop(f);

    if n >= 8 && &header[4..8] == b"ftyp" {
        if tokio::fs::rename(raw_path, mp4_path).await.is_err() {
            tokio::fs::copy(raw_path, mp4_path).await?;
            let _ = tokio::fs::remove_file(raw_path).await;
        }
        return Ok(ExportResult {
            output_path: mp4_path.to_path_buf(),
            bytes_downloaded,
            source_format: "mp4".into(),
            remuxed: false,
        });
    }

    let raw_str = raw_path
        .to_str()
        .ok_or_else(|| NvrError::InvalidArg("non-UTF-8 raw clip path".into()))?;
    let out_str = mp4_path
        .to_str()
        .ok_or_else(|| NvrError::InvalidArg("non-UTF-8 output mp4 path".into()))?;

    let with_audio = Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-i",
            raw_str,
            "-map",
            "0:v:0",
            "-map",
            "0:a:0?",
            "-c:v",
            "copy",
            "-c:a",
            "aac",
            "-b:a",
            "64k",
            "-movflags",
            "+faststart",
            out_str,
        ])
        .output()
        .await
        .map_err(|e| NvrError::Remux(format!("failed to launch ffmpeg: {e}")))?;

    if with_audio.status.success() {
        return Ok(ExportResult {
            output_path: mp4_path.to_path_buf(),
            bytes_downloaded,
            source_format: "dhav/raw".into(),
            remuxed: true,
        });
    }

    // Retry video-only in case audio stream uses an unsupported/corrupt codec.
    let video_only = Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-i",
            raw_str,
            "-map",
            "0:v:0",
            "-c:v",
            "copy",
            "-an",
            "-movflags",
            "+faststart",
            out_str,
        ])
        .output()
        .await
        .map_err(|e| NvrError::Remux(format!("failed to launch ffmpeg: {e}")))?;

    if video_only.status.success() {
        return Ok(ExportResult {
            output_path: mp4_path.to_path_buf(),
            bytes_downloaded,
            source_format: "dhav/raw".into(),
            remuxed: true,
        });
    }

    let stderr1 = String::from_utf8_lossy(&with_audio.stderr);
    let stderr2 = String::from_utf8_lossy(&video_only.stderr);
    Err(NvrError::Remux(format!(
        "ffmpeg failed (with audio: {}; video-only: {})",
        stderr1.trim(),
        stderr2.trim()
    )))
}
