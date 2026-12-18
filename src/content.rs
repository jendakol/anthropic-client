use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Prompt-cache TTL.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Ttl {
    FiveMinutes,
    OneHour,
}

impl Ttl {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Ttl::FiveMinutes => "5m",
            Ttl::OneHour => "1h",
        }
    }
}

/// Cache breakpoint marker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct CacheControl {
    pub ttl: Ttl,
}

impl CacheControl {
    pub fn new(ttl: Ttl) -> Self {
        Self { ttl }
    }

    pub(crate) fn to_value(self) -> Value {
        json!({"type": "ephemeral", "ttl": self.ttl.as_str()})
    }
}

impl Serialize for CacheControl {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.to_value().serialize(s)
    }
}

/// Borrowed view of a `tool_use` block.
#[derive(Debug, Clone, Copy)]
pub struct ToolUseRef<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub input: &'a Value,
}

/// One content block, stored as the raw JSON object so that nothing the API
/// sends (unknown fields, block types, signatures) is lost on replay.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ContentBlock(Value);

impl ContentBlock {
    pub fn from_value(value: Value) -> Self {
        Self(value)
    }

    pub fn text(text: impl Into<String>) -> Self {
        Self(json!({"type": "text", "text": text.into()}))
    }

    pub fn tool_use(id: impl Into<String>, name: impl Into<String>, input: Value) -> Self {
        Self(json!({"type": "tool_use", "id": id.into(), "name": name.into(), "input": input}))
    }

    /// `content` is a string or an array of blocks.
    pub fn tool_result(id: impl Into<String>, content: Value, is_error: bool) -> Self {
        let mut v = json!({"type": "tool_result", "tool_use_id": id.into(), "content": content});
        if is_error {
            v["is_error"] = Value::Bool(true);
        }
        Self(v)
    }

    pub fn image_base64(media_type: &str, data: &str) -> Self {
        Self(
            json!({"type": "image", "source": {"type": "base64", "media_type": media_type, "data": data}}),
        )
    }

    pub fn image_url(url: &str) -> Self {
        Self(json!({"type": "image", "source": {"type": "url", "url": url}}))
    }

    pub fn document_base64(media_type: &str, data: &str) -> Self {
        Self(
            json!({"type": "document", "source": {"type": "base64", "media_type": media_type, "data": data}}),
        )
    }

    pub fn document_url(url: &str) -> Self {
        Self(json!({"type": "document", "source": {"type": "url", "url": url}}))
    }

    /// No-op for blocks that are not JSON objects.
    pub fn with_cache_control(mut self, cc: CacheControl) -> Self {
        if let Some(obj) = self.0.as_object_mut() {
            obj.insert("cache_control".into(), cc.to_value());
        }
        self
    }

    /// The `type` field, or `""` if absent.
    pub fn kind(&self) -> &str {
        self.0.get("type").and_then(Value::as_str).unwrap_or("")
    }

    pub fn as_text(&self) -> Option<&str> {
        (self.kind() == "text")
            .then(|| self.0.get("text").and_then(Value::as_str))
            .flatten()
    }

    /// Empty string for the default omitted-thinking blocks.
    pub fn as_thinking(&self) -> Option<&str> {
        (self.kind() == "thinking")
            .then(|| self.0.get("thinking").and_then(Value::as_str))
            .flatten()
    }

    pub fn as_tool_use(&self) -> Option<ToolUseRef<'_>> {
        if self.kind() != "tool_use" {
            return None;
        }
        Some(ToolUseRef {
            id: self.0.get("id")?.as_str()?,
            name: self.0.get("name")?.as_str()?,
            input: self.0.get("input")?,
        })
    }

    pub fn as_value(&self) -> &Value {
        &self.0
    }

    pub fn into_value(self) -> Value {
        self.0
    }
}
