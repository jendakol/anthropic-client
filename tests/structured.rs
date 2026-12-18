use anthropic_client::{Client, Error, Message, MessagesRequest, RetryPolicy};
use serde::Deserialize;
use serde_json::{Value, json};
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

#[derive(Debug, Deserialize, PartialEq)]
struct Answer {
    a: u32,
    b: String,
}

fn request() -> MessagesRequest {
    MessagesRequest::builder("m", 16)
        .message(Message::user("hi"))
        .build()
        .unwrap()
}

async fn client_returning(
    content: Value,
    stop_reason: &str,
    details: Option<Value>,
) -> (Client, MockServer) {
    let server = MockServer::start().await;
    let mut body = json!({
        "id": "m1", "model": "m", "role": "assistant",
        "content": content, "stop_reason": stop_reason,
        "usage": {"input_tokens": 1, "output_tokens": 1}
    });
    if let Some(d) = details {
        body["stop_details"] = d;
    }
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(&server)
        .await;
    let client = Client::new("k")
        .with_base_url(server.uri())
        .with_retry(RetryPolicy::none());
    (client, server)
}

#[tokio::test]
async fn joins_text_blocks_and_parses() {
    let (c, _s) = client_returning(
        json!([
            {"type": "thinking", "thinking": "", "signature": "s"},
            {"type": "text", "text": "{\"a\": 1,"},
            {"type": "text", "text": " \"b\": \"x\"}"}
        ]),
        "end_turn",
        None,
    )
    .await;
    let (answer, resp): (Answer, _) = c.create_json(&request()).await.unwrap();
    assert_eq!(
        answer,
        Answer {
            a: 1,
            b: "x".into()
        }
    );
    assert_eq!(resp.content.len(), 3);
}

#[tokio::test]
async fn refusal_is_distinct_from_decode_error() {
    let (c, _s) = client_returning(
        json!([{"type": "text", "text": "no"}]),
        "refusal",
        Some(json!({"category": "cyber"})),
    )
    .await;
    match c.create_json::<Answer>(&request()).await {
        Err(Error::Refusal { details, .. }) => {
            assert_eq!(details, Some(json!({"category": "cyber"})))
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn max_tokens_is_truncated_not_decode() {
    let (c, _s) = client_returning(
        json!([{"type": "text", "text": "{\"a\": 1"}]),
        "max_tokens",
        None,
    )
    .await;
    assert!(matches!(
        c.create_json::<Answer>(&request()).await,
        Err(Error::Truncated)
    ));
}

#[tokio::test]
async fn invalid_json_is_decode_error() {
    let (c, _s) = client_returning(
        json!([{"type": "text", "text": "not json"}]),
        "end_turn",
        None,
    )
    .await;
    assert!(matches!(
        c.create_json::<Answer>(&request()).await,
        Err(Error::Decode(_))
    ));
}

#[tokio::test]
async fn response_helpers() {
    let (c, _s) = client_returning(
        json!([
            {"type": "fallback", "model": "other"},
            {"type": "text", "text": "a"},
            {"type": "text", "text": "b"}
        ]),
        "refusal",
        Some(json!({"category": "bio"})),
    )
    .await;
    let r = c.create(&request()).await.unwrap();
    assert!(r.is_refusal());
    assert_eq!(r.refusal(), Some(&json!({"category": "bio"})));
    assert_eq!(r.text(), "ab");
    assert_eq!(r.fallback_blocks().count(), 1);
}
