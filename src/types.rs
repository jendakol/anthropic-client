use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::content::{CacheControl, ContentBlock};

/// Open string enum: unknown values are kept in `Other` and serialized back.
macro_rules! string_enum {
    ($(#[$m:meta])* $name:ident { $($var:ident => $s:literal),+ $(,)? }) => {
        $(#[$m])*
        #[derive(Debug, Clone, PartialEq, Eq)]
        #[non_exhaustive]
        pub enum $name {
            $($var,)+
            Other(String),
        }

        impl $name {
            pub fn as_str(&self) -> &str {
                match self {
                    $(Self::$var => $s,)+
                    Self::Other(s) => s,
                }
            }
        }

        impl From<&str> for $name {
            fn from(s: &str) -> Self {
                match s {
                    $($s => Self::$var,)+
                    other => Self::Other(other.to_string()),
                }
            }
        }

        impl Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                s.serialize_str(self.as_str())
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                Ok(Self::from(String::deserialize(d)?.as_str()))
            }
        }
    };
}

string_enum!(StopReason {
    EndTurn => "end_turn",
    MaxTokens => "max_tokens",
    StopSequence => "stop_sequence",
    ToolUse => "tool_use",
    PauseTurn => "pause_turn",
    Refusal => "refusal",
});

string_enum!(
    /// `thinking.display`.
    Display {
        Summarized => "summarized",
        Omitted => "omitted",
        Updates => "updates",
    }
);

string_enum!(Effort {
    Low => "low",
    Medium => "medium",
    High => "high",
    Xhigh => "xhigh",
    Max => "max",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum Role {
    User,
    Assistant,
    /// Mid-conversation system message; see `MessagesRequestBuilder::build`.
    System,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Message {
    pub role: Role,
    pub content: Value,
}

impl Message {
    pub fn new(role: Role, content: impl Into<Value>) -> Self {
        Self {
            role,
            content: content.into(),
        }
    }

    pub fn with_blocks(role: Role, blocks: Vec<ContentBlock>) -> Self {
        Self {
            role,
            content: Value::Array(blocks.into_iter().map(ContentBlock::into_value).collect()),
        }
    }

    pub fn user(text: impl Into<String>) -> Self {
        Self::new(Role::User, text.into())
    }

    pub fn assistant(text: impl Into<String>) -> Self {
        Self::new(Role::Assistant, text.into())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[non_exhaustive]
pub struct Tool {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub eager_input_streaming: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_control: Option<CacheControl>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub strict: Option<bool>,
}

impl Tool {
    pub fn new(
        name: impl Into<String>,
        description: impl Into<String>,
        input_schema: Value,
    ) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            input_schema,
            eager_input_streaming: None,
            cache_control: None,
            strict: None,
        }
    }

    pub fn strict(mut self, strict: bool) -> Self {
        self.strict = Some(strict);
        self
    }

    pub fn eager_input_streaming(mut self, on: bool) -> Self {
        self.eager_input_streaming = Some(on);
        self
    }

    pub fn with_cache_control(mut self, cc: CacheControl) -> Self {
        self.cache_control = Some(cc);
        self
    }
}

/// A user-defined tool or a raw definition (server tools, future shapes).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum ToolDef {
    Custom(Tool),
    Raw(Value),
}

impl From<Tool> for ToolDef {
    fn from(t: Tool) -> Self {
        Self::Custom(t)
    }
}

/// True when `obj` has exactly the given keys (so no data is lost by
/// mapping it onto a typed variant).
fn has_exactly(obj: &Map<String, Value>, keys: &[&str]) -> bool {
    obj.len() == keys.len() && keys.iter().all(|k| obj.contains_key(*k))
}

#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum ToolChoice {
    Auto,
    Any,
    None,
    Tool(String),
    /// Anything else, including known types with extra fields.
    Other(Value),
}

impl Serialize for ToolChoice {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Auto => json!({"type": "auto"}),
            Self::Any => json!({"type": "any"}),
            Self::None => json!({"type": "none"}),
            Self::Tool(name) => json!({"type": "tool", "name": name}),
            Self::Other(v) => v.clone(),
        }
        .serialize(s)
    }
}

impl<'de> Deserialize<'de> for ToolChoice {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        let Some(obj) = v.as_object() else {
            return Ok(Self::Other(v));
        };
        let ty = obj.get("type").and_then(Value::as_str);
        Ok(match ty {
            Some("auto") if has_exactly(obj, &["type"]) => Self::Auto,
            Some("any") if has_exactly(obj, &["type"]) => Self::Any,
            Some("none") if has_exactly(obj, &["type"]) => Self::None,
            Some("tool") if has_exactly(obj, &["type", "name"]) => {
                match obj.get("name").and_then(Value::as_str) {
                    Some(name) => Self::Tool(name.to_string()),
                    None => Self::Other(v),
                }
            }
            _ => Self::Other(v),
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum ThinkingConfig {
    Adaptive {
        display: Option<Display>,
    },
    Disabled,
    Enabled {
        budget_tokens: u32,
    },
    BetweenTools,
    /// Anything else, including known types with extra fields.
    Other(Value),
}

impl Serialize for ThinkingConfig {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Adaptive { display: None } => json!({"type": "adaptive"}),
            Self::Adaptive { display: Some(d) } => json!({"type": "adaptive", "display": d}),
            Self::Disabled => json!({"type": "disabled"}),
            Self::Enabled { budget_tokens } => {
                json!({"type": "enabled", "budget_tokens": budget_tokens})
            }
            Self::BetweenTools => json!({"type": "between_tools"}),
            Self::Other(v) => v.clone(),
        }
        .serialize(s)
    }
}

impl<'de> Deserialize<'de> for ThinkingConfig {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        let Some(obj) = v.as_object() else {
            return Ok(Self::Other(v));
        };
        let ty = obj.get("type").and_then(Value::as_str);
        Ok(match ty {
            Some("adaptive") if has_exactly(obj, &["type"]) => Self::Adaptive { display: None },
            Some("adaptive") if has_exactly(obj, &["type", "display"]) => {
                match obj.get("display").and_then(Value::as_str) {
                    Some(d) => Self::Adaptive {
                        display: Some(Display::from(d)),
                    },
                    None => Self::Other(v),
                }
            }
            Some("disabled") if has_exactly(obj, &["type"]) => Self::Disabled,
            Some("between_tools") if has_exactly(obj, &["type"]) => Self::BetweenTools,
            Some("enabled") if has_exactly(obj, &["type", "budget_tokens"]) => {
                match obj
                    .get("budget_tokens")
                    .and_then(Value::as_u64)
                    .and_then(|n| u32::try_from(n).ok())
                {
                    Some(budget_tokens) => Self::Enabled { budget_tokens },
                    None => Self::Other(v),
                }
            }
            _ => Self::Other(v),
        })
    }
}
