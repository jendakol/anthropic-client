use anthropic_client::{Client, Error, Message, MessagesRequest, RetryPolicy, StopReason};
use serde_json::json;
use wiremock::matchers::{header, method, path};
use wiremock::{Match, Mock, MockServer, Request, ResponseTemplate};

struct NoHeader(&'static str);

impl Match for NoHeader {
    fn matches(&self, req: &Request) -> bool {
        !req.headers.contains_key(self.0)
    }
}

struct HeaderIs(&'static str, &'static str);

impl Match for HeaderIs {
    fn matches(&self, req: &Request) -> bool {
        req.headers.get(self.0).and_then(|v| v.to_str().ok()) == Some(self.1)
    }
}

fn request() -> MessagesRequest {
    MessagesRequest::builder("m", 16)
        .message(Message::user("hi"))
        .build()
        .unwrap()
}

fn ok_body() -> serde_json::Value {
    json!({
        "id": "msg_1", "type": "message", "role": "assistant", "model": "m",
        "content": [
            {"type": "thinking", "thinking": "", "signature": "sig"},
            {"type": "tool_use", "id": "t1", "name": "calc", "input": {"a": 1}},
            {"type": "text", "text": "done"}
        ],
        "stop_reason": "tool_use",
        "usage": {"input_tokens": 5, "output_tokens": 7}
    })
}

#[tokio::test]
async fn create_parses_thinking_tool_use_and_text() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .and(header("x-api-key", "test-key"))
        .and(header("anthropic-version", "2023-06-01"))
        .and(NoHeader("anthropic-beta"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("request-id", "req_hdr")
                .set_body_json(ok_body()),
        )
        .mount(&server)
        .await;

    let client = Client::new("test-key").with_base_url(server.uri());
    let resp = client.create(&request()).await.unwrap();
    assert_eq!(resp.stop_reason, Some(StopReason::ToolUse));
    assert_eq!(resp.content[0].as_thinking(), Some(""));
    assert_eq!(resp.content[1].as_tool_use().unwrap().name, "calc");
    assert_eq!(resp.content[2].as_text(), Some("done"));
    assert_eq!(resp.usage.output_tokens, 7);
    assert_eq!(resp.request_id(), Some("req_hdr"));
}

#[tokio::test]
async fn create_sends_version_and_betas_headers() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(header("anthropic-version", "2026-10-21"))
        .and(HeaderIs("anthropic-beta", "beta-a,beta-b"))
        .respond_with(ResponseTemplate::new(200).set_body_json(ok_body()))
        .expect(1)
        .mount(&server)
        .await;

    let req = MessagesRequest::builder("m", 16)
        .message(Message::user("hi"))
        .beta("beta-a")
        .beta("beta-b")
        .build()
        .unwrap();
    let client = Client::new("k")
        .with_base_url(server.uri())
        .with_anthropic_version("2026-10-21");
    client.create(&req).await.unwrap();
}

#[tokio::test]
async fn create_body_has_no_betas_field() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(ok_body()))
        .mount(&server)
        .await;
    let req = MessagesRequest::builder("m", 16)
        .message(Message::user("hi"))
        .beta("beta-a")
        .build()
        .unwrap();
    let client = Client::new("k").with_base_url(server.uri());
    client.create(&req).await.unwrap();
    let received = &server.received_requests().await.unwrap()[0];
    let body: serde_json::Value = serde_json::from_slice(&received.body).unwrap();
    assert!(body.get("betas").is_none());
    assert!(body.get("stream").is_none());
}

#[tokio::test]
async fn api_error_json_is_parsed() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(529)
                .insert_header("request-id", "req_h")
                .set_body_json(json!({
                    "type": "error",
                    "error": {"type": "overloaded_error", "message": "Overloaded"},
                    "request_id": "req_b"
                })),
        )
        .mount(&server)
        .await;
    let client = Client::new("k")
        .with_base_url(server.uri())
        .with_retry(RetryPolicy::none());
    let err = client.create(&request()).await.unwrap_err();
    assert_eq!(
        err.to_string(),
        "Anthropic API error 529 (overloaded_error): Overloaded [req_h]"
    );
    match err {
        Error::Api {
            status,
            kind,
            message,
            request_id,
            ..
        } => {
            assert_eq!(status, 529);
            assert_eq!(kind.as_deref(), Some("overloaded_error"));
            assert_eq!(message, "Overloaded");
            assert_eq!(request_id.as_deref(), Some("req_h"));
        }
        other => panic!("unexpected error: {other}"),
    }
}

#[tokio::test]
async fn request_id_falls_back_to_body() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({
            "type": "error",
            "error": {"type": "invalid_request_error", "message": "bad"},
            "request_id": "req_b"
        })))
        .mount(&server)
        .await;
    let client = Client::new("k")
        .with_base_url(server.uri())
        .with_retry(RetryPolicy::none());
    match client.create(&request()).await.unwrap_err() {
        Error::Api { request_id, .. } => assert_eq!(request_id.as_deref(), Some("req_b")),
        other => panic!("unexpected error: {other}"),
    }
}

#[tokio::test]
async fn non_json_error_body_keeps_status_and_body() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(502).set_body_string("<html>bad gateway</html>"))
        .mount(&server)
        .await;
    let client = Client::new("k")
        .with_base_url(server.uri())
        .with_retry(RetryPolicy::none());
    match client.create(&request()).await.unwrap_err() {
        Error::Api {
            status,
            kind,
            body,
            request_id,
            ..
        } => {
            assert_eq!(status, 502);
            assert_eq!(kind, None);
            assert_eq!(request_id, None);
            assert_eq!(body, "<html>bad gateway</html>");
        }
        other => panic!("unexpected error: {other}"),
    }
}

#[tokio::test]
async fn error_body_and_message_are_truncated() {
    let server = MockServer::start().await;
    let long = "x".repeat(5000);
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({
            "type": "error",
            "error": {"type": "invalid_request_error", "message": long},
        })))
        .mount(&server)
        .await;
    let client = Client::new("k").with_base_url(server.uri());
    match client.create(&request()).await.unwrap_err() {
        Error::Api { message, body, .. } => {
            assert_eq!(message.len(), 2048);
            assert!(body.len() <= 2048);
        }
        other => panic!("unexpected error: {other}"),
    }
}

#[tokio::test]
async fn malformed_success_body_is_decode_error() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_string("not json"))
        .mount(&server)
        .await;
    let client = Client::new("k").with_base_url(server.uri());
    assert!(matches!(
        client.create(&request()).await,
        Err(Error::Decode(_))
    ));
}

#[test]
fn debug_still_redacts_the_key() {
    let client = Client::new("sk-placeholder-secret");
    assert!(!format!("{client:?}").contains("placeholder-secret"));
}
