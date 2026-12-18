use anthropic_client::{
    CacheControl, ContentBlock, Display, Effort, Error, Message, MessagesRequest, Response, Role,
    StopReason, Tool, ToolChoice, ToolDef, Ttl,
};
use serde_json::{Value, json};

fn roundtrip_block(raw: &str) {
    let block: ContentBlock = serde_json::from_str(raw).unwrap();
    let out = serde_json::to_string(&block).unwrap();
    let again: ContentBlock = serde_json::from_str(&out).unwrap();
    let original: Value = serde_json::from_str(raw).unwrap();
    assert_eq!(block, again);
    assert_eq!(block.as_value(), &original);
    // Key order is preserved (needs serde_json `preserve_order`).
    let keys = |v: &Value| v.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
    assert_eq!(keys(&again.as_value().clone()), keys(&original));
}

#[test]
fn content_block_corpus_roundtrips() {
    let corpus = [
        r#"{"zeta":1,"type":"mystery_block","alpha":{"b":2,"a":1}}"#,
        r#"{"type":"text","text":"hi","cache_control":{"type":"ephemeral","ttl":"1h"},"citations":[{"type":"char_location","cited_text":"x"}]}"#,
        r#"{"type":"text","text":null}"#,
        r#"{"type":"tool_use","id":"t","name":"n","input":{"big":18446744073709551615,"f":1.0,"neg":-1}}"#,
        r#"{"type":"thinking","thinking":"","signature":"sig=="}"#,
        r#"{"type":"redacted_thinking","data":"opaque"}"#,
        r#"{"type":"tool_result","tool_use_id":"t","content":"plain"}"#,
        r#"{"type":"tool_result","tool_use_id":"t","content":[{"type":"text","text":"a"}],"is_error":true}"#,
        r#"{"type":"text","text":"esc \" \\ \n \u00e9 \ud83d\ude00 </script>"}"#,
    ];
    for raw in corpus {
        roundtrip_block(raw);
    }
}

#[test]
fn empty_thinking_block_is_kept_in_request() {
    let thinking: ContentBlock =
        serde_json::from_str(r#"{"type":"thinking","thinking":"","signature":"s"}"#).unwrap();
    assert_eq!(thinking.kind(), "thinking");
    assert_eq!(thinking.as_thinking(), Some(""));
    let req = MessagesRequest::builder("m", 16)
        .message(Message::user("hi"))
        .message(Message::with_blocks(Role::Assistant, vec![thinking]))
        .build()
        .unwrap();
    let body = req.to_body();
    assert_eq!(body["messages"][1]["content"][0]["thinking"], "");
    assert_eq!(body["messages"][1]["content"][0]["signature"], "s");
}

#[test]
fn accessors_work() {
    let t = ContentBlock::text("hello");
    assert_eq!(t.kind(), "text");
    assert_eq!(t.as_text(), Some("hello"));
    assert!(t.as_tool_use().is_none());

    let u = ContentBlock::tool_use("id1", "calc", json!({"a": 1}));
    let r = u.as_tool_use().unwrap();
    assert_eq!((r.id, r.name), ("id1", "calc"));
    assert_eq!(r.input, &json!({"a": 1}));

    let res = ContentBlock::tool_result("id1", json!("ok"), true);
    assert_eq!(res.as_value()["is_error"], true);
}

#[test]
fn response_roundtrips_with_unknown_fields() {
    let raw = r#"{
        "id":"msg_1","type":"message","role":"assistant","model":"m",
        "content":[
            {"type":"thinking","thinking":"","signature":"s"},
            {"type":"text","text":"hi","future":{"x":1}}
        ],
        "stop_reason":"refusal","stop_sequence":null,
        "stop_details":{"category":"cyber"},
        "usage":{"input_tokens":3,"output_tokens":4,"cache_read_input_tokens":2,"cache_creation_input_tokens":1,"server_tool_use":{"n":1}},
        "container":{"id":"c"}
    }"#;
    let resp: Response = serde_json::from_str(raw).unwrap();
    assert_eq!(resp.stop_reason, Some(StopReason::Refusal));
    assert_eq!(resp.usage.cache_read_input_tokens, Some(2));
    assert!(resp.extra.contains_key("container"));
    assert!(resp.usage.extra.contains_key("server_tool_use"));
    let again: Response = serde_json::from_str(&serde_json::to_string(&resp).unwrap()).unwrap();
    assert_eq!(resp, again);
}

#[test]
fn open_enums_keep_unknown_values() {
    let sr: StopReason = serde_json::from_str(r#""brand_new""#).unwrap();
    assert_eq!(sr, StopReason::Other("brand_new".into()));
    assert_eq!(serde_json::to_string(&sr).unwrap(), r#""brand_new""#);

    let d: Display = serde_json::from_str(r#""future""#).unwrap();
    assert_eq!(serde_json::to_value(&d).unwrap(), json!("future"));

    let e: Effort = serde_json::from_str(r#""xhigh""#).unwrap();
    assert_eq!(e, Effort::Xhigh);
    let e: Effort = serde_json::from_str(r#""ultra""#).unwrap();
    assert_eq!(serde_json::to_value(&e).unwrap(), json!("ultra"));

    let tc: ToolChoice = serde_json::from_value(json!({"type":"future","x":1})).unwrap();
    assert_eq!(
        serde_json::to_value(&tc).unwrap(),
        json!({"type":"future","x":1})
    );
    // Known type with unknown extra keys must not lose them.
    let tc: ToolChoice =
        serde_json::from_value(json!({"type":"auto","disable_parallel_tool_use":true})).unwrap();
    assert_eq!(
        serde_json::to_value(&tc).unwrap(),
        json!({"type":"auto","disable_parallel_tool_use":true})
    );
    assert_eq!(
        serde_json::to_value(ToolChoice::Tool("calc".into())).unwrap(),
        json!({"type":"tool","name":"calc"})
    );
}

fn base() -> anthropic_client::MessagesRequestBuilder {
    MessagesRequest::builder("m", 16).message(Message::user("hi"))
}

fn cached(text: &str, ttl: Ttl) -> ContentBlock {
    ContentBlock::text(text).with_cache_control(CacheControl::new(ttl))
}

fn invalid(r: Result<MessagesRequest, Error>) -> String {
    match r {
        Err(Error::InvalidRequest(m)) => m,
        other => panic!("expected InvalidRequest, got {other:?}"),
    }
}

#[test]
fn builder_serializes_all_fields() {
    let req = base()
        .system("be brief")
        .tools(vec![
            ToolDef::Custom(Tool::new("calc", "adds", json!({"type":"object"})).strict(true)),
            ToolDef::Raw(json!({"type":"web_search_20260318","name":"web_search"})),
        ])
        .tool_choice(ToolChoice::Auto)
        .effort(Effort::High)
        .output_format(json!({"type":"json_schema","schema":{}}))
        .cache_control(CacheControl::new(Ttl::FiveMinutes))
        .extra("metadata", json!({"user_id":"u"}))
        .build()
        .unwrap();
    let b = req.to_body();
    assert_eq!(b["model"], "m");
    assert_eq!(b["max_tokens"], 16);
    assert_eq!(b["system"], "be brief");
    assert_eq!(b["tools"][0]["strict"], true);
    assert_eq!(b["tools"][1]["name"], "web_search");
    assert_eq!(b["tool_choice"], json!({"type":"auto"}));
    assert_eq!(b["output_config"]["effort"], "high");
    assert_eq!(b["output_config"]["format"]["type"], "json_schema");
    assert_eq!(b["cache_control"], json!({"type":"ephemeral","ttl":"5m"}));
    assert_eq!(b["metadata"]["user_id"], "u");
    assert!(b.get("stream").is_none());
    assert!(b.get("betas").is_none());
}

#[test]
fn rejects_more_than_four_breakpoints() {
    let blocks = (0..5)
        .map(|i| cached(&i.to_string(), Ttl::FiveMinutes))
        .collect();
    let m = invalid(
        base()
            .message(Message::with_blocks(Role::User, blocks))
            .build(),
    );
    assert!(m.contains("cache"), "{m}");
}

#[test]
fn top_level_cache_control_uses_a_slot() {
    let blocks = (0..4)
        .map(|i| cached(&i.to_string(), Ttl::FiveMinutes))
        .collect();
    invalid(
        MessagesRequest::builder("m", 1)
            .message(Message::with_blocks(Role::User, blocks))
            .cache_control(CacheControl::new(Ttl::FiveMinutes))
            .build(),
    );
}

#[test]
fn rejects_longer_ttl_after_shorter() {
    let blocks = vec![cached("a", Ttl::FiveMinutes), cached("b", Ttl::OneHour)];
    let m = invalid(
        base()
            .message(Message::with_blocks(Role::User, blocks))
            .build(),
    );
    assert!(m.contains("ttl"), "{m}");
    // Longer first is fine, including a nested tool_result block.
    let ok = vec![
        cached("a", Ttl::OneHour),
        ContentBlock::tool_result("t", json!([cached("b", Ttl::FiveMinutes)]), false),
    ];
    base()
        .message(Message::with_blocks(Role::User, ok))
        .build()
        .unwrap();
}

#[test]
fn top_level_ttl_cannot_be_longer_than_explicit() {
    let blocks = vec![cached("a", Ttl::FiveMinutes)];
    invalid(
        base()
            .message(Message::with_blocks(Role::User, blocks))
            .cache_control(CacheControl::new(Ttl::OneHour))
            .build(),
    );
}

#[test]
fn schema_property_named_cache_control_is_not_a_breakpoint() {
    let schema = json!({"type":"object","properties":{"cache_control":{"type":"string"}}});
    let tools = (0..5)
        .map(|i| ToolDef::Custom(Tool::new(format!("t{i}"), "d", schema.clone())))
        .collect();
    base().tools(tools).build().unwrap();
}

#[test]
fn mid_conversation_system_rules() {
    let sys = |t: &str| Message::new(Role::System, t.to_string());
    // Allowed after a user message.
    MessagesRequest::builder("m", 1)
        .message(Message::user("a"))
        .message(sys("rule"))
        .build()
        .unwrap();
    // Not as the first message.
    invalid(
        MessagesRequest::builder("m", 1)
            .message(sys("rule"))
            .build(),
    );
    // Not after an assistant text message.
    invalid(
        MessagesRequest::builder("m", 1)
            .message(Message::user("a"))
            .message(Message::assistant("b"))
            .message(sys("rule"))
            .build(),
    );
    // No cache_control on a system message.
    invalid(
        MessagesRequest::builder("m", 1)
            .message(Message::user("a"))
            .message(Message::with_blocks(
                Role::System,
                vec![cached("r", Ttl::FiveMinutes)],
            ))
            .build(),
    );
}

#[test]
fn extra_colliding_with_typed_fields_is_an_error() {
    for key in [
        "model",
        "stream",
        "max_tokens",
        "messages",
        "system",
        "tools",
        "cache_control",
    ] {
        let m = invalid(base().extra(key, json!(1)).build());
        assert!(m.contains(key), "{m}");
    }
}

#[test]
fn betas_are_header_safe() {
    invalid(base().beta("a\nb").build());
    invalid(base().beta("a\rb").build());
    invalid(base().beta("").build());
    assert_eq!(base().build().unwrap().betas_header(), None);
    let req = base().beta("x-1").beta("y-2").build().unwrap();
    assert_eq!(req.betas_header().as_deref(), Some("x-1,y-2"));
}

#[test]
fn non_ascii_beta_is_rejected() {
    invalid(base().beta("b\u{ea}ta").build());
}

#[test]
fn typed_fields_win_over_mutated_extra() {
    let mut req = base().build().unwrap();
    req.extra.insert("stream".into(), json!(true));
    req.extra.insert("model".into(), json!("other"));
    let body = req.to_body();
    assert_ne!(body["model"], json!("other"));
    assert!(body.get("stream").is_none());
}

#[test]
fn message_deserializes() {
    let m: Message =
        serde_json::from_value(json!({"role":"assistant","content":[{"type":"text","text":"x"}]}))
            .unwrap();
    assert_eq!(m.role, Role::Assistant);
    let s: Message = serde_json::from_value(json!({"role":"system","content":"r"})).unwrap();
    assert_eq!(s.role, Role::System);
}

#[test]
fn flatten_extra_keeps_large_numbers_and_order() {
    let raw = r#"{"id":"i","model":"m","role":"assistant","content":[],"z":18446744073709551615,"a":1.5,"m":-7}"#;
    let resp: Response = serde_json::from_str(raw).unwrap();
    let out = serde_json::to_string(&resp).unwrap();
    assert!(out.contains("18446744073709551615"), "{out}");
    let keys: Vec<_> = resp.extra.keys().cloned().collect();
    assert_eq!(keys, ["z", "a", "m"]);
}
