use std::time::Duration;

use anthropic_client::{Client, Message, MessagesRequest, RetryPolicy, Tool, ToolDef};
use serde_json::{Value, json};
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn request() -> MessagesRequest {
    MessagesRequest::builder("m", 16)
        .message(Message::user("hi"))
        .system("be brief")
        .tools(vec![ToolDef::Custom(Tool::new(
            "t",
            "d",
            json!({"type": "object"}),
        ))])
        .beta("some-beta")
        .build()
        .unwrap()
}

fn fast() -> RetryPolicy {
    RetryPolicy::default()
        .base(Duration::from_millis(1))
        .cap(Duration::from_millis(20))
        .jitter(false)
}

#[tokio::test]
async fn counts_tokens_without_max_tokens_and_stream() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages/count_tokens"))
        .and(header("x-api-key", "k"))
        .and(header("anthropic-version", "2023-06-01"))
        .and(header("anthropic-beta", "some-beta"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"input_tokens": 123, "future": 1})),
        )
        .mount(&server)
        .await;
    let client = Client::new("k").with_base_url(server.uri());
    let count = client.count_tokens(&request()).await.unwrap();
    assert_eq!(count.input_tokens, 123);
    assert_eq!(count.extra["future"], 1);

    let body: Value =
        serde_json::from_slice(&server.received_requests().await.unwrap()[0].body).unwrap();
    assert!(body.get("max_tokens").is_none());
    assert!(body.get("stream").is_none());
    assert_eq!(body["model"], "m");
    assert_eq!(body["system"], "be brief");
    assert_eq!(body["tools"][0]["name"], "t");
}

#[tokio::test]
async fn count_tokens_is_retried() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(529))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"input_tokens": 7})))
        .mount(&server)
        .await;
    let client = Client::new("k")
        .with_base_url(server.uri())
        .with_retry(fast());
    assert_eq!(
        client.count_tokens(&request()).await.unwrap().input_tokens,
        7
    );
}
