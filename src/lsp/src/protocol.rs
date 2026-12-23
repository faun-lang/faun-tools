//! JSON-RPC messages, each after a header with its length.

use std::io::{self, BufRead, Read, Write};

use serde_json::{Value, json};

/// The request is not one this server knows.
pub(crate) const METHOD_NOT_FOUND: i64 = -32601;
pub(crate) const INVALID_REQUEST: i64 = -32600;
pub(crate) const INTERNAL_ERROR: i64 = -32603;
pub(crate) const NOT_INITIALIZED: i64 = -32002;
/// The client withdrew the request.
pub(crate) const CANCELLED: i64 = -32800;
/// The request is well formed, and it cannot be done.
pub(crate) const REQUEST_FAILED: i64 = -32803;

/// No message is this long, so a header that says so is not one.
const LONGEST: usize = 1 << 30;

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Failure {
    pub(crate) code: i64,
    pub(crate) message: String,
}

impl Failure {
    pub(crate) fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

/// Reads one message: None at the end of the input. A message that is not
/// JSON is null.
pub(crate) fn read(input: &mut impl BufRead) -> io::Result<Option<Value>> {
    let mut length = None;
    loop {
        let mut line = Vec::new();
        if input.read_until(b'\n', &mut line)? == 0 {
            return Ok(None);
        }
        let line = String::from_utf8_lossy(&line);
        let line = line.trim();
        if line.is_empty() {
            if length.is_some() {
                break;
            }
            continue;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().ok().filter(|&length| length < LONGEST);
        }
    }
    let length = length.unwrap_or_default();
    let mut body = Vec::new();
    let limit = u64::try_from(length).unwrap_or(u64::MAX);
    if input.take(limit).read_to_end(&mut body)? < length {
        return Ok(None);
    }
    Ok(Some(serde_json::from_slice(&body).unwrap_or(Value::Null)))
}

pub(crate) fn write(output: &mut impl Write, message: &Value) -> io::Result<()> {
    let body = message.to_string();
    write!(output, "Content-Length: {}\r\n\r\n{body}", body.len())?;
    output.flush()
}

pub(crate) fn response(id: &Value, result: Result<Value, Failure>) -> Value {
    match result {
        Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
        Err(Failure { code, message }) => {
            json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
        }
    }
}

pub(crate) fn notification(method: &str, parameters: &Value) -> Value {
    json!({ "jsonrpc": "2.0", "method": method, "params": parameters })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_are_read_one_after_another() {
        let mut written = Vec::new();
        write(&mut written, &json!({ "text": "é" })).unwrap();
        written.extend(b"content-length: 3\r\nContent-Type: x\r\n\r\n{,}");
        written.extend(b"Content-Length: 50\r\n\r\ncut");
        let mut input = &written[..];
        assert_eq!(read(&mut input).unwrap(), Some(json!({ "text": "é" })));
        assert_eq!(read(&mut input).unwrap(), Some(Value::Null));
        assert_eq!(read(&mut input).unwrap(), None);
    }
}
