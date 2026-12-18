use std::collections::VecDeque;
use std::pin::Pin;
use std::task::{Context, Poll};

use futures::Stream;
use serde_json::{Map, Value};

use crate::sse::{Event, SseParser, parse_event};
use crate::{ByteStream, ContentBlock, Error, Response, StopReason};

/// Parsed event stream. After the first `Err` it yields nothing more.
///
/// Ends with `Err(Error::Stream)` if the connection closes before
/// `message_stop` (unless the response was a refusal), and with
/// `Err(Error::Api)` for an `error` event.
pub struct EventStream {
    inner: ByteStream,
    parser: SseParser,
    queue: VecDeque<Result<Event, Error>>,
    status: u16,
    request_id: Option<String>,
    started: bool,
    finished_ok: bool,
    done: bool,
}

impl EventStream {
    pub(crate) fn new(inner: ByteStream, status: u16, request_id: Option<String>) -> Self {
        Self {
            inner,
            parser: SseParser::default(),
            queue: VecDeque::new(),
            status,
            request_id,
            started: false,
            finished_ok: false,
            done: false,
        }
    }

    /// The `request-id` header of the response that opened the stream.
    pub fn request_id(&self) -> Option<&str> {
        self.request_id.as_deref()
    }

    /// Puts already-read events back in front of the queue.
    pub(crate) fn unread(&mut self, events: Vec<Event>) {
        for ev in events.into_iter().rev() {
            self.queue.push_front(Ok(ev));
        }
    }

    fn note(&mut self, ev: &Event) {
        self.started = true;
        match ev {
            Event::MessageStop => self.finished_ok = true,
            Event::MessageDelta { delta, .. }
                if delta.get("stop_reason") == Some(&"refusal".into()) =>
            {
                self.finished_ok = true;
            }
            _ => {}
        }
    }

    fn ingest(&mut self, bytes: &[u8]) {
        match self.parser.push(bytes) {
            Ok(events) => {
                for e in events {
                    let parsed = parse_event(&e.data, self.status);
                    if let Ok(ev) = &parsed {
                        self.note(ev);
                    }
                    self.queue.push_back(parsed);
                }
            }
            Err(e) => self.queue.push_back(Err(e)),
        }
    }
}

impl Stream for EventStream {
    type Item = Result<Event, Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        loop {
            if let Some(item) = self.queue.pop_front() {
                if item.is_err() {
                    self.done = true;
                    self.queue.clear();
                }
                return Poll::Ready(Some(item));
            }
            if self.done {
                return Poll::Ready(None);
            }
            match self.inner.as_mut().poll_next(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Some(Ok(bytes))) => self.ingest(&bytes),
                Poll::Ready(Some(Err(e))) => self.queue.push_back(Err(e)),
                Poll::Ready(None) => {
                    self.done = true;
                    if self.started && !self.finished_ok {
                        self.queue.push_back(Err(Error::Stream(
                            "stream ended before message_stop".into(),
                        )));
                    }
                }
            }
        }
    }
}

/// Error from the accumulator, with whatever was assembled so far.
#[derive(Debug, thiserror::Error)]
#[error("{error}")]
pub struct AccumulatorError {
    #[source]
    pub error: Error,
    pub partial: Option<Box<Response>>,
}

#[derive(Debug)]
struct Block {
    value: Value,
    partial_json: String,
    closed: bool,
}

/// Rebuilds a [`Response`] from stream events.
#[derive(Debug, Default)]
pub struct MessageAccumulator {
    response: Option<Response>,
    blocks: Vec<Block>,
    stopped: bool,
}

const TOOL_BLOCKS: &[&str] = &["tool_use", "server_tool_use", "mcp_tool_use"];

fn kind(v: &Value) -> &str {
    v.get("type").and_then(Value::as_str).unwrap_or("")
}

fn str_of<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

fn append(block: &mut Value, key: &str, text: &str) {
    if let Some(obj) = block.as_object_mut() {
        let entry = obj
            .entry(key)
            .or_insert_with(|| Value::String(String::new()));
        if let Value::String(s) = entry {
            s.push_str(text);
        }
    }
}

impl MessageAccumulator {
    pub fn new() -> Self {
        Self::default()
    }

    fn fail(&self, msg: impl Into<String>) -> Box<AccumulatorError> {
        Box::new(AccumulatorError {
            error: Error::Stream(msg.into()),
            partial: self.partial().map(Box::new),
        })
    }

    /// Snapshot of what has been assembled; `None` before `message_start`.
    pub fn partial(&self) -> Option<Response> {
        let mut r = self.response.clone()?;
        r.content = self
            .blocks
            .iter()
            .map(|b| ContentBlock::from_value(b.value.clone()))
            .collect();
        Some(r)
    }

    pub fn push(&mut self, event: &Event) -> Result<(), Box<AccumulatorError>> {
        if self.stopped && !matches!(event, Event::Ping | Event::Other(_)) {
            return Err(self.fail("event after message_stop"));
        }
        match event {
            Event::MessageStart(r) => {
                if self.response.is_some() {
                    return Err(self.fail("duplicate message_start"));
                }
                self.blocks = r
                    .content
                    .iter()
                    .map(|b| Block {
                        value: b.as_value().clone(),
                        partial_json: String::new(),
                        closed: true,
                    })
                    .collect();
                self.response = Some((**r).clone());
            }
            Event::Ping | Event::Other(_) => {}
            _ if self.response.is_none() => return Err(self.fail("event before message_start")),
            Event::ContentBlockStart {
                index,
                content_block,
            } => {
                if *index != self.blocks.len() {
                    return Err(self.fail(format!(
                        "content_block_start index {index}, expected {}",
                        self.blocks.len()
                    )));
                }
                self.blocks.push(Block {
                    value: content_block.as_value().clone(),
                    partial_json: String::new(),
                    closed: false,
                });
            }
            Event::ContentBlockDelta { index, delta } => self.delta(*index, delta)?,
            Event::ContentBlockStop { index } => self.close(*index)?,
            Event::MessageDelta { delta, usage } => self.message_delta(delta, usage.as_ref())?,
            Event::MessageStop => self.stopped = true,
        }
        Ok(())
    }

    fn open_block(&mut self, index: usize) -> Result<&mut Block, Box<AccumulatorError>> {
        match self.blocks.get(index) {
            None => Err(self.fail(format!("unknown content block index {index}"))),
            Some(b) if b.closed => Err(self.fail(format!("content block {index} already closed"))),
            Some(_) => Ok(&mut self.blocks[index]),
        }
    }

    fn delta(&mut self, index: usize, delta: &Value) -> Result<(), Box<AccumulatorError>> {
        let dty = kind(delta).to_string();
        let block_ty = self
            .open_block(index)?
            .value
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let compatible = match dty.as_str() {
            "text_delta" | "citations_delta" => block_ty == "text",
            "thinking_delta" | "signature_delta" => block_ty == "thinking",
            "input_json_delta" => TOOL_BLOCKS.contains(&block_ty.as_str()),
            _ => false,
        };
        if !compatible {
            return Err(self.fail(format!("`{dty}` is not valid for a `{block_ty}` block")));
        }
        let missing = |k: &str| format!("`{dty}` without `{k}`");
        let block = self.open_block(index)?;
        let result = match dty.as_str() {
            "text_delta" => str_of(delta, "text")
                .map(|t| append(&mut block.value, "text", t))
                .ok_or_else(|| missing("text")),
            "thinking_delta" => str_of(delta, "thinking")
                .map(|t| append(&mut block.value, "thinking", t))
                .ok_or_else(|| missing("thinking")),
            "signature_delta" => str_of(delta, "signature")
                .map(|s| block.value["signature"] = Value::String(s.to_string()))
                .ok_or_else(|| missing("signature")),
            "input_json_delta" => str_of(delta, "partial_json")
                .map(|p| block.partial_json.push_str(p))
                .ok_or_else(|| missing("partial_json")),
            _ => match delta.get("citation") {
                Some(c) => {
                    let obj = block
                        .value
                        .as_object_mut()
                        .expect("text block is an object");
                    let list = obj
                        .entry("citations")
                        .or_insert_with(|| Value::Array(Vec::new()));
                    match list.as_array_mut() {
                        Some(a) => {
                            a.push(c.clone());
                            Ok(())
                        }
                        // `citations: null` on start: replace with a list.
                        None => {
                            *list = Value::Array(vec![c.clone()]);
                            Ok(())
                        }
                    }
                }
                None => Err(missing("citation")),
            },
        };
        result.map_err(|m| self.fail(m))
    }

    fn close(&mut self, index: usize) -> Result<(), Box<AccumulatorError>> {
        let block = self.open_block(index)?;
        let is_tool = TOOL_BLOCKS.contains(&kind(&block.value));
        let mut error = None;
        if is_tool {
            let raw = std::mem::take(&mut block.partial_json);
            if raw.trim().is_empty() {
                if !block.value.get("input").is_some_and(Value::is_object) {
                    block.value["input"] = Value::Object(Map::new());
                }
            } else {
                match serde_json::from_str::<Value>(&raw) {
                    Ok(v) => block.value["input"] = v,
                    Err(e) => {
                        error = Some(format!("invalid tool input JSON in block {index}: {e}"))
                    }
                }
            }
        }
        match error {
            Some(m) => Err(self.fail(m)),
            None => {
                self.blocks[index].closed = true;
                Ok(())
            }
        }
    }

    fn message_delta(
        &mut self,
        delta: &Value,
        usage: Option<&Value>,
    ) -> Result<(), Box<AccumulatorError>> {
        let Some(resp) = self.response.as_mut() else {
            return Err(self.fail("message_delta before message_start"));
        };
        if let Some(obj) = delta.as_object() {
            for (k, v) in obj {
                match k.as_str() {
                    "stop_reason" => resp.stop_reason = v.as_str().map(StopReason::from),
                    "stop_sequence" => resp.stop_sequence = v.as_str().map(String::from),
                    "stop_details" => resp.stop_details = (!v.is_null()).then(|| v.clone()),
                    _ => {
                        resp.extra.insert(k.clone(), v.clone());
                    }
                }
            }
        }
        if let Some(Value::Object(overlay)) = usage {
            // Usage in message_delta is cumulative: overlay it, skipping nulls.
            let mut merged = match serde_json::to_value(&resp.usage) {
                Ok(Value::Object(m)) => m,
                _ => Map::new(),
            };
            for (k, v) in overlay.iter().filter(|(_, v)| !v.is_null()) {
                merged.insert(k.clone(), v.clone());
            }
            match serde_json::from_value(Value::Object(merged)) {
                Ok(u) => resp.usage = u,
                Err(e) => return Err(self.fail(format!("invalid usage in message_delta: {e}"))),
            }
        }
        Ok(())
    }

    /// Final response. A refusal counts as a complete end even without
    /// `message_stop`; anything else that stopped early is an error.
    pub fn finish(self) -> Result<Response, Box<AccumulatorError>> {
        let refused = self
            .response
            .as_ref()
            .is_some_and(|r| r.stop_reason == Some(StopReason::Refusal));
        if self.response.is_none() {
            return Err(self.fail("no message_start received"));
        }
        if !self.stopped && !refused {
            return Err(self.fail("stream ended before message_stop"));
        }
        if !refused && let Some(i) = self.blocks.iter().position(|b| !b.closed) {
            return Err(self.fail(format!("content block {i} was never closed")));
        }
        Ok(self.partial().expect("checked above"))
    }
}
