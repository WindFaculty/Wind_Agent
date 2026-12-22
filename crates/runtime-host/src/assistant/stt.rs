//! Push-to-talk speech-to-text: hosted Gemini audio transcription with a
//! Windows `System.Speech` dictation fallback.

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use windagent_gateway::providers::Provider;
use windagent_protocol::v3::guest_runtime::decode_base64;
use windagent_protocol::v3::{AuthKind, DEFAULT_ASSISTANT_STT_MODEL, Protocol, ProviderId};

use crate::state::HostState;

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

fn gemini_provider(state: &HostState) -> Provider {
    state
        .gateway
        .providers()
        .into_iter()
        .find(|provider| provider.id.as_str() == "gemini")
        .or_else(|| {
            Provider::builtins()
                .into_iter()
                .find(|provider| provider.id.as_str() == "gemini")
        })
        .expect("builtin gemini provider must exist")
}

/// Transcribes a base64 16 kHz PCM clip. Tries hosted Gemini transcription
/// first when a Gemini key is configured, then falls back to Windows
/// `System.Speech` dictation (offline, installed language pack only).
pub async fn transcribe_pcm(
    state: &Arc<HostState>,
    model: Option<&str>,
    pcm16k_base64: &str,
) -> Result<String, String> {
    let decoded = decode_base64(pcm16k_base64.trim())
        .map_err(|_| "Dữ liệu ghi âm không phải base64 hợp lệ.".to_string())?;
    if decoded.is_empty() {
        return Err("Đoạn ghi âm rỗng.".to_string());
    }
    if decoded.len() > MAX_CLIP_BYTES {
        return Err("Đoạn ghi âm quá dài (tối đa 60 giây).".to_string());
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
    if state.credentials.exists(&ProviderId::from("gemini")) {
        match transcribe_gemini(state, stt_model, &pcm).await {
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
    Err(format!(
        "Không nhận dạng được giọng nói ({}).",
        errors.join("; ")
    ))
}

async fn transcribe_gemini(
    state: &Arc<HostState>,
    model: &str,
    pcm: &[u8],
) -> Result<String, String> {
    let key = state
        .credentials
        .read(&ProviderId::from("gemini"))
        .map_err(|_| "Không đọc được Gemini API key.".to_string())?
        .ok_or_else(|| "Chưa cấu hình Gemini API key.".to_string())?;
    let provider = gemini_provider(state);
    let (origin, version) = provider.google_genai_root().unwrap_or_else(|| {
        (
            provider.base_url.trim_end_matches('/').to_string(),
            "v1beta",
        )
    });
    let model_path = model.strip_prefix("models/").unwrap_or(model);
    let url = format!("{origin}/{version}/models/{model_path}:generateContent");
    let wav = pcm16k_to_wav(pcm);
    let body = json!({
        "contents": [{
            "role": "user",
            "parts": [
                { "text": "Transcribe the speech in this audio clip verbatim in its original language. Output only the transcript text, without quotes or commentary." },
                { "inline_data": { "mime_type": "audio/wav", "data": super::encode_base64(&wav) } }
            ]
        }],
        "generationConfig": { "temperature": 0 }
    });
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|error| format!("Không tạo được HTTP client: {error}"))?;
    let mut request = client.post(&url).json(&body);
    let key_value = key.as_str();
    match provider.auth_for(Protocol::GeminiGenerateContent) {
        AuthKind::XGoogApiKey => request = request.header("x-goog-api-key", key_value),
        AuthKind::Bearer => {
            request = request.header("authorization", format!("Bearer {key_value}"));
        }
        AuthKind::XApiKey => request = request.header("x-api-key", key_value),
        AuthKind::None => {}
    }
    let response = request
        .send()
        .await
        .map_err(|error| format!("lỗi mạng: {error}"))?;
    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(format!(
            "HTTP {}: {}",
            status.as_u16(),
            super::truncate_for_error(&text)
        ));
    }
    let value: Value = serde_json::from_str(&text)
        .map_err(|error| format!("phản hồi không phải JSON: {error}"))?;
    let transcript = extract_gemini_text(&value);
    let trimmed = transcript.trim().to_string();
    if trimmed.is_empty() {
        return Err("phản hồi không có văn bản.".to_string());
    }
    Ok(trimmed)
}

fn extract_gemini_text(value: &Value) -> String {
    let mut out = String::new();
    if let Some(parts) = value
        .get("candidates")
        .and_then(Value::as_array)
        .and_then(|candidates| candidates.first())
        .and_then(|candidate| candidate.get("content"))
        .and_then(|content| content.get("parts"))
        .and_then(Value::as_array)
    {
        for part in parts {
            if let Some(text) = part.get("text").and_then(Value::as_str) {
                if !out.is_empty() {
                    out.push(' ');
                }
                out.push_str(text);
            }
        }
    }
    out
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
            super::truncate_for_error(&stderr)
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

    #[test]
    fn extracts_text_from_gemini_candidates() {
        let value = json!({
            "candidates": [{ "content": { "parts": [{ "text": "xin chào" }, { "text": "bạn" }] } }]
        });
        assert_eq!(extract_gemini_text(&value), "xin chào bạn");
        assert_eq!(extract_gemini_text(&json!({})), "");
    }
}
