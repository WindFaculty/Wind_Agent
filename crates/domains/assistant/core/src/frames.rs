//! The JSON messages of Gemini Live: the setup and what the server says.

use serde_json::{Value, json};
use windagent_assistant_api::{AssistantSource, AssistantUpdate};

/// What the app sends into a conversation.
pub(crate) enum LiveCommand {
    /// PCM 16 kHz, base64.
    Audio(String),
    /// A PNG of the shared screen, base64.
    Video(String),
    Text(String),
    ToolResponse {
        call_id: String,
        name: String,
        response: Value,
    },
    Stop,
}

/// Builds the initial `BidiGenerateContentSetup` payload for Gemini 4 Live.
pub(crate) fn build_setup_frame(
    model_id: &str,
    voice_name: &str,
    system_prompt: &str,
    google_search: bool,
) -> Value {
    let trimmed = model_id.trim();
    let model = if trimmed.starts_with("models/") {
        trimmed.to_string()
    } else {
        format!("models/{trimmed}")
    };
    let mut tools = Vec::new();
    let mut prompt = system_prompt.to_string();
    if google_search {
        tools.push(json!({ "googleSearch": {} }));
    } else {
        prompt.push_str(
            "\nLưu ý: Google Search hiện không khả dụng. Nếu cần thông tin trên web, hãy nói rõ bạn không tra cứu được thay vì đoán.",
        );
    }
    tools.push(json!({ "functionDeclarations": assistant_tool_declarations() }));

    json!({
        "setup": {
            "model": model,
            "generationConfig": {
                "responseModalities": ["AUDIO"],
                "speechConfig": {
                    "voiceConfig": {
                        "prebuiltVoiceConfig": {
                            "voiceName": voice_name
                        }
                    }
                }
            },
            "systemInstruction": {
                "parts": [{ "text": prompt }]
            },
            "inputAudioTranscription": {},
            "outputAudioTranscription": {},
            "tools": tools
        }
    })
}

fn assistant_tool_declarations() -> Value {
    json!([
        {
            "name": "workspace_tree",
            "description": "Liệt kê cây thư mục và tệp trong workspace đang mở của WindAgent.",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "path": {
                        "type": "STRING",
                        "description": "Đường dẫn tương đối trong workspace (để trống là thư mục gốc)."
                    },
                    "depth": {
                        "type": "INTEGER",
                        "description": "Độ sâu duyệt thư mục (1 đến 3, mặc định 2)."
                    }
                }
            }
        },
        {
            "name": "workspace_read_file",
            "description": "Đọc nội dung một tệp văn bản/mã nguồn trong workspace đang mở.",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "path": {
                        "type": "STRING",
                        "description": "Đường dẫn tương đối của tệp cần đọc."
                    },
                    "start_line": {
                        "type": "INTEGER",
                        "description": "Dòng bắt đầu (bắt đầu từ 1, mặc định 1)."
                    },
                    "max_lines": {
                        "type": "INTEGER",
                        "description": "Số dòng tối đa cần đọc (mặc định 180, tối đa 400)."
                    }
                },
                "required": ["path"]
            }
        },
        {
            "name": "workspace_search",
            "description": "Tìm kiếm chuỗi hoặc biểu thức chính quy trong mã nguồn workspace đang mở.",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "query": {
                        "type": "STRING",
                        "description": "Từ khóa hoặc mẫu tìm kiếm."
                    },
                    "glob": {
                        "type": "STRING",
                        "description": "Bộ lọc tệp tùy chọn, ví dụ '*.ts' hoặc '*.rs'."
                    }
                },
                "required": ["query"]
            }
        },
        {
            "name": "workspace_recent_changes",
            "description": "Xem danh sách các tập thay đổi (changesets) gần nhất trong workspace hiện tại.",
            "parameters": {
                "type": "OBJECT",
                "properties": {}
            }
        },
        {
            "name": "session_summary",
            "description": "Xem các tin nhắn và trạng thái gần nhất của phiên lập trình WindAgent đang mở.",
            "parameters": {
                "type": "OBJECT",
                "properties": {}
            }
        },
        {
            "name": "delegate_to_agent",
            "description": "Giao một yêu cầu lập trình, sửa mã, chạy kiểm thử hoặc thực hiện tác vụ trực tiếp cho tác tử WindAgent chính trong phiên đang mở.",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "prompt": {
                        "type": "STRING",
                        "description": "Chỉ dẫn rõ ràng, cụ thể để tác tử WindAgent chính thực thi."
                    }
                },
                "required": ["prompt"]
            }
        },
        {
            "name": "capture_screen_now",
            "description": "Chụp ngay một khung hình mới nhất từ màn hình hoặc cửa sổ đang chia sẻ để quan sát rõ hơn.",
            "parameters": {
                "type": "OBJECT",
                "properties": {}
            }
        }
    ])
}

#[derive(Debug, Clone)]
pub(crate) struct IncomingToolCall {
    pub id: String,
    pub name: String,
    pub args: Value,
}

#[derive(Debug, Default)]
pub(crate) struct ParsedServerFrame {
    pub updates: Vec<AssistantUpdate>,
    pub tool_calls: Vec<IncomingToolCall>,
}

pub(crate) fn parse_server_frame(
    value: &Value,
    saw_output_transcription: &mut bool,
) -> ParsedServerFrame {
    let mut out = ParsedServerFrame::default();

    if let Some(tool_call) = value.get("toolCall").and_then(Value::as_object)
        && let Some(calls) = tool_call.get("functionCalls").and_then(Value::as_array)
    {
        for (idx, call) in calls.iter().enumerate() {
            if let Some(map) = call.as_object() {
                let name = map
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let id = map
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("live-call-{idx}"));
                let args = map.get("args").cloned().unwrap_or_else(|| json!({}));
                if !name.is_empty() {
                    out.tool_calls.push(IncomingToolCall { id, name, args });
                }
            }
        }
    }

    if let Some(server) = value.get("serverContent").and_then(Value::as_object) {
        if server.get("interrupted").and_then(Value::as_bool) == Some(true) {
            *saw_output_transcription = false;
            out.updates.push(AssistantUpdate::Interrupted);
        }

        if let Some(input_tr) = server.get("inputTranscription").and_then(Value::as_object) {
            let text = input_tr
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let finished = input_tr
                .get("finished")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if !text.is_empty() || finished {
                out.updates.push(AssistantUpdate::InputTranscript {
                    text: text.to_string(),
                    finished,
                });
            }
        }

        if let Some(output_tr) = server.get("outputTranscription").and_then(Value::as_object) {
            let text = output_tr
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let finished = output_tr
                .get("finished")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if !text.is_empty() || finished {
                *saw_output_transcription = true;
                out.updates.push(AssistantUpdate::OutputTranscript {
                    text: text.to_string(),
                    finished,
                });
            }
        }

        if let Some(parts) = server
            .get("modelTurn")
            .and_then(|turn| turn.get("parts"))
            .and_then(Value::as_array)
        {
            for part in parts {
                if let Some(inline) = part.get("inlineData").and_then(Value::as_object) {
                    let mime = inline
                        .get("mimeType")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    if mime.starts_with("audio/")
                        && let Some(data) = inline.get("data").and_then(Value::as_str)
                        && !data.is_empty()
                    {
                        out.updates.push(AssistantUpdate::AudioChunk {
                            pcm24k_base64: data.to_string(),
                        });
                    }
                }
                let is_thought = part.get("thought").and_then(Value::as_bool) == Some(true);
                if !is_thought
                    && !*saw_output_transcription
                    && let Some(text) = part.get("text").and_then(Value::as_str)
                    && !text.is_empty()
                {
                    out.updates.push(AssistantUpdate::OutputTranscript {
                        text: text.to_string(),
                        finished: false,
                    });
                }
            }
        }

        if let Some(sources) = parse_grounding_sources(server.get("groundingMetadata"))
            && !sources.is_empty()
        {
            out.updates
                .push(AssistantUpdate::GroundingSources { sources });
        }

        if server.get("turnComplete").and_then(Value::as_bool) == Some(true) {
            *saw_output_transcription = false;
            out.updates.push(AssistantUpdate::TurnComplete);
        }
    }

    out
}

fn parse_grounding_sources(meta: Option<&Value>) -> Option<Vec<AssistantSource>> {
    let chunks = meta?.get("groundingChunks")?.as_array()?;
    let mut sources = Vec::new();
    for chunk in chunks {
        let Some(web) = chunk.get("web").and_then(Value::as_object) else {
            continue;
        };
        let Some(url) = web
            .get("uri")
            .and_then(Value::as_str)
            .filter(|u| !u.is_empty())
        else {
            continue;
        };
        let title = web
            .get("title")
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
            .unwrap_or(url);
        sources.push(AssistantSource {
            title: title.to_string(),
            url: url.to_string(),
        });
    }
    Some(sources)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_frame_uses_gemini_4_live_audio_google_search_and_tools() {
        let frame = build_setup_frame("gemini-4-live", "Fola", "Xin chào", true);
        assert_eq!(frame["setup"]["model"], "models/gemini-4-live");
        assert_eq!(
            frame["setup"]["generationConfig"]["responseModalities"][0],
            "AUDIO"
        );
        assert_eq!(
            frame["setup"]["generationConfig"]["speechConfig"]["voiceConfig"]["prebuiltVoiceConfig"]
                ["voiceName"],
            "Fola"
        );
        assert!(frame["setup"]["inputAudioTranscription"].is_object());
        assert!(frame["setup"]["outputAudioTranscription"].is_object());
        let tools = frame["setup"]["tools"].as_array().expect("tools array");
        assert!(tools.iter().any(|t| t.get("googleSearch").is_some()));
        let decls = tools
            .iter()
            .find_map(|t| t.get("functionDeclarations")?.as_array())
            .expect("functionDeclarations");
        assert!(decls.iter().any(|d| d["name"] == "delegate_to_agent"));
        assert!(decls.iter().any(|d| d["name"] == "workspace_read_file"));
    }

    #[test]
    fn setup_frame_without_google_search_keeps_function_tools() {
        let frame = build_setup_frame("gemini-4-live", "Fola", "Xin chào", false);
        let tools = frame["setup"]["tools"].as_array().expect("tools array");
        assert!(tools.iter().all(|t| t.get("googleSearch").is_none()));
        assert!(
            tools
                .iter()
                .any(|t| t.get("functionDeclarations").is_some())
        );
        let prompt = frame["setup"]["systemInstruction"]["parts"][0]["text"]
            .as_str()
            .expect("prompt");
        assert!(prompt.starts_with("Xin chào"));
        assert!(prompt.contains("Google Search hiện không khả dụng"));
    }

    #[test]
    fn parse_server_frame_extracts_audio_transcripts_grounding_and_tool_calls() {
        let mut saw_out = false;
        let frame = json!({
            "serverContent": {
                "inputTranscription": { "text": "Kiểm tra file này giúp tôi", "finished": true },
                "outputTranscription": { "text": "Để tôi xem ngay.", "finished": false },
                "modelTurn": {
                    "parts": [
                        { "inlineData": { "mimeType": "audio/pcm;rate=24000", "data": "AAAA" } },
                        { "text": "duplicate text ignored once outputTranscription seen" }
                    ]
                },
                "groundingMetadata": {
                    "groundingChunks": [
                        { "web": { "title": "Gemini Live API", "uri": "https://ai.google.dev" } }
                    ]
                }
            },
            "toolCall": {
                "functionCalls": [
                    { "id": "c1", "name": "workspace_search", "args": { "query": "InfoPane" } }
                ]
            }
        });
        let parsed = parse_server_frame(&frame, &mut saw_out);
        assert!(saw_out);
        assert_eq!(parsed.tool_calls.len(), 1);
        assert_eq!(parsed.tool_calls[0].id, "c1");
        assert_eq!(parsed.tool_calls[0].name, "workspace_search");
        assert!(parsed.updates.iter().any(|u| matches!(
            u,
            AssistantUpdate::InputTranscript { text, finished: true } if text == "Kiểm tra file này giúp tôi"
        )));
        assert!(parsed.updates.iter().any(|u| matches!(
            u,
            AssistantUpdate::OutputTranscript { text, finished: false } if text == "Để tôi xem ngay."
        )));
        assert!(parsed.updates.iter().any(|u| matches!(
            u,
            AssistantUpdate::AudioChunk { pcm24k_base64 } if pcm24k_base64 == "AAAA"
        )));
        assert!(parsed.updates.iter().any(|u| matches!(
            u,
            AssistantUpdate::GroundingSources { sources } if sources.len() == 1 && sources[0].url == "https://ai.google.dev"
        )));
    }
}
