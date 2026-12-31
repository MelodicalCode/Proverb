//! OpenAI-compatible vision transport. Basalt, custom OpenAI endpoints, and
//! Ollama's `/v1` compatibility API use `image_url` data URLs, not the native
//! Ollama `/api/chat` `images` array. Image bytes are passed through unchanged.

use base64::Engine;
use serde_json::{json, Value};
use std::time::Duration;

pub fn models_url(base_url: &str) -> String {
    let base = base_url.trim().trim_end_matches('/');
    if base.ends_with("/v1") {
        format!("{base}/models")
    } else {
        format!("{base}/v1/models")
    }
}

/// A different listed model must never establish the selected model's support.
pub fn reported_vision(data: &Value, model_id: &str) -> Option<bool> {
    let model = data["data"]
        .as_array()?
        .iter()
        .find(|model| model["id"].as_str() == Some(model_id))?;
    let modalities = model
        .pointer("/architecture/input_modalities")
        .or_else(|| model.pointer("/meta/architecture/input_modalities"))
        .or_else(|| model.get("input_modalities"))?
        .as_array()?;
    Some(modalities.iter().any(|m| m.as_str() == Some("image")))
}

pub async fn capability(base_url: &str, model: &str, api_key: Option<&str>) -> Option<bool> {
    if model.trim().is_empty() {
        return None;
    }
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .ok()?;
    let mut request = client.get(models_url(base_url));
    if let Some(key) = api_key.filter(|key| !key.is_empty()) {
        request = request.bearer_auth(key);
    }
    let response = request.send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    reported_vision(&response.json().await.ok()?, model)
}

pub fn image_request(model: &str, question: &str, bytes: &[u8]) -> Value {
    let data_url = format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    );
    json!({
        "model": model,
        "messages": [{"role": "user", "content": [
            {"type": "text", "text": if question.trim().is_empty() { "Describe the visible desktop and application state." } else { question }},
            {"type": "image_url", "image_url": {"url": data_url}}
        ]}],
        "stream": false
    })
}

pub async fn request_image(
    base_url: &str,
    model: &str,
    api_key: Option<&str>,
    question: &str,
    bytes: &[u8],
) -> Result<String, String> {
    // Do not let an endpoint silently substitute its default model.
    if model.trim().is_empty() {
        return Err("No vision model selected".into());
    }
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(120))
        .build()
        .map_err(|e| e.to_string())?;
    let mut request = client
        .post(crate::server::completions_url(base_url))
        .json(&image_request(model, question, bytes));
    if let Some(key) = api_key.filter(|key| !key.is_empty()) {
        request = request.bearer_auth(key);
    }
    let response = request
        .send()
        .await
        .map_err(|_| "Vision server unavailable".to_string())?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("Vision server rejected image request ({status})"));
    }
    let parsed: Value = response
        .json()
        .await
        .map_err(|_| "Invalid vision response".to_string())?;
    let text = parsed["choices"][0]["message"]["content"]
        .as_str()
        .unwrap_or("")
        .trim();
    if text.is_empty() {
        Err("Empty vision response".into())
    } else {
        Ok(text.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn fixture(response: Value) -> (String, tokio::task::JoinHandle<(String, Value)>) {
        fixture_status(response, "200 OK").await
    }

    async fn fixture_status(
        response: Value,
        status: &'static str,
    ) -> (String, tokio::task::JoinHandle<(String, Value)>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut bytes = Vec::new();
            let header_end = loop {
                let mut buf = [0; 4096];
                let n = socket.read(&mut buf).await.unwrap();
                assert!(n > 0, "request ended before headers");
                bytes.extend_from_slice(&buf[..n]);
                if let Some(pos) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                    break pos + 4;
                }
            };
            let headers = String::from_utf8(bytes[..header_end].to_vec()).unwrap();
            let length = headers
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().unwrap())
                })
                .unwrap_or(0);
            while bytes.len() < header_end + length {
                let mut buf = [0; 4096];
                let n = socket.read(&mut buf).await.unwrap();
                assert!(n > 0, "request body was truncated");
                bytes.extend_from_slice(&buf[..n]);
            }
            let body = if length == 0 {
                Value::Null
            } else {
                serde_json::from_slice(&bytes[header_end..header_end + length]).unwrap()
            };
            let response = response.to_string();
            socket.write_all(format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}", response.len()).as_bytes()).await.unwrap();
            (headers, body)
        });
        (base, task)
    }

    #[tokio::test]
    async fn custom_metadata_uses_single_v1_and_selected_model_with_auth() {
        let (base, captured) = fixture(json!({"data": [
            {"id": "unrelated", "input_modalities": ["text"]},
            {"id": "selected-qwen4", "meta": {"architecture": {"input_modalities": ["text", "image"]}}}
        ]})).await;
        assert_eq!(
            capability(
                &format!("{base}/api/v1/"),
                "selected-qwen4",
                Some("fixture-key")
            )
            .await,
            Some(true)
        );
        let (headers, _) = captured.await.unwrap();
        assert!(headers.starts_with("GET /api/v1/models HTTP/1.1\r\n"));
        assert!(headers
            .to_ascii_lowercase()
            .contains("authorization: bearer fixture-key\r\n"));
    }

    #[tokio::test]
    async fn openai_transport_preserves_png_bytes_model_and_nonstream_schema() {
        // A synthetic PNG, never a desktop capture.
        let png = base64::engine::general_purpose::STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aS9sAAAAASUVORK5CYII=").unwrap();
        let (base, captured) =
            fixture(json!({"choices": [{"message": {"content": " synthetic pixel "}}]})).await;
        assert_eq!(
            request_image(
                &format!("{base}/api/v1/"),
                "explicit-model",
                Some("fixture-key"),
                "What color?",
                &png
            )
            .await
            .unwrap(),
            "synthetic pixel"
        );
        let (headers, body) = captured.await.unwrap();
        assert!(headers.starts_with("POST /api/v1/chat/completions HTTP/1.1\r\n"));
        assert!(headers
            .to_ascii_lowercase()
            .contains("authorization: bearer fixture-key\r\n"));
        assert_eq!(body["model"], "explicit-model");
        assert_eq!(body["stream"], false);
        assert_eq!(body["messages"][0]["content"][0]["text"], "What color?");
        let image = &body["messages"][0]["content"][1];
        assert_eq!(image["type"], "image_url");
        let encoded = image["image_url"]["url"]
            .as_str()
            .unwrap()
            .strip_prefix("data:image/png;base64,")
            .unwrap();
        assert_eq!(
            base64::engine::general_purpose::STANDARD
                .decode(encoded)
                .unwrap(),
            png
        );
        assert!(
            body["messages"][0].get("images").is_none(),
            "native Ollama schema must not leak into OpenAI requests"
        );
    }

    #[tokio::test]
    async fn unsupported_image_and_native_response_are_not_success() {
        let (base, captured) =
            fixture_status(json!({"error": "images unsupported"}), "400 Bad Request").await;
        let error = request_image(&base, "selected", None, "", b"synthetic")
            .await
            .unwrap_err();
        assert!(error.contains("400 Bad Request"));
        let (headers, _) = captured.await.unwrap();
        assert!(headers.starts_with("POST /v1/chat/completions HTTP/1.1\r\n"));
        assert!(!headers.to_ascii_lowercase().contains("authorization:"));
        let (base, captured) =
            fixture(json!({"message": {"content": "native Ollama response"}})).await;
        assert_eq!(
            request_image(&base, "selected", None, "", b"synthetic")
                .await
                .unwrap_err(),
            "Empty vision response"
        );
        captured.await.unwrap();
    }

    #[test]
    fn capability_does_not_fall_back_to_another_models_metadata() {
        let models = json!({"data": [
            {"id": "vision", "architecture": {"input_modalities": ["image"]}},
            {"id": "selected", "input_modalities": ["text"]}
        ]});
        assert_eq!(reported_vision(&models, "selected"), Some(false));
        assert_eq!(reported_vision(&models, "absent"), None);
        assert_eq!(reported_vision(&models, "vision"), Some(true));
        assert_eq!(
            models_url(" http://localhost:8080/ "),
            "http://localhost:8080/v1/models"
        );
    }

    #[tokio::test]
    async fn missing_model_is_rejected_without_network_or_default_substitution() {
        assert_eq!(
            request_image("http://127.0.0.1:1", " ", None, "", b"png")
                .await
                .unwrap_err(),
            "No vision model selected"
        );
        assert_eq!(capability("http://127.0.0.1:1", "", None).await, None);
    }
}
