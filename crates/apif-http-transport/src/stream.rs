use serde_json::Value;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamFormat {
    Sse,
    Ndjson,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HttpStreamOptions {
    pub format: StreamFormat,
    pub deadline: Duration,
    pub retention_limit_bytes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseEvent {
    pub data: String,
    pub event: Option<String>,
    pub id: Option<String>,
    pub retry_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum StreamItem {
    Sse(SseEvent),
    Ndjson(Value),
}

impl StreamItem {
    pub fn into_value(self) -> Value {
        match self {
            Self::Sse(event) => {
                let mut value = serde_json::Map::new();
                value.insert("data".to_string(), Value::String(event.data));
                if let Some(event) = event.event {
                    value.insert("event".to_string(), Value::String(event));
                }
                if let Some(id) = event.id {
                    value.insert("id".to_string(), Value::String(id));
                }
                if let Some(retry) = event.retry_ms {
                    value.insert("retry".to_string(), Value::from(retry));
                }
                Value::Object(value)
            }
            Self::Ndjson(record) => record,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamStop {
    Complete,
    Deadline,
    RetentionLimit,
}

#[derive(Debug, PartialEq)]
pub struct StreamResult {
    pub items: Vec<StreamItem>,
    pub stop: StreamStop,
    pub retained_bytes: usize,
}

#[derive(Default)]
struct SseParser {
    pending: Vec<u8>,
    data: Vec<String>,
    event: Option<String>,
    id: Option<String>,
    retry_ms: Option<u64>,
}

impl SseParser {
    fn push(&mut self, chunk: &[u8], events: &mut Vec<SseEvent>) -> Result<(), String> {
        self.pending.extend_from_slice(chunk);
        self.parse_lines(false, events)
    }

    fn finish(&mut self, events: &mut Vec<SseEvent>) -> Result<(), String> {
        self.parse_lines(true, events)
    }

    fn parse_lines(&mut self, at_eof: bool, events: &mut Vec<SseEvent>) -> Result<(), String> {
        let pending = std::mem::take(&mut self.pending);
        let mut start = 0;
        let mut index = 0;
        while index < pending.len() {
            let delimiter_len = match pending[index] {
                b'\n' => 1,
                b'\r' if index + 1 < pending.len() => {
                    if pending[index + 1] == b'\n' {
                        2
                    } else {
                        1
                    }
                }
                b'\r' if at_eof => 1,
                b'\r' => break,
                _ => {
                    index += 1;
                    continue;
                }
            };
            self.line(&pending[start..index], events)?;
            index += delimiter_len;
            start = index;
        }
        if at_eof && start < pending.len() {
            self.line(&pending[start..], events)?;
            start = pending.len();
        }
        self.pending.extend_from_slice(&pending[start..]);
        Ok(())
    }

    fn line(&mut self, bytes: &[u8], events: &mut Vec<SseEvent>) -> Result<(), String> {
        let line = std::str::from_utf8(bytes)
            .map_err(|error| format!("SSE stream contains invalid UTF-8: {error}"))?;
        if line.is_empty() {
            if !self.data.is_empty() {
                events.push(SseEvent {
                    data: self.data.join("\n"),
                    event: self.event.take(),
                    id: self.id.take(),
                    retry_ms: self.retry_ms.take(),
                });
                self.data.clear();
            } else {
                self.event = None;
                self.retry_ms = None;
            }
            return Ok(());
        }
        if line.starts_with(':') {
            return Ok(());
        }
        let (field, value) = line.split_once(':').unwrap_or((line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field {
            "data" => self.data.push(value.to_string()),
            "event" => self.event = Some(value.to_string()),
            "id" if !value.contains('\0') => self.id = Some(value.to_string()),
            "retry" => self.retry_ms = value.parse().ok(),
            _ => {}
        }
        Ok(())
    }
}

#[derive(Default)]
struct NdjsonParser {
    pending: Vec<u8>,
    record: usize,
}

impl NdjsonParser {
    fn push(&mut self, chunk: &[u8], records: &mut Vec<Value>) -> Result<(), String> {
        self.pending.extend_from_slice(chunk);
        if let Some(end) = self.pending.iter().rposition(|byte| *byte == b'\n') {
            let complete = self.pending.drain(..=end).collect::<Vec<_>>();
            for line in complete[..complete.len() - 1].split(|byte| *byte == b'\n') {
                let line = line.strip_suffix(b"\r").unwrap_or(line);
                self.line(line, records)?;
            }
        }
        Ok(())
    }

    fn finish(&mut self, records: &mut Vec<Value>) -> Result<(), String> {
        if !self.pending.is_empty() {
            let line = std::mem::take(&mut self.pending);
            self.line(&line, records)?;
        }
        Ok(())
    }

    fn line(&mut self, bytes: &[u8], records: &mut Vec<Value>) -> Result<(), String> {
        if bytes.iter().all(u8::is_ascii_whitespace) {
            return Ok(());
        }
        self.record += 1;
        let value = serde_json::from_slice(bytes)
            .map_err(|error| format!("NDJSON record {} is invalid: {error}", self.record))?;
        records.push(value);
        Ok(())
    }
}

#[cfg(test)]
pub(crate) fn parse_sse_chunks(chunks: &[&[u8]]) -> Result<Vec<SseEvent>, String> {
    let mut parser = SseParser::default();
    let mut events = Vec::new();
    for chunk in chunks {
        parser.push(chunk, &mut events)?;
    }
    parser.finish(&mut events)?;
    Ok(events)
}

#[cfg(test)]
pub(crate) fn parse_ndjson_chunks(chunks: &[&[u8]]) -> Result<Vec<Value>, String> {
    let mut parser = NdjsonParser::default();
    let mut records = Vec::new();
    for chunk in chunks {
        parser.push(chunk, &mut records)?;
    }
    parser.finish(&mut records)?;
    Ok(records)
}

pub async fn consume_response(
    mut response: reqwest::Response,
    format: StreamFormat,
    deadline: Duration,
    retention_limit: usize,
) -> Result<StreamResult, String> {
    let deadline = tokio::time::Instant::now() + deadline;
    let mut retained_bytes = 0;
    let mut events = Vec::new();
    let mut records = Vec::new();
    let mut sse = SseParser::default();
    let mut ndjson = NdjsonParser::default();
    let mut stop = StreamStop::Complete;

    loop {
        let chunk = match tokio::time::timeout_at(deadline, response.chunk()).await {
            Err(_) => {
                stop = StreamStop::Deadline;
                break;
            }
            Ok(Err(error)) => return Err(format!("Failed to read HTTP stream: {error}")),
            Ok(Ok(None)) => break,
            Ok(Ok(Some(chunk))) => chunk,
        };
        let remaining = retention_limit.saturating_sub(retained_bytes);
        let accepted = chunk.len().min(remaining);
        let accepted_chunk = &chunk[..accepted];
        match format {
            StreamFormat::Sse => sse.push(accepted_chunk, &mut events)?,
            StreamFormat::Ndjson => ndjson.push(accepted_chunk, &mut records)?,
        }
        retained_bytes += accepted;
        if accepted < chunk.len() {
            stop = StreamStop::RetentionLimit;
            break;
        }
    }

    if stop == StreamStop::Complete {
        match format {
            StreamFormat::Sse => sse.finish(&mut events)?,
            StreamFormat::Ndjson => ndjson.finish(&mut records)?,
        }
    }
    let items = match format {
        StreamFormat::Sse => events.into_iter().map(StreamItem::Sse).collect(),
        StreamFormat::Ndjson => records.into_iter().map(StreamItem::Ndjson).collect(),
    };
    Ok(StreamResult {
        items,
        stop,
        retained_bytes,
    })
}
