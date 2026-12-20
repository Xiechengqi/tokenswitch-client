use super::tools::{
    find_next_tool_start, find_tool_block_span, parse_tool_calls, safe_flush_boundary,
    DeepSeekToolCall, DeepSeekToolContract,
};
use crate::proxy::ProxyError;

const MAX_SIEVE_BUFFER_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum SieveEvent {
    Text(String),
    ToolCalls(Vec<DeepSeekToolCall>),
}

pub(crate) struct StreamSieve {
    contract: DeepSeekToolContract,
    buffer: String,
    capturing: bool,
    count: usize,
}

impl StreamSieve {
    pub(crate) fn new(contract: DeepSeekToolContract) -> Self {
        Self {
            contract,
            buffer: String::new(),
            capturing: false,
            count: 0,
        }
    }

    pub(crate) fn feed(&mut self, chunk: &str) -> Result<Vec<SieveEvent>, ProxyError> {
        if chunk.is_empty() {
            return Ok(Vec::new());
        }
        if self.buffer.len().saturating_add(chunk.len()) > MAX_SIEVE_BUFFER_BYTES {
            return Err(ProxyError::bad_gateway(
                "DeepSeek tool stream capture buffer exceeded 1 MiB",
            ));
        }
        self.buffer.push_str(chunk);
        self.drain()
    }

    pub(crate) fn flush(&mut self) -> Result<Vec<SieveEvent>, ProxyError> {
        let mut events = self.drain()?;
        if self.buffer.is_empty() {
            self.contract.validate_end(self.count)?;
            return Ok(events);
        }
        let remaining = std::mem::take(&mut self.buffer);
        self.capturing = false;
        let (cleaned, calls) = parse_tool_calls(&remaining, &self.contract)?;
        if !cleaned.is_empty() {
            events.push(SieveEvent::Text(cleaned));
        }
        if !calls.is_empty() {
            self.contract.validate_batch(&calls, self.count)?;
            self.count += calls.len();
            events.push(SieveEvent::ToolCalls(calls));
        }
        self.contract.validate_end(self.count)?;
        Ok(events)
    }

    fn drain(&mut self) -> Result<Vec<SieveEvent>, ProxyError> {
        let mut events = Vec::new();
        loop {
            if self.buffer.is_empty() {
                self.capturing = false;
                break;
            }
            if !self.capturing {
                if let Some((start, _)) = find_next_tool_start(&self.buffer, 0) {
                    if start > 0 {
                        let prefix = self.buffer[..start].to_string();
                        self.buffer.drain(..start);
                        events.push(SieveEvent::Text(prefix));
                    }
                    self.capturing = true;
                    continue;
                }
                let safe = safe_flush_boundary(&self.buffer);
                if safe > 0 {
                    let prefix = self.buffer[..safe].to_string();
                    self.buffer.drain(..safe);
                    events.push(SieveEvent::Text(prefix));
                }
                break;
            }
            // Capturing a tool block: wait until the full batch closes (skipping CDATA).
            let Some(span) = find_tool_block_span(&self.buffer, 0) else {
                break;
            };
            let block = self.buffer[span.start..span.end].to_string();
            self.buffer.drain(..span.end);
            self.capturing = false;
            let (cleaned, calls) = parse_tool_calls(&block, &self.contract)?;
            if !cleaned.is_empty() {
                events.push(SieveEvent::Text(cleaned));
            }
            if !calls.is_empty() {
                self.contract.validate_batch(&calls, self.count)?;
                self.count += calls.len();
                events.push(SieveEvent::ToolCalls(calls));
            }
        }
        Ok(events)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn sieve_streams_prose_and_captures_char_by_char_dsml_with_repeated_pipes() {
        let contract = DeepSeekToolContract {
            nonce: "n1".to_string(),
            allowed_names: BTreeSet::from(["read_file".to_string()]),
            ..Default::default()
        };
        let mut sieve = StreamSieve::new(contract);
        let payload = concat!(
            "Checking now. ",
            "<||DSML||tool_calls nonce=\"n1\">",
            "<|DSML|invoke name=\"read_file\">",
            "<|DSML|parameter name=\"path\" string=\"true\"><![CDATA[a</|DSML|tool_calls>b]]></|DSML|parameter>",
            "</|DSML|invoke>",
            "</||DSML||tool_calls>",
            " Done!"
        );
        let mut text_out = String::new();
        let mut calls_out = Vec::new();
        let mut saw_early_text = false;
        for ch in payload.chars() {
            let mut buf = [0u8; 4];
            let s = ch.encode_utf8(&mut buf);
            for event in sieve.feed(s).unwrap() {
                match event {
                    SieveEvent::Text(t) => {
                        text_out.push_str(&t);
                        if calls_out.is_empty() && text_out.contains("Checking") {
                            saw_early_text = true;
                        }
                    }
                    SieveEvent::ToolCalls(calls) => calls_out.extend(calls),
                }
            }
        }
        for event in sieve.flush().unwrap() {
            match event {
                SieveEvent::Text(t) => text_out.push_str(&t),
                SieveEvent::ToolCalls(calls) => calls_out.extend(calls),
            }
        }
        assert!(
            saw_early_text,
            "prose must stream before tool block arrives"
        );
        assert_eq!(text_out, "Checking now.  Done!");
        assert_eq!(calls_out.len(), 1);
        assert_eq!(calls_out[0].name, "read_file");
        assert_eq!(calls_out[0].arguments["path"], "a</|DSML|tool_calls>b");
    }

    #[test]
    fn sieve_rejects_unclosed_tool_block_on_flush() {
        let contract = DeepSeekToolContract {
            nonce: "n1".to_string(),
            allowed_names: BTreeSet::from(["read_file".to_string()]),
            ..Default::default()
        };
        let mut sieve = StreamSieve::new(contract);
        sieve
            .feed("<|DSML|tool_calls nonce=\"n1\"><|DSML|invoke name=\"read_file\">")
            .unwrap();
        assert!(sieve.flush().is_err());
    }
}
