use anthropic_client::{Client, Error, Message, ModelStatus, Tool};
use serde_json::json;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn user(text: &str) -> Vec<Message> {
    vec![Message::user(text)]
}

#[tokio::test]
async fn complete_returns_first_text_block() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .and(header("x-api-key", "test-key"))
        .and(header("anthropic-version", "2023-06-01"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "content": [
                {"type": "tool_use", "id": "t1", "name": "x", "input": {}},
                {"type": "text", "text": "hello"}
            ]
        })))
        .mount(&server)
        .await;

    let client = Client::new("test-key").with_base_url(server.uri());
    let out = client.complete("m", "sys", user("hi"), 16).await.unwrap();
    assert_eq!(out, "hello");
}

#[tokio::test]
async fn api_error_keeps_status_and_body() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(429).set_body_string("slow down"))
        .mount(&server)
        .await;

    let client = Client::new("k").with_base_url(server.uri());
    let err = client.complete("m", "s", user("hi"), 16).await.unwrap_err();
    assert_eq!(err.to_string(), "Anthropic API error 429: slow down");
    match err {
        Error::Api { status, body, .. } => {
            assert_eq!(status, 429);
            assert_eq!(body, "slow down");
        }
        other => panic!("unexpected error: {other}"),
    }
}

#[tokio::test]
async fn model_status_maps_404_and_other_statuses() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models/known"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({})))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/models/missing"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/models/flaky"))
        .respond_with(ResponseTemplate::new(529))
        .mount(&server)
        .await;

    let client = Client::new("k").with_base_url(server.uri());
    assert!(matches!(
        client.model_status("known").await.unwrap(),
        ModelStatus::Exists
    ));
    assert!(matches!(
        client.model_status("missing").await.unwrap(),
        ModelStatus::NotFound
    ));
    assert!(matches!(
        client.model_status("flaky").await.unwrap(),
        ModelStatus::Unknown(529)
    ));
}

#[tokio::test]
async fn malformed_success_body_is_decode_error() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_string("not json"))
        .mount(&server)
        .await;

    let client = Client::new("k").with_base_url(server.uri());
    let err = client.complete("m", "s", user("hi"), 16).await.unwrap_err();
    assert!(matches!(err, Error::Decode(_)), "got {err}");
}

#[tokio::test]
async fn stream_raw_passes_bytes_and_sends_stream_flag() {
    use futures::StreamExt;
    use wiremock::matchers::body_partial_json;

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(body_partial_json(
            serde_json::json!({"stream": true, "model": "m"}),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_string("event: ping\n\n"))
        .mount(&server)
        .await;

    let client = Client::new("k").with_base_url(server.uri());
    let mut stream = client
        .stream_raw("m", "s", user("hi"), None, 16)
        .await
        .unwrap();
    let mut all = Vec::new();
    while let Some(chunk) = stream.next().await {
        all.extend_from_slice(&chunk.unwrap());
    }
    assert_eq!(all, b"event: ping\n\n");
}

#[test]
fn debug_redacts_api_key() {
    let dbg = format!("{:?}", Client::new("sk-secret"));
    assert!(!dbg.contains("sk-secret"));
}

#[tokio::test]
async fn role_serializes_lowercase_in_request_body() {
    use wiremock::matchers::body_partial_json;

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(body_partial_json(
            json!({"messages": [{"role": "user", "content": "hi"}]}),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"content": []})))
        .expect(1)
        .mount(&server)
        .await;

    let client = Client::new("k").with_base_url(server.uri());
    client.complete("m", "s", user("hi"), 16).await.unwrap();

    assert_eq!(
        serde_json::to_value(Message::assistant("x")).unwrap(),
        json!({"role": "assistant", "content": "x"})
    );
}

#[test]
fn tool_new_serializes_fields() {
    let v = serde_json::to_value(Tool::new("t", "d", json!({"type": "object"}))).unwrap();
    assert_eq!(
        v,
        json!({"name": "t", "description": "d", "input_schema": {"type": "object"}})
    );
}

#[tokio::test]
async fn injected_client_timeout_surfaces_as_timeout_error() {
    use std::time::Duration;

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"content": []}))
                .set_delay(Duration::from_millis(500)),
        )
        .mount(&server)
        .await;

    let http = reqwest::Client::builder()
        .timeout(Duration::from_millis(50))
        .build()
        .unwrap();
    let client = Client::new("k")
        .with_base_url(server.uri())
        .with_http_client(http);
    let err = client.complete("m", "s", user("hi"), 16).await.unwrap_err();
    assert!(matches!(err, Error::Timeout(_)), "got {err}");
}

#[tokio::test]
async fn changing_only_idle_keeps_injected_clients_total_timeout() {
    use anthropic_client::Timeouts;
    use std::time::Duration;

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"content": []}))
                .set_delay(Duration::from_millis(500)),
        )
        .mount(&server)
        .await;

    let http = reqwest::Client::builder()
        .timeout(Duration::from_millis(50))
        .build()
        .unwrap();
    let client = Client::new("k")
        .with_base_url(server.uri())
        .with_http_client(http)
        .with_timeouts(Timeouts::default().idle(Some(Duration::from_secs(5))));
    let err = client.complete("m", "s", user("hi"), 16).await.unwrap_err();
    assert!(matches!(err, Error::Timeout(_)), "got {err}");
}
