//! Push-to-talk speech-to-text: hosted Gemini audio transcription with a
//! Windows `System.Speech` dictation fallback.

use std::time::Duration;

use windagent_assistant_api::DEFAULT_ASSISTANT_STT_MODEL;
use windagent_gateway_api::ModelService;
use windagent_text::{clip_chars, decode_base64};
use windagent_types::{ErrorCode, Failure, ProviderId, SafeU64};

const MAX_CLIP_BYTES: usize = 60 * 16_000 * 2;
const SAPI_SCRIPT: &str = r#"Add-Type -AssemblyName System.Speech
$ErrorActionPreference = 'Stop'
$recognizer = New-Object System.Speech.Recognition.SpeechRecognitionEngine
$recognizer.LoadGrammar((New-Object System.Speech.Recognition.DictationGrammar))
$recognizer.SetInputToWaveFile($args[0])
$result = $recognizer.Recognize()
if ($result) {
  [Console]::OutputEncoding = [Text.Encoding]::UTF8
  Write-Output $result.Text
}
$recognizer.Dispose()
"#;

/// Wraps 16 kHz mono signed 16-bit little-endian PCM in a WAV container.
#[must_use]
pub fn pcm16k_to_wav(pcm: &[u8]) -> Vec<u8> {
    let data_len = pcm.len() as u32;
    let mut wav = Vec::with_capacity(44 + pcm.len());
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36u32.saturating_add(data_len)).to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&16_000u32.to_le_bytes());
    wav.extend_from_slice(&(32_000u32).to_le_bytes()); // byte rate
    wav.extend_from_slice(&2u16.to_le_bytes()); // block align
    wav.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    wav.extend_from_slice(pcm);
    wav
}

/// Transcribes a base64 16 kHz PCM clip. Tries hosted Gemini transcription
/// first when a Gemini key is configured, then falls back to Windows
/// `System.Speech` dictation (offline, installed language pack only).
pub async fn transcribe_pcm(
    models: &dyn ModelService,
    model: Option<&str>,
    pcm16k_base64: &str,
) -> Result<String, Failure> {
    let refused = |message: &str| Failure::new(ErrorCode::InvalidParams, message);
    let decoded = decode_base64(pcm16k_base64.trim())
        .map_err(|_| refused("Dữ liệu ghi âm không phải base64 hợp lệ."))?;
    if decoded.is_empty() {
        return Err(refused("Đoạn ghi âm rỗng."));
    }
    if decoded.len() > MAX_CLIP_BYTES {
        return Err(refused("Đoạn ghi âm quá dài (tối đa 60 giây)."));
    }
    let pcm = if decoded.len() % 2 == 0 {
        decoded
    } else {
        decoded[..decoded.len() - 1].to_vec()
    };
    let stt_model = model
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(DEFAULT_ASSISTANT_STT_MODEL);

    let mut errors = Vec::new();
    if models.has_key(&ProviderId::from("gemini")) {
        match models
            .transcribe(stt_model.to_string(), pcm16k_to_wav(&pcm))
            .await
        {
            Ok(text) if !text.is_empty() => return Ok(text),
            Ok(_) => errors.push("Gemini trả về bản chép lời rỗng".to_string()),
            Err(error) => errors.push(format!("Gemini: {error}")),
        }
    } else {
        errors.push("chưa có Gemini API key".to_string());
    }
    match transcribe_windows_sapi(&pcm).await {
        Ok(text) if !text.is_empty() => return Ok(text),
        Ok(_) => errors.push("Windows SAPI không nhận dạng được nội dung".to_string()),
        Err(error) => errors.push(format!("Windows SAPI: {error}")),
    }
    Err(Failure::new(
        ErrorCode::ProviderError {
            status: SafeU64::saturating(0),
        },
        format!("Không nhận dạng được giọng nói ({}).", errors.join("; ")),
    ))
}

#[cfg(windows)]
async fn transcribe_windows_sapi(pcm: &[u8]) -> Result<String, String> {
    let dir =
        tempfile::tempdir().map_err(|error| format!("không tạo được thư mục tạm: {error}"))?;
    let wav_path = dir.path().join("clip.wav");
    let script_path = dir.path().join("recognize.ps1");
    std::fs::write(&wav_path, pcm16k_to_wav(pcm))
        .map_err(|error| format!("không ghi được tệp wav: {error}"))?;
    std::fs::write(&script_path, SAPI_SCRIPT)
        .map_err(|error| format!("không ghi được script nhận dạng: {error}"))?;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut command = tokio::process::Command::new("powershell");
    command
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ])
        .arg(&script_path)
        .arg(&wav_path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .creation_flags(CREATE_NO_WINDOW);
    let child = command
        .spawn()
        .map_err(|error| format!("không chạy được PowerShell: {error}"))?;
    let output = match tokio::time::timeout(Duration::from_secs(25), child.wait_with_output()).await
    {
        Ok(Ok(output)) => output,
        Ok(Err(error)) => return Err(format!("lỗi tiến trình: {error}")),
        Err(_) => return Err("quá thời gian nhận dạng.".to_string()),
    };
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "mã thoát {:?}: {}",
            output.status.code(),
            clip_chars(stderr.trim(), 240)
        ));
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if text.is_empty() {
        return Err("không nhận dạng được nội dung.".to_string());
    }
    Ok(text)
}

#[cfg(not(windows))]
async fn transcribe_windows_sapi(_pcm: &[u8]) -> Result<String, String> {
    Err("Windows Speech chỉ khả dụng trên Windows.".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_header_matches_pcm16_mono_16khz() {
        let pcm = vec![0u8; 320];
        let wav = pcm16k_to_wav(&pcm);
        assert_eq!(wav.len(), 44 + 320);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(wav[4..8].try_into().unwrap()), 36 + 320);
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[12..16], b"fmt ");
        assert_eq!(u16::from_le_bytes(wav[20..22].try_into().unwrap()), 1);
        assert_eq!(u16::from_le_bytes(wav[22..24].try_into().unwrap()), 1);
        assert_eq!(u32::from_le_bytes(wav[24..28].try_into().unwrap()), 16_000);
        assert_eq!(u16::from_le_bytes(wav[34..36].try_into().unwrap()), 16);
        assert_eq!(&wav[36..40], b"data");
        assert_eq!(u32::from_le_bytes(wav[40..44].try_into().unwrap()), 320);
    }
}
