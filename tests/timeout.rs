use std::time::Duration;

use anthropic_client::{
    Client, Error, Message, MessagesRequest, RetryPolicy, TimeoutKind, Timeouts,
};
use futures::StreamExt;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

fn request() -> MessagesRequest {
    MessagesRequest::builder("m", 16)
        .message(Message::user("hi"))
        .build()
        .unwrap()
}

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

#[tokio::test]
async fn total_timeout_applies_to_create() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"content": []}))
                .set_delay(ms(500)),
        )
        .mount(&server)
        .await;
    let client = Client::new("k")
        .with_base_url(server.uri())
        .with_timeouts(Timeouts::default().total(Some(ms(50))));
    let err = client.create(&request()).await.unwrap_err();
    assert!(
        matches!(err, Error::Timeout(TimeoutKind::Total)),
        "got {err}"
    );
}

#[tokio::test]
async fn stream_is_not_subject_to_total_timeout() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string("data: x\n\n")
                .set_delay(ms(200)),
        )
        .mount(&server)
        .await;
    let client = Client::new("k")
        .with_base_url(server.uri())
        .with_timeouts(Timeouts::default().total(Some(ms(50))).idle(Some(ms(2000))));
    let mut s = client
        .stream_raw("m", "s", vec![Message::user("hi")], None, 16)
        .await
        .unwrap();
    assert!(s.next().await.unwrap().is_ok());
}

/// Serves an SSE response: headers, one chunk, then silence.
async fn stalling_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 4096];
        let _ = sock.read(&mut buf).await;
        let head = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n";
        sock.write_all(head.as_bytes()).await.unwrap();
        sock.write_all(b"9\r\ndata: one\r\n").await.ok();
        tokio::time::sleep(Duration::from_secs(5)).await;
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn stalled_error_body_hits_idle_timeout() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 4096];
        let _ = sock.read(&mut buf).await;
        let head = "HTTP/1.1 529 Overloaded\r\ncontent-length: 100\r\n\r\n12345678";
        sock.write_all(head.as_bytes()).await.unwrap();
        tokio::time::sleep(Duration::from_secs(5)).await;
    });
    let client = Client::new("k")
        .with_base_url(format!("http://{addr}"))
        .with_retry(anthropic_client::RetryPolicy::none())
        .with_timeouts(Timeouts::default().idle(Some(ms(150))));
    let res = tokio::time::timeout(Duration::from_secs(2), client.stream(&request())).await;
    let err = res.expect("must not hang").err().expect("error");
    assert!(matches!(err, Error::Api { status: 529, .. }), "got {err}");
}

#[tokio::test]
async fn idle_timeout_ends_a_stalled_stream() {
    let base = stalling_server().await;
    let client = Client::new("k")
        .with_base_url(base)
        .with_timeouts(Timeouts::default().idle(Some(ms(100))));
    let mut s = client
        .stream_raw("m", "s", vec![Message::user("hi")], None, 16)
        .await
        .unwrap();
    assert!(s.next().await.unwrap().is_ok());
    let err = s.next().await.unwrap().unwrap_err();
    assert!(
        matches!(err, Error::Timeout(TimeoutKind::Idle)),
        "got {err}"
    );
    assert!(s.next().await.is_none());
}

#[tokio::test]
async fn idle_timeout_works_with_injected_client() {
    let base = stalling_server().await;
    let client = Client::new("k")
        .with_base_url(base)
        .with_http_client(reqwest::Client::new())
        .with_timeouts(Timeouts::default().idle(Some(ms(100))));
    let mut s = client
        .stream_raw("m", "s", vec![Message::user("hi")], None, 16)
        .await
        .unwrap();
    assert!(s.next().await.unwrap().is_ok());
    assert!(matches!(
        s.next().await.unwrap(),
        Err(Error::Timeout(TimeoutKind::Idle))
    ));
}

#[tokio::test]
async fn connect_timeout_is_reported() {
    // Non-routable address; skip when the sandbox rejects it outright.
    let client = Client::new("k")
        .with_base_url("http://10.255.255.1:81")
        .with_retry(RetryPolicy::none())
        .with_timeouts(Timeouts::default().connect(ms(100)));
    match client.create(&request()).await.unwrap_err() {
        Error::Timeout(TimeoutKind::Connect) => {}
        Error::Transport { .. } => eprintln!("network rejected the connect immediately; skipped"),
        other => panic!("got {other}"),
    }
}
