use std::time::{Duration, Instant};

use anthropic_client::{
    Client, Error, Message, MessagesRequest, ModelStatus, RetryPolicy, Timeouts,
};
use serde_json::json;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

fn request() -> MessagesRequest {
    MessagesRequest::builder("m", 16)
        .message(Message::user("hi"))
        .build()
        .unwrap()
}

fn ok() -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "id": "m1", "model": "m", "role": "assistant",
        "content": [{"type": "text", "text": "ok"}],
        "stop_reason": "end_turn", "usage": {"input_tokens": 1, "output_tokens": 1}
    }))
}

fn fast() -> RetryPolicy {
    RetryPolicy::default()
        .base(Duration::from_millis(1))
        .cap(Duration::from_millis(20))
        .jitter(false)
}

fn client(server: &MockServer) -> Client {
    Client::new("k")
        .with_base_url(server.uri())
        .with_retry(fast())
}

async fn hits(server: &MockServer) -> usize {
    server.received_requests().await.unwrap().len()
}

async fn fail_then_ok(server: &MockServer, failure: ResponseTemplate) {
    Mock::given(method("POST"))
        .respond_with(failure)
        .up_to_n_times(1)
        .mount(server)
        .await;
    Mock::given(method("POST"))
        .respond_with(ok())
        .mount(server)
        .await;
}

#[tokio::test]
async fn overloaded_then_success() {
    let server = MockServer::start().await;
    fail_then_ok(
        &server,
        ResponseTemplate::new(529).set_body_json(json!({
            "type": "error", "error": {"type": "overloaded_error", "message": "x"}
        })),
    )
    .await;
    let resp = client(&server).create(&request()).await.unwrap();
    assert_eq!(resp.content[0].as_text(), Some("ok"));
    assert_eq!(hits(&server).await, 2);
}

#[tokio::test]
async fn retry_after_seconds_is_honoured_when_within_cap() {
    let server = MockServer::start().await;
    fail_then_ok(
        &server,
        ResponseTemplate::new(429).insert_header("retry-after", "0"),
    )
    .await;
    client(&server).create(&request()).await.unwrap();
    assert_eq!(hits(&server).await, 2);
}

#[tokio::test]
async fn retry_after_http_date_in_the_past_retries_immediately() {
    let server = MockServer::start().await;
    fail_then_ok(
        &server,
        ResponseTemplate::new(503).insert_header("retry-after", "Sun, 06 Nov 1994 08:49:37 GMT"),
    )
    .await;
    client(&server).create(&request()).await.unwrap();
    assert_eq!(hits(&server).await, 2);
}

#[tokio::test]
async fn retry_after_above_cap_gives_up() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(429).insert_header("retry-after", "3600"))
        .mount(&server)
        .await;
    let started = Instant::now();
    let err = client(&server).create(&request()).await.unwrap_err();
    assert!(matches!(err, Error::Api { status: 429, .. }), "{err}");
    assert_eq!(hits(&server).await, 1);
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[tokio::test]
async fn invalid_retry_after_falls_back_to_backoff() {
    let server = MockServer::start().await;
    fail_then_ok(
        &server,
        ResponseTemplate::new(500).insert_header("retry-after", "-3"),
    )
    .await;
    client(&server).create(&request()).await.unwrap();
    assert_eq!(hits(&server).await, 2);
}

#[tokio::test]
async fn client_errors_are_not_retried() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(400))
        .mount(&server)
        .await;
    let err = client(&server).create(&request()).await.unwrap_err();
    assert!(matches!(err, Error::Api { status: 400, .. }));
    assert_eq!(hits(&server).await, 1);
}

#[tokio::test]
async fn read_timeout_is_not_retried() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ok().set_delay(Duration::from_millis(300)))
        .mount(&server)
        .await;
    let c =
        client(&server).with_timeouts(Timeouts::default().total(Some(Duration::from_millis(50))));
    assert!(matches!(c.create(&request()).await, Err(Error::Timeout(_))));
    assert_eq!(hits(&server).await, 1);
}

#[tokio::test]
async fn exhausted_retries_return_the_last_error() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;
    let c = client(&server).with_retry(fast().max_retries(2));
    let err = c.create(&request()).await.unwrap_err();
    assert!(matches!(err, Error::Api { status: 503, .. }));
    assert_eq!(hits(&server).await, 3);
}

#[tokio::test]
async fn none_policy_does_not_retry() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;
    let c = client(&server).with_retry(RetryPolicy::none());
    assert!(c.create(&request()).await.is_err());
    assert_eq!(hits(&server).await, 1);
}

#[tokio::test]
async fn model_status_does_not_retry() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(429))
        .mount(&server)
        .await;
    let status = client(&server).model_status("m").await.unwrap();
    assert!(matches!(status, ModelStatus::Unknown(429)));
    assert_eq!(hits(&server).await, 1);
}

#[tokio::test]
async fn connect_errors_are_retried() {
    // Port 1 is refused or dropped (sandbox); either way a connect failure, 2 retries.
    let policy = RetryPolicy::default()
        .max_retries(2)
        .base(Duration::from_millis(40))
        .cap(Duration::from_millis(40))
        .jitter(false);
    let c = Client::new("k")
        .with_base_url("http://127.0.0.1:1")
        .with_timeouts(Timeouts::default().connect(Duration::from_millis(50)))
        .with_retry(policy);
    let started = Instant::now();
    assert!(c.create(&request()).await.is_err());
    assert!(started.elapsed() >= Duration::from_millis(80));
}
