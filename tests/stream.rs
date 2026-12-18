use std::time::Duration;

use anthropic_client::{
    Client, Error, Event, Message, MessageAccumulator, MessagesRequest, RetryPolicy, StopReason,
    TimeoutKind, Timeouts,
};
use futures::StreamExt;
use serde_json::{Value, json};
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

fn sse(events: &[Value]) -> String {
    events
        .iter()
        .map(|e| format!("event: {}\ndata: {e}\n\n", e["type"].as_str().unwrap()))
        .collect()
}

fn template(body: String) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_raw(body, "text/event-stream")
}

fn start() -> Value {
    json!({"type": "message_start", "message": {
        "id": "msg_1", "type": "message", "role": "assistant", "model": "m",
        "content": [], "stop_reason": null, "stop_sequence": null,
        "usage": {"input_tokens": 9, "output_tokens": 1, "cache_read_input_tokens": 4}
    }})
}

fn block_start(i: usize, block: Value) -> Value {
    json!({"type": "content_block_start", "index": i, "content_block": block})
}

fn delta(i: usize, d: Value) -> Value {
    json!({"type": "content_block_delta", "index": i, "delta": d})
}

fn stop(i: usize) -> Value {
    json!({"type": "content_block_stop", "index": i})
}

fn msg_delta(reason: &str, output_tokens: u32) -> Value {
    json!({"type": "message_delta",
        "delta": {"stop_reason": reason, "stop_sequence": null},
        "usage": {"output_tokens": output_tokens}})
}

fn full_stream() -> Vec<Value> {
    vec![
        start(),
        json!({"type": "ping"}),
        block_start(0, json!({"type": "thinking", "thinking": ""})),
        delta(0, json!({"type": "thinking_delta", "thinking": "hm"})),
        delta(0, json!({"type": "signature_delta", "signature": "sig=="})),
        stop(0),
        block_start(1, json!({"type": "text", "text": ""})),
        delta(1, json!({"type": "text_delta", "text": "Hel"})),
        delta(1, json!({"type": "text_delta", "text": "lo"})),
        delta(
            1,
            json!({"type": "citations_delta", "citation": {"type": "char_location", "cited_text": "x"}}),
        ),
        stop(1),
        block_start(
            2,
            json!({"type": "tool_use", "id": "t1", "name": "calc", "input": {}}),
        ),
        delta(2, json!({"type": "input_json_delta", "partial_json": ""})),
        delta(
            2,
            json!({"type": "input_json_delta", "partial_json": "{\"a\":"}),
        ),
        delta(
            2,
            json!({"type": "input_json_delta", "partial_json": " 1}"}),
        ),
        stop(2),
        msg_delta("tool_use", 42),
        json!({"type": "message_stop"}),
    ]
}

async fn mount(server: &MockServer, events: &[Value]) {
    Mock::given(method("POST"))
        .respond_with(template(sse(events)))
        .mount(server)
        .await;
}

async fn hits(server: &MockServer) -> usize {
    server.received_requests().await.unwrap().len()
}

#[tokio::test]
async fn stream_response_accumulates_all_block_kinds() {
    let server = MockServer::start().await;
    mount(&server, &full_stream()).await;
    let r = client(&server).stream_response(&request()).await.unwrap();

    assert_eq!(r.stop_reason, Some(StopReason::ToolUse));
    assert_eq!(r.usage.input_tokens, 9);
    assert_eq!(r.usage.output_tokens, 42);
    assert_eq!(r.usage.cache_read_input_tokens, Some(4));
    assert_eq!(
        r.content[0].as_value(),
        &json!({"type": "thinking", "thinking": "hm", "signature": "sig=="})
    );
    assert_eq!(r.content[1].as_text(), Some("Hello"));
    assert_eq!(r.content[1].as_value()["citations"][0]["cited_text"], "x");
    assert_eq!(r.content[2].as_tool_use().unwrap().input, &json!({"a": 1}));
}

#[tokio::test]
async fn accumulated_response_equals_create() {
    let server = MockServer::start().await;
    mount(&server, &full_stream()).await;
    let streamed = client(&server).stream_response(&request()).await.unwrap();

    let non_streaming = json!({
        "id": "msg_1", "type": "message", "role": "assistant", "model": "m",
        "content": [
            {"type": "thinking", "thinking": "hm", "signature": "sig=="},
            {"type": "text", "text": "Hello",
             "citations": [{"type": "char_location", "cited_text": "x"}]},
            {"type": "tool_use", "id": "t1", "name": "calc", "input": {"a": 1}}
        ],
        "stop_reason": "tool_use", "stop_sequence": null,
        "usage": {"input_tokens": 9, "output_tokens": 42, "cache_read_input_tokens": 4}
    });
    let server2 = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(non_streaming))
        .mount(&server2)
        .await;
    let created = client(&server2).create(&request()).await.unwrap();
    assert_eq!(streamed.content, created.content);
    assert_eq!(streamed.stop_reason, created.stop_reason);
    assert_eq!(streamed.usage, created.usage);
}

#[tokio::test]
async fn empty_tool_input_becomes_empty_object() {
    let server = MockServer::start().await;
    mount(
        &server,
        &[
            start(),
            block_start(
                0,
                json!({"type": "tool_use", "id": "t", "name": "n", "input": {}}),
            ),
            stop(0),
            msg_delta("tool_use", 3),
            json!({"type": "message_stop"}),
        ],
    )
    .await;
    let r = client(&server).stream_response(&request()).await.unwrap();
    assert_eq!(r.content[0].as_tool_use().unwrap().input, &json!({}));
}

#[tokio::test]
async fn server_tool_use_and_unknown_blocks_are_kept() {
    let server = MockServer::start().await;
    let unknown = json!({"type": "future_block", "payload": {"z": 1, "a": 2}});
    mount(
        &server,
        &[
            start(),
            block_start(
                0,
                json!({"type": "server_tool_use", "id": "s", "name": "web_search", "input": {}}),
            ),
            delta(
                0,
                json!({"type": "input_json_delta", "partial_json": "{\"q\":\"x\"}"}),
            ),
            stop(0),
            block_start(1, unknown.clone()),
            stop(1),
            msg_delta("end_turn", 3),
            json!({"type": "message_stop"}),
        ],
    )
    .await;
    let r = client(&server).stream_response(&request()).await.unwrap();
    assert_eq!(r.content[0].as_value()["input"], json!({"q": "x"}));
    assert_eq!(r.content[1].as_value(), &unknown);
}

async fn push_all(
    events: &[Value],
) -> Result<anthropic_client::Response, Box<anthropic_client::AccumulatorError>> {
    let server = MockServer::start().await;
    mount(&server, events).await;
    let mut stream = client(&server).stream(&request()).await.unwrap();
    let mut acc = MessageAccumulator::new();
    while let Some(ev) = stream.next().await {
        match ev {
            Ok(ev) => acc.push(&ev)?,
            Err(error) => {
                return Err(Box::new(anthropic_client::AccumulatorError {
                    error,
                    partial: acc.partial().map(Box::new),
                }));
            }
        }
    }
    acc.finish()
}

#[tokio::test]
async fn truncated_tool_json_is_an_error_with_partial() {
    let err = push_all(&[
        start(),
        block_start(0, json!({"type": "text", "text": ""})),
        delta(0, json!({"type": "text_delta", "text": "so far"})),
        stop(0),
        block_start(
            1,
            json!({"type": "tool_use", "id": "t", "name": "n", "input": {}}),
        ),
        delta(
            1,
            json!({"type": "input_json_delta", "partial_json": "{\"a\": [1,"}),
        ),
        stop(1),
    ])
    .await
    .unwrap_err();
    assert!(matches!(err.error, Error::Stream(_)), "{}", err.error);
    assert_eq!(err.partial.unwrap().content[0].as_text(), Some("so far"));
}

#[tokio::test]
async fn unknown_delta_and_bad_indexes_are_errors() {
    let bad_delta = push_all(&[
        start(),
        block_start(0, json!({"type": "text", "text": ""})),
        delta(0, json!({"type": "mystery_delta", "x": 1})),
    ])
    .await;
    assert!(bad_delta.is_err());
    let wrong_kind = push_all(&[
        start(),
        block_start(0, json!({"type": "text", "text": ""})),
        delta(0, json!({"type": "thinking_delta", "thinking": "x"})),
    ])
    .await;
    assert!(wrong_kind.is_err());
    let skipped_index =
        push_all(&[start(), block_start(1, json!({"type": "text", "text": ""}))]).await;
    assert!(skipped_index.is_err());
    let unknown_index = push_all(&[
        start(),
        delta(3, json!({"type": "text_delta", "text": "x"})),
    ])
    .await;
    assert!(unknown_index.is_err());
}

#[tokio::test]
async fn mid_stream_refusal_is_a_valid_end() {
    let server = MockServer::start().await;
    mount(
        &server,
        &[
            start(),
            block_start(0, json!({"type": "text", "text": ""})),
            delta(0, json!({"type": "text_delta", "text": "I can"})),
            json!({"type": "message_delta",
                "delta": {"stop_reason": "refusal", "stop_details": {"category": "cyber"}},
                "usage": {"output_tokens": 5}}),
        ],
    )
    .await;
    let r = client(&server).stream_response(&request()).await.unwrap();
    assert_eq!(r.stop_reason, Some(StopReason::Refusal));
    assert_eq!(r.stop_details, Some(json!({"category": "cyber"})));
    assert_eq!(r.content[0].as_text(), Some("I can"));
}

#[tokio::test]
async fn eof_without_message_stop_is_an_error() {
    let server = MockServer::start().await;
    mount(
        &server,
        &[
            start(),
            block_start(0, json!({"type": "text", "text": ""})),
            delta(0, json!({"type": "text_delta", "text": "cut"})),
        ],
    )
    .await;
    let err = client(&server)
        .stream_response(&request())
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Stream(_)), "{err}");
}

#[tokio::test]
async fn ping_is_surfaced_and_stream_is_fused_after_error() {
    let server = MockServer::start().await;
    let body = format!(
        "{}{}",
        sse(&[json!({"type": "ping"}), start()]),
        "event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"x\"}}\n\nevent: ping\ndata: {\"type\":\"ping\"}\n\n"
    );
    Mock::given(method("POST"))
        .respond_with(template(body))
        .mount(&server)
        .await;
    let mut s = client(&server).stream(&request()).await.unwrap();
    assert!(matches!(s.next().await, Some(Ok(Event::Ping))));
    assert!(matches!(s.next().await, Some(Ok(Event::MessageStart(_)))));
    assert!(matches!(s.next().await, Some(Err(Error::Api { .. }))));
    assert!(s.next().await.is_none());
    assert!(s.next().await.is_none());
}

#[tokio::test]
async fn error_event_as_first_event_is_retried() {
    let server = MockServer::start().await;
    let err_event = "event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"busy\"}}\n\n";
    Mock::given(method("POST"))
        .respond_with(template(err_event.into()))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    mount(&server, &full_stream()).await;
    let r = client(&server).stream_response(&request()).await.unwrap();
    assert_eq!(r.content[1].as_text(), Some("Hello"));
    assert_eq!(hits(&server).await, 2);
}

#[tokio::test]
async fn error_event_after_first_event_is_not_retried() {
    let server = MockServer::start().await;
    let body = format!(
        "{}event: error\ndata: {{\"type\":\"error\",\"error\":{{\"type\":\"overloaded_error\",\"message\":\"busy\"}}}}\n\n",
        sse(&[start()])
    );
    Mock::given(method("POST"))
        .respond_with(template(body))
        .mount(&server)
        .await;
    let err = client(&server)
        .stream_response(&request())
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Api { .. }), "{err}");
    assert_eq!(hits(&server).await, 1);
}

#[tokio::test]
async fn http_status_errors_on_open_are_retried() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(529))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    mount(&server, &full_stream()).await;
    client(&server).stream_response(&request()).await.unwrap();
    assert_eq!(hits(&server).await, 2);
}

#[tokio::test]
async fn request_body_has_stream_true() {
    let server = MockServer::start().await;
    mount(&server, &full_stream()).await;
    client(&server).stream_response(&request()).await.unwrap();
    let body: Value =
        serde_json::from_slice(&server.received_requests().await.unwrap()[0].body).unwrap();
    assert_eq!(body["stream"], true);
}

#[tokio::test]
async fn idle_timeout_surfaces_as_timeout_error() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 4096];
        let _ = sock.read(&mut buf).await;
        let event = format!("event: message_start\ndata: {}\n\n", start());
        let head = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n";
        sock.write_all(head.as_bytes()).await.unwrap();
        let chunk = format!("{:x}\r\n{event}\r\n", event.len());
        sock.write_all(chunk.as_bytes()).await.unwrap();
        tokio::time::sleep(Duration::from_secs(5)).await;
    });
    let c = Client::new("k")
        .with_base_url(format!("http://{addr}"))
        .with_timeouts(Timeouts::default().idle(Some(Duration::from_millis(100))));
    let err = c.stream_response(&request()).await.unwrap_err();
    assert!(matches!(err, Error::Timeout(TimeoutKind::Idle)), "{err}");
}
