use serde::{Serialize, Serializer};
use serde_json::{Map, Value};

use crate::Error;
use crate::content::{CacheControl, ContentBlock, Ttl};
use crate::types::{Effort, Message, Role, ThinkingConfig, ToolChoice, ToolDef};

const MAX_BREAKPOINTS: usize = 4;
const RESERVED: &[&str] = &[
    "model",
    "max_tokens",
    "system",
    "messages",
    "tools",
    "tool_choice",
    "thinking",
    "cache_control",
    "stream",
];

/// A validated Messages API request; construct with [`MessagesRequest::builder`].
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct MessagesRequest {
    pub model: String,
    pub max_tokens: u32,
    /// A string or an array of text blocks.
    pub system: Option<Value>,
    pub messages: Vec<Message>,
    pub tools: Vec<ToolDef>,
    pub tool_choice: Option<ToolChoice>,
    pub thinking: Option<ThinkingConfig>,
    pub effort: Option<Effort>,
    /// Goes to `output_config.format`.
    pub output_format: Option<Value>,
    /// Top-level (automatic) cache control; uses one breakpoint slot.
    pub cache_control: Option<CacheControl>,
    /// Sent as the `anthropic-beta` header, never in the body.
    pub betas: Vec<String>,
    /// Extra top-level body fields; must not collide with typed fields.
    pub extra: Map<String, Value>,
}

impl MessagesRequest {
    pub fn builder(model: impl Into<String>, max_tokens: u32) -> MessagesRequestBuilder {
        MessagesRequestBuilder(MessagesRequest {
            model: model.into(),
            max_tokens,
            system: None,
            messages: Vec::new(),
            tools: Vec::new(),
            tool_choice: None,
            thinking: None,
            effort: None,
            output_format: None,
            cache_control: None,
            betas: Vec::new(),
            extra: Map::new(),
        })
    }

    /// Value of the `anthropic-beta` header; `None` when there are no betas.
    pub fn betas_header(&self) -> Option<String> {
        (!self.betas.is_empty()).then(|| self.betas.join(","))
    }

    /// The JSON request body (without `stream`; the client adds it).
    pub fn to_body(&self) -> Value {
        let mut m = Map::new();
        m.insert("model".into(), self.model.clone().into());
        m.insert("max_tokens".into(), self.max_tokens.into());
        if let Some(s) = &self.system {
            m.insert("system".into(), s.clone());
        }
        m.insert("messages".into(), to_value(&self.messages));
        if !self.tools.is_empty() {
            m.insert("tools".into(), to_value(&self.tools));
        }
        if let Some(tc) = &self.tool_choice {
            m.insert("tool_choice".into(), to_value(tc));
        }
        if let Some(t) = &self.thinking {
            m.insert("thinking".into(), to_value(t));
        }
        let mut oc = Map::new();
        if let Some(e) = &self.effort {
            oc.insert("effort".into(), to_value(e));
        }
        if let Some(f) = &self.output_format {
            oc.insert("format".into(), f.clone());
        }
        if !oc.is_empty() {
            m.insert("output_config".into(), Value::Object(oc));
        }
        if let Some(cc) = self.cache_control {
            m.insert("cache_control".into(), cc.to_value());
        }
        // Typed fields win, even if `extra` was mutated after `build()`.
        for (k, v) in &self.extra {
            if k != "stream" {
                m.entry(k.clone()).or_insert_with(|| v.clone());
            }
        }
        Value::Object(m)
    }
}

impl Serialize for MessagesRequest {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.to_body().serialize(s)
    }
}

fn to_value<T: Serialize>(v: &T) -> Value {
    // All request types serialize infallibly to JSON.
    serde_json::to_value(v).unwrap_or(Value::Null)
}

#[derive(Debug, Clone)]
pub struct MessagesRequestBuilder(MessagesRequest);

impl MessagesRequestBuilder {
    pub fn system(mut self, text: impl Into<String>) -> Self {
        self.0.system = Some(Value::String(text.into()));
        self
    }

    pub fn system_blocks(mut self, blocks: Vec<ContentBlock>) -> Self {
        let arr = blocks.into_iter().map(ContentBlock::into_value).collect();
        self.0.system = Some(Value::Array(arr));
        self
    }

    pub fn message(mut self, message: Message) -> Self {
        self.0.messages.push(message);
        self
    }

    pub fn messages(mut self, messages: impl IntoIterator<Item = Message>) -> Self {
        self.0.messages.extend(messages);
        self
    }

    pub fn tools(mut self, tools: Vec<ToolDef>) -> Self {
        self.0.tools = tools;
        self
    }

    pub fn tool_choice(mut self, tc: ToolChoice) -> Self {
        self.0.tool_choice = Some(tc);
        self
    }

    pub fn thinking(mut self, t: ThinkingConfig) -> Self {
        self.0.thinking = Some(t);
        self
    }

    pub fn effort(mut self, e: Effort) -> Self {
        self.0.effort = Some(e);
        self
    }

    pub fn output_format(mut self, format: Value) -> Self {
        self.0.output_format = Some(format);
        self
    }

    pub fn cache_control(mut self, cc: CacheControl) -> Self {
        self.0.cache_control = Some(cc);
        self
    }

    pub fn beta(mut self, beta: impl Into<String>) -> Self {
        self.0.betas.push(beta.into());
        self
    }

    pub fn extra(mut self, key: impl Into<String>, value: Value) -> Self {
        self.0.extra.insert(key.into(), value);
        self
    }

    /// Validate and finish. Rejects requests the API would answer with a 400.
    pub fn build(self) -> Result<MessagesRequest, Error> {
        let req = self.0;
        check_extra(&req)?;
        check_betas(&req.betas)?;
        check_system_messages(&req.messages)?;
        check_cache_breakpoints(&req)?;
        Ok(req)
    }
}

fn invalid<T>(msg: impl Into<String>) -> Result<T, Error> {
    Err(Error::InvalidRequest(msg.into()))
}

fn check_extra(req: &MessagesRequest) -> Result<(), Error> {
    let typed_output_config = req.effort.is_some() || req.output_format.is_some();
    for key in req.extra.keys() {
        let reserved =
            RESERVED.contains(&key.as_str()) || (key == "output_config" && typed_output_config);
        if reserved {
            return invalid(format!("extra key `{key}` collides with a typed field"));
        }
    }
    Ok(())
}

fn check_betas(betas: &[String]) -> Result<(), Error> {
    for b in betas {
        if b.is_empty()
            || b.chars()
                .any(|c| !c.is_ascii() || c.is_control() || c == ',')
        {
            return invalid(format!("invalid beta name {b:?}"));
        }
    }
    Ok(())
}

fn blocks(content: &Value) -> &[Value] {
    content.as_array().map_or(&[], Vec::as_slice)
}

fn kind(block: &Value) -> &str {
    block.get("type").and_then(Value::as_str).unwrap_or("")
}

/// Pushes the TTL of every cache breakpoint in `blocks`, including blocks
/// nested in `tool_result` content. Only block positions are inspected, so a
/// tool schema property named `cache_control` is not a breakpoint.
fn collect_ttls(blocks: &[Value], out: &mut Vec<Ttl>) {
    for b in blocks {
        if let Some(cc) = b.get("cache_control") {
            out.push(ttl_of(cc));
        }
        if kind(b) == "tool_result" {
            collect_ttls(self::blocks(b.get("content").unwrap_or(&Value::Null)), out);
        }
    }
}

fn ttl_of(cc: &Value) -> Ttl {
    match cc.get("ttl").and_then(Value::as_str) {
        Some("1h") => Ttl::OneHour,
        _ => Ttl::FiveMinutes,
    }
}

fn check_system_messages(messages: &[Message]) -> Result<(), Error> {
    for (i, m) in messages.iter().enumerate() {
        if m.role != Role::System {
            continue;
        }
        let Some(prev) = i.checked_sub(1).map(|p| &messages[p]) else {
            return invalid("a system message cannot be messages[0]; use `system`");
        };
        let after_server_tool = prev.role == Role::Assistant
            && blocks(&prev.content)
                .last()
                .is_some_and(|b| kind(b) == "server_tool_use");
        if prev.role != Role::User && !after_server_tool {
            return invalid(format!(
                "system message at index {i} must follow a user message"
            ));
        }
        let mut ttls = Vec::new();
        collect_ttls(blocks(&m.content), &mut ttls);
        if !ttls.is_empty() {
            return invalid("system messages cannot carry cache_control");
        }
    }
    Ok(())
}

fn check_cache_breakpoints(req: &MessagesRequest) -> Result<(), Error> {
    let mut ttls = Vec::new();
    for t in &req.tools {
        match t {
            ToolDef::Custom(t) => ttls.extend(t.cache_control.map(|c| c.ttl)),
            ToolDef::Raw(v) => ttls.extend(v.get("cache_control").map(ttl_of)),
        }
    }
    if let Some(s) = &req.system {
        collect_ttls(blocks(s), &mut ttls);
    }
    for m in &req.messages {
        collect_ttls(blocks(&m.content), &mut ttls);
    }
    // The top-level breakpoint counts as the last one.
    ttls.extend(req.cache_control.map(|c| c.ttl));

    if ttls.len() > MAX_BREAKPOINTS {
        return invalid(format!(
            "{} cache breakpoints; the API allows at most {MAX_BREAKPOINTS} (top-level cache_control counts)",
            ttls.len()
        ));
    }
    if ttls.windows(2).any(|w| w[0] < w[1]) {
        return invalid("cache ttl: a longer ttl must not come after a shorter one");
    }
    Ok(())
}
