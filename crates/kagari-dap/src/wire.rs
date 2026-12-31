use std::io::{self, BufRead, Error, ErrorKind, Write};

use kagari_runtime::debugger::MAX_TEXT;
use serde::Deserialize;
use serde_json::{Value, from_str, json, value::RawValue};

pub(crate) const MAX_HEADER: usize = 1024;
pub(crate) const MAX_PAYLOAD: usize = 1024 * 1024;

#[derive(Deserialize)]
pub(crate) struct Request {
    pub seq: i32,
    #[serde(rename = "type")]
    kind: String,
    pub command: String,
    // Queue the original bytes, not a potentially much larger tree per slot.
    arguments: Option<Box<RawValue>>,
}

impl Request {
    pub fn take_arguments(&mut self) -> io::Result<Value> {
        match self.arguments.take() {
            Some(raw) => from_str(raw.get()).map_err(|_| invalid()),
            None => Ok(Value::Null),
        }
    }
}

fn invalid() -> io::Error {
    Error::new(ErrorKind::InvalidData, "invalid or oversized DAP frame")
}

/// Do not use read_line: even a missing delimiter must have a fixed cost.
pub(crate) fn read(input: &mut impl BufRead) -> io::Result<Option<Request>> {
    let mut header = [0; MAX_HEADER];
    let mut used = 0;
    loop {
        if used == header.len() {
            return Err(invalid());
        }
        let buf = input.fill_buf()?;
        if buf.is_empty() {
            return if used == 0 { Ok(None) } else { Err(invalid()) };
        }
        header[used] = buf[0];
        used += 1;
        input.consume(1);
        if header[..used].ends_with(b"\r\n\r\n") {
            break;
        }
    }
    let mut length = None;
    let headers = str::from_utf8(&header[..used - 4]).map_err(|_| invalid())?;
    for line in headers.split("\r\n") {
        let (name, value) = line.split_once(':').ok_or_else(invalid)?;
        if name.is_empty()
            || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            || !value.bytes().all(|b| matches!(b, b' '..=b'~' | b'\t'))
        {
            return Err(invalid());
        }
        if name.eq_ignore_ascii_case("Content-Length") {
            let n = value.trim();
            if length.is_some() || !n.bytes().all(|b| b.is_ascii_digit()) {
                return Err(invalid());
            }
            length = Some(n.parse::<usize>().map_err(|_| invalid())?);
        }
    }
    let n = length
        .filter(|n| (1..=MAX_PAYLOAD).contains(n))
        .ok_or_else(invalid)?;
    let mut bytes = vec![0; n];
    input.read_exact(&mut bytes)?;
    let text = str::from_utf8(&bytes).map_err(|_| invalid())?;
    let request: Request = from_str(text).map_err(|_| invalid())?;
    if request.kind != "request"
        || request.seq <= 0
        || request.command.is_empty()
        || request.command.len() > 128
    {
        return Err(invalid());
    }
    Ok(Some(request))
}

pub(crate) fn write(output: &mut impl Write, bytes: &[u8]) -> io::Result<()> {
    if bytes.is_empty() || bytes.len() > MAX_PAYLOAD {
        return Err(invalid());
    }
    write!(output, "Content-Length: {}\r\n\r\n", bytes.len())?;
    output.write_all(bytes)?;
    output.flush()
}

pub(crate) type Response = Result<Value, String>;

pub(crate) fn response(request: &Request, result: Response) -> Value {
    let mut value = json!({"type":"response", "request_seq":request.seq,
        "command":request.command,"success":result.is_ok()});
    match result {
        Ok(body) => value["body"] = body,
        Err(message) => value["message"] = message[..message.floor_char_boundary(4096)].into(),
    }
    value
}

pub(crate) fn event(name: &str, body: Value) -> Value {
    json!({"type":"event","event":name,"body":body})
}

pub(crate) fn id(args: &Value, key: &str) -> Result<i32, String> {
    args[key]
        .as_i64()
        .and_then(|n| i32::try_from(n).ok())
        .filter(|&n| n > 0)
        .ok_or_else(|| format!("invalid {key}"))
}

pub(crate) fn text<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args[key]
        .as_str()
        .filter(|s| s.len() <= MAX_TEXT)
        .ok_or_else(|| format!("invalid {key}"))
}

pub(crate) fn flag(args: &Value, key: &str, default: bool) -> Result<bool, String> {
    args.get(key).map_or(Ok(default), |v| {
        v.as_bool().ok_or_else(|| format!("invalid {key}"))
    })
}
