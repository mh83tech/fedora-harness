use std::collections::BTreeMap;
use std::time::Duration;

use async_trait::async_trait;
use futures_util::StreamExt;
use serde_json::{json, Value};
use tokio::sync::mpsc;

use crate::llm::{LlmError, LlmFunctionCall, LlmProvider, LlmRequest, LlmStreamEvent, LlmToolCall};

pub struct OpenAiCompatProvider {
    client: reqwest::Client,
    base_url: String,
    api_key: Option<String>,
}

impl OpenAiCompatProvider {
    pub fn new(base_url: String, api_key: Option<String>) -> Self {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .build()
            .unwrap_or_default();
        Self {
            client,
            base_url: base_url.trim_end_matches('/').to_string(),
            api_key,
        }
    }

    fn chat_endpoint(&self) -> String {
        if self.base_url.ends_with("/chat/completions") {
            self.base_url.clone()
        } else {
            format!("{}/chat/completions", self.base_url)
        }
    }

    fn models_endpoint(&self) -> String {
        let base = self
            .base_url
            .strip_suffix("/chat/completions")
            .unwrap_or(&self.base_url);
        format!("{base}/models")
    }

    pub async fn list_models(&self) -> Result<Vec<String>, LlmError> {
        let mut req = self.client.get(self.models_endpoint());
        if let Some(key) = self.api_key.as_deref().filter(|k| !k.is_empty()) {
            req = req.bearer_auth(key);
        }
        let resp = req.timeout(Duration::from_secs(15)).send().await?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(LlmError::ApiStatus {
                status: status.as_u16(),
                message: parse_api_error(&text),
            });
        }
        let val: Value = serde_json::from_str(&text)?;
        let ids = val
            .get("data")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|m| m.get("id").and_then(Value::as_str).map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        Ok(ids)
    }
}

#[derive(Default)]
struct PartialToolCall {
    id: String,
    name: String,
    arguments: String,
}

#[async_trait]
impl LlmProvider for OpenAiCompatProvider {
    async fn stream_chat(
        &self,
        request: LlmRequest,
        tx: mpsc::UnboundedSender<LlmStreamEvent>,
    ) -> Result<(), LlmError> {
        let body = json!({
            "model": request.model,
            "messages": request.messages,
            "tools": request.tools,
            "stream": true
        });

        let mut req = self
            .client
            .post(self.chat_endpoint())
            .header("Content-Type", "application/json")
            .json(&body);

        if let Some(key) = self.api_key.as_deref().filter(|k| !k.is_empty()) {
            req = req.bearer_auth(key);
        }

        let resp = req.send().await?;
        let status = resp.status();
        if !status.is_success() {
            let text = resp.text().await.unwrap_or_default();
            return Err(LlmError::ApiStatus {
                status: status.as_u16(),
                message: parse_api_error(&text),
            });
        }

        let mut stream = resp.bytes_stream();
        let mut buffer = String::new();
        let mut pending_calls: BTreeMap<usize, PartialToolCall> = BTreeMap::new();

        while let Some(chunk) = stream.next().await {
            let bytes = chunk?;
            buffer.push_str(&String::from_utf8_lossy(&bytes));

            while let Some(pos) = buffer.find('\n') {
                let line = buffer[..pos].trim().to_string();
                buffer.drain(..=pos);

                if line.is_empty() || line.starts_with(':') {
                    continue;
                }
                let Some(data) = line.strip_prefix("data:").map(str::trim) else {
                    continue;
                };
                if data == "[DONE]" {
                    flush_tool_calls(&mut pending_calls, &tx);
                    let _ = tx.send(LlmStreamEvent::Done);
                    return Ok(());
                }

                let Ok(value) = serde_json::from_str::<Value>(data) else {
                    continue;
                };
                process_sse_chunk(&value, &mut pending_calls, &tx);
            }
        }

        flush_tool_calls(&mut pending_calls, &tx);
        let _ = tx.send(LlmStreamEvent::Done);
        Ok(())
    }
}

pub fn parse_api_error(body: &str) -> String {
    if let Ok(val) = serde_json::from_str::<Value>(body) {
        if let Some(msg) = val
            .get("error")
            .and_then(|e| e.get("message"))
            .and_then(Value::as_str)
        {
            return msg.to_string();
        }
        if let Some(msg) = val.get("message").and_then(Value::as_str) {
            return msg.to_string();
        }
        if let Some(msg) = val.get("error").and_then(Value::as_str) {
            return msg.to_string();
        }
    }
    let trimmed = body.trim();
    if trimmed.is_empty() {
        "empty error response".to_string()
    } else if trimmed.len() > 240 {
        format!("{}…", &trimmed[..240])
    } else {
        trimmed.to_string()
    }
}

fn process_sse_chunk(
    value: &Value,
    pending_calls: &mut BTreeMap<usize, PartialToolCall>,
    tx: &mpsc::UnboundedSender<LlmStreamEvent>,
) {
    if let Some(usage_val) = value.get("usage") {
        let prompt = usage_val
            .get("prompt_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let completion = usage_val
            .get("completion_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let total = usage_val
            .get("total_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(prompt.saturating_add(completion));
        if total > 0 || prompt > 0 || completion > 0 {
            let _ = tx.send(LlmStreamEvent::Usage(crate::events::TokenUsage {
                prompt_tokens: prompt,
                completion_tokens: completion,
                total_tokens: total,
            }));
        }
    }

    let Some(choices) = value.get("choices").and_then(Value::as_array) else {
        return;
    };
    let Some(delta) = choices.first().and_then(|c| c.get("delta")) else {
        return;
    };

    // Emit DeepSeek `reasoning_content` separately so UI displays collapsible Thinking
    // and runtime preserves it across multi-turn tool-call loops.
    if let Some(reasoning) = delta.get("reasoning_content").and_then(Value::as_str) {
        if !reasoning.is_empty() {
            let _ = tx.send(LlmStreamEvent::ReasoningDelta(reasoning.to_string()));
        }
    }

    if let Some(text) = delta.get("content").and_then(Value::as_str) {
        if !text.is_empty() {
            let _ = tx.send(LlmStreamEvent::TextDelta(text.to_string()));
        }
    }

    if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
        for call in calls {
            let idx = call.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
            let entry = pending_calls.entry(idx).or_default();
            if let Some(id) = call.get("id").and_then(Value::as_str) {
                if !id.is_empty() {
                    entry.id = id.to_string();
                }
            }
            if let Some(func) = call.get("function") {
                if let Some(name) = func.get("name").and_then(Value::as_str) {
                    entry.name.push_str(name);
                }
                if let Some(args) = func.get("arguments").and_then(Value::as_str) {
                    entry.arguments.push_str(args);
                }
            }
        }
    }
}

fn flush_tool_calls(
    pending_calls: &mut BTreeMap<usize, PartialToolCall>,
    tx: &mpsc::UnboundedSender<LlmStreamEvent>,
) {
    for (_, partial) in std::mem::take(pending_calls) {
        if partial.name.is_empty() {
            continue;
        }
        let id = if partial.id.is_empty() {
            format!("call_{}", &uuid::Uuid::new_v4().simple().to_string()[..12])
        } else {
            partial.id
        };
        let _ = tx.send(LlmStreamEvent::ToolCall(LlmToolCall {
            id,
            call_type: "function".to_string(),
            function: LlmFunctionCall {
                name: partial.name,
                arguments: if partial.arguments.is_empty() {
                    "{}".to_string()
                } else {
                    partial.arguments
                },
            },
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn parses_deepseek_reasoning_and_streamed_tool_calls() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut pending = BTreeMap::new();

        let chunk1 = json!({
            "choices": [{
                "delta": {
                    "reasoning_content": "Thinking about HARNESS_NOTES.md...",
                    "content": "Checking "
                }
            }]
        });
        let chunk2 = json!({
            "choices": [{
                "delta": {
                    "content": "worktree.",
                    "tool_calls": [{
                        "index": 0,
                        "id": "call_abc",
                        "function": { "name": "apply_", "arguments": "{\"path\":" }
                    }]
                }
            }]
        });
        let chunk3 = json!({
            "choices": [{
                "delta": {
                    "tool_calls": [{
                        "index": 0,
                        "function": { "name": "patch", "arguments": "\"README.md\"}" }
                    }]
                }
            }]
        });

        process_sse_chunk(&chunk1, &mut pending, &tx);
        process_sse_chunk(&chunk2, &mut pending, &tx);
        process_sse_chunk(&chunk3, &mut pending, &tx);
        flush_tool_calls(&mut pending, &tx);

        assert!(
            matches!(rx.try_recv(), Ok(LlmStreamEvent::ReasoningDelta(r)) if r.contains("HARNESS_NOTES"))
        );
        assert!(matches!(rx.try_recv(), Ok(LlmStreamEvent::TextDelta(t)) if t == "Checking "));
        assert!(matches!(rx.try_recv(), Ok(LlmStreamEvent::TextDelta(t)) if t == "worktree."));
        match rx.try_recv() {
            Ok(LlmStreamEvent::ToolCall(tc)) => {
                assert_eq!(tc.id, "call_abc");
                assert_eq!(tc.function.name, "apply_patch");
                assert_eq!(tc.function.arguments, "{\"path\":\"README.md\"}");
            }
            other => panic!("expected tool call, got {other:?}"),
        }
    }

    #[test]
    fn parses_clean_api_errors() {
        assert_eq!(
            parse_api_error(r#"{"error":{"message":"Invalid API key"}}"#),
            "Invalid API key"
        );
        assert_eq!(
            parse_api_error(r#"{"message":"Rate limited"}"#),
            "Rate limited"
        );
        assert_eq!(parse_api_error("plain error"), "plain error");
    }

    #[tokio::test]
    async fn streams_real_http_sse_and_sends_bearer_token() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut req_buf = vec![0u8; 4096];
            let n = sock.read(&mut req_buf).await.unwrap();
            let req_text = String::from_utf8_lossy(&req_buf[..n]).to_string();
            assert!(req_text.contains("POST /v1/chat/completions HTTP/1.1"));
            assert!(req_text
                .to_ascii_lowercase()
                .contains("authorization: bearer fw_test_key"));
            assert!(req_text.contains("deepseek-v4p1-flash-1214-flex"));

            let sse = concat!(
                "HTTP/1.1 200 OK\r\n",
                "Content-Type: text/event-stream\r\n",
                "Connection: close\r\n\r\n",
                "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"Plan step 1.\"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"Hello \"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"Fedora!\"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c1\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"README.md\\\"}\"}}]}}]}\n\n",
                "data: [DONE]\n\n"
            );
            sock.write_all(sse.as_bytes()).await.unwrap();
        });

        let provider = OpenAiCompatProvider::new(
            format!("http://{addr}/v1"),
            Some("fw_test_key".to_string()),
        );
        let (tx, mut rx) = mpsc::unbounded_channel();
        provider
            .stream_chat(
                LlmRequest {
                    model: "accounts/fireworks/routers/deepseek-v4p1-flash-1214-flex".into(),
                    messages: vec![crate::llm::LlmMessage::simple("user", "hi")],
                    tools: json!([]),
                    worktree_path: std::path::PathBuf::from("/tmp"),
                },
                tx,
            )
            .await
            .expect("stream_chat ok");

        server.await.unwrap();

        let mut reasoning = String::new();
        let mut text = String::new();
        let mut tool_calls = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            match ev {
                LlmStreamEvent::ReasoningDelta(r) => reasoning.push_str(&r),
                LlmStreamEvent::TextDelta(t) => text.push_str(&t),
                LlmStreamEvent::ToolCall(tc) => tool_calls.push(tc),
                LlmStreamEvent::Usage(_) | LlmStreamEvent::Done => {}
            }
        }
        assert_eq!(reasoning, "Plan step 1.");
        assert_eq!(text, "Hello Fedora!");
        assert_eq!(tool_calls.len(), 1);
        assert_eq!(tool_calls[0].function.name, "read_file");
    }

    #[test]
    fn parses_sse_token_usage() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut pending = BTreeMap::new();
        let chunk = json!({
            "choices": [],
            "usage": {
                "prompt_tokens": 111,
                "completion_tokens": 22,
                "total_tokens": 133
            }
        });
        process_sse_chunk(&chunk, &mut pending, &tx);
        match rx.try_recv() {
            Ok(LlmStreamEvent::Usage(u)) => {
                assert_eq!(u.prompt_tokens, 111);
                assert_eq!(u.completion_tokens, 22);
                assert_eq!(u.total_tokens, 133);
            }
            other => panic!("expected Usage, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn list_models_and_401_error_parsing() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            // Request 1: 200 OK models
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 2048];
            let _ = sock.read(&mut buf).await.unwrap();
            let body1 = r#"{"data":[{"id":"m1"},{"id":"m2"}]}"#;
            let ok_resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body1}",
                body1.len()
            );
            sock.write_all(ok_resp.as_bytes()).await.unwrap();
            sock.flush().await.unwrap();
            let _ = sock.shutdown().await;
            drop(sock);

            // Request 2: 401 unauthorized JSON error
            let (mut sock, _) = listener.accept().await.unwrap();
            let _ = sock.read(&mut buf).await.unwrap();
            let body2 = r#"{"error":{"message":"Bad bearer token"}}"#;
            let err_resp = format!(
                "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body2}",
                body2.len()
            );
            sock.write_all(err_resp.as_bytes()).await.unwrap();
            sock.flush().await.unwrap();
            let _ = sock.shutdown().await;
        });

        let provider = OpenAiCompatProvider::new(format!("http://{addr}/v1"), Some("k".into()));
        let models = provider.list_models().await.expect("list_models ok");
        assert_eq!(models, vec!["m1", "m2"]);

        let err = provider.list_models().await.unwrap_err();
        assert!(err.to_string().contains("401"));
        assert!(err.to_string().contains("Bad bearer token"));
        server.await.unwrap();
    }
}
