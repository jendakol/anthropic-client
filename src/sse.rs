use serde_json::Value;

use crate::{ContentBlock, Error, Response};

/// One raw server-sent event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SseEvent {
    pub event: Option<String>,
    pub data: String,
}

/// Upper bound for one line and for one event's data.
const MAX_EVENT_BYTES: usize = 16 * 1024 * 1024;

/// Incremental SSE parser working on bytes, so a multi-byte UTF-8 character
/// split across chunks is handled. Lines end with `\n` or `\r\n`.
#[derive(Debug, Default)]
pub(crate) struct SseParser {
    buf: Vec<u8>,
    event: Option<String>,
    data: Vec<String>,
    data_bytes: usize,
}

impl SseParser {
    pub fn push(&mut self, chunk: &[u8]) -> Result<Vec<SseEvent>, Error> {
        let start = self.buf.len();
        self.buf.extend_from_slice(chunk);
        let mut out = Vec::new();
        let mut from = 0;
        // Only the new bytes can contain a not-yet-seen newline.
        let mut scan = start;
        while let Some(rel) = self.buf[scan..].iter().position(|&b| b == b'\n') {
            let end = scan + rel;
            let mut line = &self.buf[from..end];
            if line.last() == Some(&b'\r') {
                line = &line[..line.len() - 1];
            }
            let line = std::str::from_utf8(line)
                .map_err(|_| Error::Stream("invalid UTF-8 in event stream".into()))?
                .to_string();
            if let Some(ev) = self.line(&line)? {
                out.push(ev);
            }
            from = end + 1;
            scan = from;
        }
        self.buf.drain(..from);
        if self.buf.len() > MAX_EVENT_BYTES {
            return Err(Error::Stream("event stream line too long".into()));
        }
        Ok(out)
    }

    fn line(&mut self, line: &str) -> Result<Option<SseEvent>, Error> {
        if line.is_empty() {
            let event = self.event.take();
            if self.data.is_empty() {
                return Ok(None);
            }
            let data = std::mem::take(&mut self.data).join("\n");
            self.data_bytes = 0;
            return Ok(Some(SseEvent { event, data }));
        }
        if line.starts_with(':') {
            return Ok(None);
        }
        let (field, value) = line.split_once(':').unwrap_or((line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field {
            "event" => self.event = Some(value.to_string()),
            "data" => {
                self.data_bytes += value.len();
                if self.data_bytes > MAX_EVENT_BYTES {
                    return Err(Error::Stream("event too large".into()));
                }
                self.data.push(value.to_string());
            }
            _ => {}
        }
        Ok(None)
    }
}

/// A parsed Messages API stream event. Unknown event types are `Other`.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Event {
    MessageStart(Box<Response>),
    ContentBlockStart {
        index: usize,
        content_block: ContentBlock,
    },
    ContentBlockDelta {
        index: usize,
        delta: Value,
    },
    ContentBlockStop {
        index: usize,
    },
    MessageDelta {
        delta: Value,
        usage: Option<Value>,
    },
    MessageStop,
    Ping,
    Other(Value),
}

fn index_of(v: &Value) -> Result<usize, Error> {
    v.get("index")
        .and_then(Value::as_u64)
        .and_then(|n| usize::try_from(n).ok())
        .ok_or_else(|| Error::Decode("stream event without a valid index".into()))
}

fn field(v: &Value, key: &str) -> Result<Value, Error> {
    v.get(key)
        .cloned()
        .ok_or_else(|| Error::Decode(format!("stream event without `{key}`")))
}

/// Parses one event's JSON data. An `error` event becomes `Err(Error::Api)`
/// carrying the HTTP status of the stream (`status`).
pub(crate) fn parse_event(data: &str, status: u16) -> Result<Event, Error> {
    let v: Value = serde_json::from_str(data).map_err(|e| Error::Decode(e.to_string()))?;
    let ty = v.get("type").and_then(Value::as_str).unwrap_or("");
    Ok(match ty {
        "message_start" => {
            let msg = serde_json::from_value(field(&v, "message")?)
                .map_err(|e| Error::Decode(e.to_string()))?;
            Event::MessageStart(Box::new(msg))
        }
        "content_block_start" => Event::ContentBlockStart {
            index: index_of(&v)?,
            content_block: ContentBlock::from_value(field(&v, "content_block")?),
        },
        "content_block_delta" => Event::ContentBlockDelta {
            index: index_of(&v)?,
            delta: field(&v, "delta")?,
        },
        "content_block_stop" => Event::ContentBlockStop {
            index: index_of(&v)?,
        },
        "message_delta" => Event::MessageDelta {
            delta: field(&v, "delta")?,
            usage: v.get("usage").cloned(),
        },
        "message_stop" => Event::MessageStop,
        "ping" => Event::Ping,
        "error" => return Err(stream_api_error(&v, data, status)),
        _ => Event::Other(v),
    })
}

fn stream_api_error(v: &Value, data: &str, status: u16) -> Error {
    let text = |x: Option<&Value>| x.and_then(Value::as_str).map(String::from);
    let err = v.get("error");
    let message = text(err.and_then(|e| e.get("message")));
    Error::Api {
        status,
        kind: text(err.and_then(|e| e.get("type"))),
        message: message.unwrap_or_else(|| data.to_string()),
        request_id: text(v.get("request_id")),
        body: data.chars().take(512).collect(),
        retry_after: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_all(chunks: &[&[u8]]) -> Vec<SseEvent> {
        let mut p = SseParser::default();
        chunks.iter().flat_map(|c| p.push(c).unwrap()).collect()
    }

    fn ev(event: Option<&str>, data: &str) -> SseEvent {
        SseEvent {
            event: event.map(String::from),
            data: data.into(),
        }
    }

    #[test]
    fn many_events_in_one_chunk() {
        let got = parse_all(&[b"event: a\ndata: 1\n\nevent: b\ndata: 2\n\n"]);
        assert_eq!(got, [ev(Some("a"), "1"), ev(Some("b"), "2")]);
    }

    #[test]
    fn oversized_line_is_an_error_and_scan_is_linear() {
        let mut p = SseParser::default();
        let chunk = vec![b'a'; 1024 * 1024];
        let mut err = None;
        for _ in 0..20 {
            if let Err(e) = p.push(&chunk) {
                err = Some(e);
                break;
            }
        }
        assert!(matches!(err, Some(Error::Stream(_))));
    }

    #[test]
    fn crlf_and_split_across_chunks() {
        let got = parse_all(&[b"event: a\r\nda", b"ta: hel", b"lo\r\n", b"\r\n"]);
        assert_eq!(got, [ev(Some("a"), "hello")]);
    }

    #[test]
    fn multiline_data_and_comments() {
        let got = parse_all(&[b": keepalive\ndata: l1\ndata: l2\n\n"]);
        assert_eq!(got, [ev(None, "l1\nl2")]);
    }

    #[test]
    fn utf8_split_inside_a_character() {
        let full = "data: h\u{e9}llo \u{1F600}\n\n".as_bytes();
        for cut in 1..full.len() {
            let got = parse_all(&[&full[..cut], &full[cut..]]);
            assert_eq!(got, [ev(None, "h\u{e9}llo \u{1F600}")], "cut at {cut}");
        }
    }

    #[test]
    fn incomplete_event_is_not_emitted() {
        assert!(parse_all(&[b"data: 1\n"]).is_empty());
    }

    #[test]
    fn invalid_utf8_is_an_error() {
        let mut p = SseParser::default();
        assert!(matches!(p.push(b"data: \xff\n\n"), Err(Error::Stream(_))));
    }

    #[test]
    fn error_event_becomes_api_error() {
        let data = r#"{"type":"error","error":{"type":"overloaded_error","message":"busy"}}"#;
        match parse_event(data, 200) {
            Err(Error::Api { kind, message, .. }) => {
                assert_eq!(kind.as_deref(), Some("overloaded_error"));
                assert_eq!(message, "busy");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn unknown_event_type_is_other() {
        assert!(matches!(
            parse_event(r#"{"type":"future_event","x":1}"#, 200),
            Ok(Event::Other(_))
        ));
    }
}
