//! The screen the person shares: what to capture, and frames for Gemini and
//! for the preview.

use std::io::Write as _;
use std::sync::Arc;
use std::time::Duration;

use flate2::{Compression, write::ZlibEncoder};
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;
use windagent_assistant_api::{AssistantCaptureMode, AssistantUpdate};
use windagent_platform::screen_capture::{
    RawRgbImage, capture_screen, capture_window, list_screens, list_windows, resize_rgb,
};
use windagent_text::encode_base64;
use windagent_types::SafeU64;

use crate::frames::LiveCommand;
use crate::state::{CaptureConfig, Shared};

const CAPTURE_INTERVAL: Duration = Duration::from_millis(1000);
const HEARTBEAT_EVERY_TICKS: u32 = 5;
const GEMINI_FRAME_MAX_WIDTH: u32 = 1024;
const GEMINI_FRAME_FALLBACK_WIDTH: u32 = 768;
const PREVIEW_FRAME_MAX_WIDTH: u32 = 480;
const MAX_GEMINI_PNG_BYTES: usize = 420 * 1024;
const MAX_PREVIEW_PNG_BYTES: usize = 220 * 1024;

pub(crate) async fn resolve_capture_config(
    mode: AssistantCaptureMode,
    target_id: Option<String>,
) -> CaptureConfig {
    match mode {
        AssistantCaptureMode::Off => CaptureConfig::default(),
        AssistantCaptureMode::Screen => {
            let target = target_id.clone();
            tokio::task::spawn_blocking(move || {
                let screens = list_screens();
                let chosen = target
                    .as_deref()
                    .and_then(|id| screens.iter().find(|s| s.id == id))
                    .or_else(|| screens.iter().find(|s| s.is_primary))
                    .or_else(|| screens.first());
                match chosen {
                    Some(screen) => CaptureConfig {
                        mode: AssistantCaptureMode::Screen,
                        target_id: Some(screen.id.clone()),
                        target_title: Some(screen.title.clone()),
                    },
                    None => CaptureConfig {
                        mode: AssistantCaptureMode::Screen,
                        target_id: target,
                        target_title: Some("Toàn màn hình".to_string()),
                    },
                }
            })
            .await
            .unwrap_or(CaptureConfig {
                mode: AssistantCaptureMode::Screen,
                target_id,
                target_title: Some("Toàn màn hình".to_string()),
            })
        }
        AssistantCaptureMode::Window => {
            let target = target_id.clone();
            tokio::task::spawn_blocking(move || {
                let windows = list_windows();
                let chosen = target
                    .as_deref()
                    .and_then(|id| windows.iter().find(|w| w.id == id))
                    .or_else(|| windows.first());
                match chosen {
                    Some(win) => CaptureConfig {
                        mode: AssistantCaptureMode::Window,
                        target_id: Some(win.id.clone()),
                        target_title: Some(win.title.clone()),
                    },
                    None => CaptureConfig {
                        mode: AssistantCaptureMode::Window,
                        target_id: target,
                        target_title: Some("Cửa sổ Windows".to_string()),
                    },
                }
            })
            .await
            .unwrap_or(CaptureConfig {
                mode: AssistantCaptureMode::Window,
                target_id,
                target_title: Some("Cửa sổ Windows".to_string()),
            })
        }
    }
}

pub(crate) fn capture_raw(config: &CaptureConfig) -> Result<RawRgbImage, String> {
    match config.mode {
        AssistantCaptureMode::Off => Err("Chia sẻ màn hình đang tắt.".to_string()),
        AssistantCaptureMode::Screen => {
            capture_screen(config.target_id.as_deref(), GEMINI_FRAME_MAX_WIDTH)
        }
        AssistantCaptureMode::Window => {
            let target = config
                .target_id
                .as_deref()
                .ok_or_else(|| "Chưa chọn cửa sổ để chia sẻ.".to_string())?;
            capture_window(target, GEMINI_FRAME_MAX_WIDTH)
        }
    }
}

pub(crate) fn encode_gemini_png(img: &RawRgbImage) -> Vec<u8> {
    let png = encode_png_rgb(img.width, img.height, &img.rgb);
    if png.len() <= MAX_GEMINI_PNG_BYTES || img.width <= GEMINI_FRAME_FALLBACK_WIDTH {
        return png;
    }
    let (w, h, smaller) = resize_rgb(img.width, img.height, &img.rgb, GEMINI_FRAME_FALLBACK_WIDTH);
    encode_png_rgb(w, h, &smaller)
}

pub(crate) fn encode_preview_frame(img: &RawRgbImage) -> Option<AssistantUpdate> {
    let (pw, ph, prgb) = resize_rgb(img.width, img.height, &img.rgb, PREVIEW_FRAME_MAX_WIDTH);
    if pw == 0 || ph == 0 {
        return None;
    }
    let png = encode_png_rgb(pw, ph, &prgb);
    if png.len() > MAX_PREVIEW_PNG_BYTES {
        let (pw2, ph2, prgb2) = resize_rgb(img.width, img.height, &img.rgb, 360);
        let png2 = encode_png_rgb(pw2, ph2, &prgb2);
        return Some(AssistantUpdate::ScreenFrame {
            mime_type: "image/png".to_string(),
            data_base64: encode_base64(&png2),
            width: SafeU64::saturating(u64::from(pw2)),
            height: SafeU64::saturating(u64::from(ph2)),
            source_title: img.source_title.clone(),
        });
    }
    Some(AssistantUpdate::ScreenFrame {
        mime_type: "image/png".to_string(),
        data_base64: encode_base64(&png),
        width: SafeU64::saturating(u64::from(pw)),
        height: SafeU64::saturating(u64::from(ph)),
        source_title: img.source_title.clone(),
    })
}

pub(crate) async fn run_capture_loop(
    shared: Arc<Shared>,
    cmd_tx: mpsc::Sender<LiveCommand>,
    mut capture_rx: watch::Receiver<CaptureConfig>,
    cancel: CancellationToken,
) {
    let mut interval = tokio::time::interval(CAPTURE_INTERVAL);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut last_hash: Option<u64> = None;
    let mut unchanged_ticks: u32 = 0;

    loop {
        tokio::select! {
            biased;
            () = cancel.cancelled() => break,
            changed = capture_rx.changed() => {
                if changed.is_err() {
                    break;
                }
                last_hash = None;
                unchanged_ticks = HEARTBEAT_EVERY_TICKS;
            }
            _ = interval.tick() => {}
        }

        let config = capture_rx.borrow().clone();
        if config.mode == AssistantCaptureMode::Off {
            last_hash = None;
            continue;
        }

        let captured = tokio::task::spawn_blocking(move || capture_raw(&config)).await;
        let Ok(Ok(img)) = captured else {
            continue;
        };

        let frame_hash = hash_rgb_sample(&img.rgb);
        let changed = last_hash != Some(frame_hash);
        if !changed {
            unchanged_ticks = unchanged_ticks.saturating_add(1);
            if unchanged_ticks < HEARTBEAT_EVERY_TICKS {
                continue;
            }
        }
        last_hash = Some(frame_hash);
        unchanged_ticks = 0;

        let encoded = tokio::task::spawn_blocking(move || {
            let gemini_png = encode_gemini_png(&img);
            let gemini_b64 = encode_base64(&gemini_png);
            let preview = encode_preview_frame(&img);
            (gemini_b64, preview)
        })
        .await;

        let Ok((gemini_b64, preview)) = encoded else {
            continue;
        };

        let _ = cmd_tx.try_send(LiveCommand::Video(gemini_b64));

        if changed && let Some(preview_update) = preview {
            shared.emit(preview_update).await;
        }
    }
}

/// Fast FNV-1a sampled hash to detect unchanged desktop frames without reading every pixel.
fn hash_rgb_sample(rgb: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let step = (rgb.len() / 2048).max(1);
    let mut idx = 0;
    while idx < rgb.len() {
        hash ^= u64::from(rgb[idx]);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        idx += step;
    }
    hash ^= rgb.len() as u64;
    hash
}

/// Pure-Rust lossless 24-bit RGB PNG encoder using `flate2` (Sub scanline filter).
pub(crate) fn encode_png_rgb(width: u32, height: u32, rgb: &[u8]) -> Vec<u8> {
    let row_bytes = (width as usize) * 3;
    let mut raw = Vec::with_capacity((row_bytes + 1) * (height as usize));
    for y in 0..(height as usize) {
        let start = y * row_bytes;
        let row = &rgb[start..start + row_bytes];
        raw.push(1); // Filter type 1 = Sub (fast & compresses desktop UI gradients/flat regions well)
        for (i, &byte) in row.iter().enumerate() {
            let left = if i >= 3 { row[i - 3] } else { 0 };
            raw.push(byte.wrapping_sub(left));
        }
    }

    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
    let _ = encoder.write_all(&raw);
    let compressed = encoder.finish().unwrap_or_default();

    let mut png = Vec::with_capacity(64 + compressed.len());
    png.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);

    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8; // bit depth
    ihdr[9] = 2; // truecolor RGB
    ihdr[10] = 0;
    ihdr[11] = 0;
    ihdr[12] = 0;
    write_png_chunk(&mut png, b"IHDR", &ihdr);
    write_png_chunk(&mut png, b"IDAT", &compressed);
    write_png_chunk(&mut png, b"IEND", &[]);
    png
}

fn write_png_chunk(out: &mut Vec<u8>, chunk_type: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(chunk_type);
    out.extend_from_slice(data);
    let crc = crc32_ieee(chunk_type, data);
    out.extend_from_slice(&crc.to_be_bytes());
}

fn crc32_ieee(chunk_type: &[u8; 4], data: &[u8]) -> u32 {
    let mut crc: u32 = 0xffff_ffff;
    for &byte in chunk_type.iter().chain(data.iter()) {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn png_encoder_writes_valid_signature_and_chunks() {
        let rgb = [255u8, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255];
        let png = encode_png_rgb(2, 2, &rgb);
        assert_eq!(&png[0..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
        assert_eq!(&png[12..16], b"IHDR");
        assert!(png.windows(4).any(|w| w == b"IDAT"));
        assert_eq!(&png[png.len() - 8..png.len() - 4], b"IEND");
    }
}
