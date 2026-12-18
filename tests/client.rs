use anthropic_client::{Client, Error, Message, ModelStatus};
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn user(text: &str) -> Vec<Message> {
    vec![Message {
        role: "user".into(),
        content: serde_json::json!(text),
    }]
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
    match err {
        Error::Api { status, body } => {
            assert_eq!(status.as_u16(), 429);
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
        ModelStatus::Unknown(s) if s.as_u16() == 529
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
