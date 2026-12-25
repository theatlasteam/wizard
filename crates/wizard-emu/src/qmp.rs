//! Pure-Rust QMP (QEMU Machine Protocol) TCP and Unix socket client.

use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use crate::qemu::EmuError;

enum QmpStream {
    Tcp(TcpStream),
    #[cfg(unix)]
    Unix(std::os::unix::net::UnixStream),
}

impl QmpStream {
    fn try_clone(&self) -> io::Result<Self> {
        match self {
            Self::Tcp(stream) => stream.try_clone().map(Self::Tcp),
            #[cfg(unix)]
            Self::Unix(stream) => stream.try_clone().map(Self::Unix),
        }
    }

    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        match self {
            Self::Tcp(stream) => stream.set_read_timeout(timeout),
            #[cfg(unix)]
            Self::Unix(stream) => stream.set_read_timeout(timeout),
        }
    }

    fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        match self {
            Self::Tcp(stream) => stream.set_write_timeout(timeout),
            #[cfg(unix)]
            Self::Unix(stream) => stream.set_write_timeout(timeout),
        }
    }
}

impl Read for QmpStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Tcp(stream) => stream.read(buf),
            #[cfg(unix)]
            Self::Unix(stream) => stream.read(buf),
        }
    }
}

impl Write for QmpStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Self::Tcp(stream) => stream.write(buf),
            #[cfg(unix)]
            Self::Unix(stream) => stream.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Tcp(stream) => stream.flush(),
            #[cfg(unix)]
            Self::Unix(stream) => stream.flush(),
        }
    }
}

struct QmpConn {
    reader: BufReader<QmpStream>,
    writer: QmpStream,
}

/// Thread-safe client for QEMU's JSON-based Machine Protocol (`-qmp`).
pub struct QmpClient {
    conn: Mutex<QmpConn>,
    port: u16,
}

impl QmpClient {
    /// Connects to a QMP TCP server on `127.0.0.1:<port>` and negotiates capabilities.
    pub fn connect(port: u16, connect_timeout: Duration) -> Result<Self, EmuError> {
        let addr = format!("127.0.0.1:{port}");
        let stream = connect_with_retry(&addr, port, connect_timeout)?;
        let _ = stream.set_nodelay(true);
        Self::from_stream(QmpStream::Tcp(stream), port)
    }

    /// Connects to a QMP Unix domain socket at `path` and negotiates capabilities.
    #[cfg(unix)]
    pub fn connect_unix(path: &Path, connect_timeout: Duration) -> Result<Self, EmuError> {
        let stream = connect_unix_with_retry(path, connect_timeout)?;
        Self::from_stream(QmpStream::Unix(stream), 0)
    }

    fn from_stream(stream: QmpStream, port: u16) -> Result<Self, EmuError> {
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .map_err(EmuError::Io)?;
        stream
            .set_write_timeout(Some(Duration::from_secs(5)))
            .map_err(EmuError::Io)?;

        let reader_stream = stream.try_clone().map_err(EmuError::Io)?;
        let mut conn = QmpConn {
            reader: BufReader::new(reader_stream),
            writer: stream,
        };

        // Read initial QMP greeting object.
        let greeting = read_json_line(&mut conn.reader)?;
        if greeting.get("QMP").is_none() {
            return Err(EmuError::QmpError(format!(
                "unexpected QMP greeting: {greeting:?}"
            )));
        }

        // Negotiate capabilities to enter command mode.
        let _ = execute_on_conn(&mut conn, "{\"execute\":\"qmp_capabilities\"}\r\n")?;

        Ok(Self {
            conn: Mutex::new(conn),
            port,
        })
    }

    /// Returns the TCP port this QMP client is connected to.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Executes `query-status` and returns the VM runstate string (e.g., `"running"`).
    pub fn query_status(&self) -> Result<String, EmuError> {
        let ret = self.execute("{\"execute\":\"query-status\"}\r\n")?;
        ret.get("status")
            .and_then(JsonValue::as_str)
            .map(ToOwned::to_owned)
            .ok_or_else(|| {
                EmuError::QmpError(format!("missing `status` field in query-status: {ret:?}"))
            })
    }

    /// Issues `system_reset` to hard-reset the virtual machine.
    pub fn system_reset(&self) -> Result<(), EmuError> {
        let _ = self.execute("{\"execute\":\"system_reset\"}\r\n")?;
        Ok(())
    }

    /// Issues `system_powerdown` (ACPI/PSCI power button event).
    pub fn system_powerdown(&self) -> Result<(), EmuError> {
        let _ = self.execute("{\"execute\":\"system_powerdown\"}\r\n")?;
        Ok(())
    }

    /// Sends a simultaneous key combination using QEMU `qcode` names (e.g., `&["ctrl", "c"]`).
    pub fn send_key(&self, keys: &[&str]) -> Result<(), EmuError> {
        let mut key_items = Vec::with_capacity(keys.len());
        for &key in keys {
            key_items.push(format!(
                "{{\"type\":\"qcode\",\"data\":{}}}",
                json_escape_string(key)
            ));
        }
        let cmd = format!(
            "{{\"execute\":\"send-key\",\"arguments\":{{\"keys\":[{}]}}}}\r\n",
            key_items.join(",")
        );
        let _ = self.execute(&cmd)?;
        Ok(())
    }

    /// Sends an absolute touch/pointer event via QMP `input-send-event`.
    ///
    /// Coordinates are clamped to QEMU's `0..=0x7FFF` (`32767`) absolute range.
    pub fn input_send_touch(
        &self,
        abs_x: u16,
        abs_y: u16,
        down: bool,
        prev_down: bool,
    ) -> Result<(), EmuError> {
        const MAX_ABS: u16 = 0x7FFF;
        let x = abs_x.min(MAX_ABS);
        let y = abs_y.min(MAX_ABS);

        let cmd = match (down, prev_down) {
            (false, false) => return Ok(()),
            (false, true) => {
                "{\"execute\":\"input-send-event\",\"arguments\":{\"events\":[\
                 {\"type\":\"btn\",\"data\":{\"down\":false,\"button\":\"left\"}}\
                 ]}}\r\n"
                    .to_string()
            }
            (true, false) => {
                // Reset button state before moving and pressing to match goldfish_evdev_put_mouse.
                format!(
                    "{{\"execute\":\"input-send-event\",\"arguments\":{{\"events\":[\
                     {{\"type\":\"btn\",\"data\":{{\"down\":false,\"button\":\"left\"}}}},\
                     {{\"type\":\"abs\",\"data\":{{\"axis\":\"x\",\"value\":{x}}}}},\
                     {{\"type\":\"abs\",\"data\":{{\"axis\":\"y\",\"value\":{y}}}}},\
                     {{\"type\":\"btn\",\"data\":{{\"down\":true,\"button\":\"left\"}}}}\
                     ]}}}}\r\n"
                )
            }
            (true, true) => format!(
                "{{\"execute\":\"input-send-event\",\"arguments\":{{\"events\":[\
                 {{\"type\":\"abs\",\"data\":{{\"axis\":\"x\",\"value\":{x}}}}},\
                 {{\"type\":\"abs\",\"data\":{{\"axis\":\"y\",\"value\":{y}}}}}\
                 ]}}}}\r\n"
            ),
        };
        let _ = self.execute(&cmd)?;
        Ok(())
    }

    /// Sends a key press or release via QMP `input-send-event` using a Linux evdev key code.
    pub fn input_send_key_number(&self, linux_evdev: i32, down: bool) -> Result<(), EmuError> {
        if linux_evdev <= 0 {
            return Ok(());
        }
        let cmd = format!(
            "{{\"execute\":\"input-send-event\",\"arguments\":{{\"events\":[\
             {{\"type\":\"key\",\"data\":{{\"down\":{down},\"key\":{{\"type\":\"number\",\"data\":{linux_evdev}}}}}}}\
             ]}}}}\r\n"
        );
        let _ = self.execute(&cmd)?;
        Ok(())
    }

    /// Captures QEMU's current display output directly to `path` as a PPM image.
    pub fn screendump(&self, path: &Path) -> Result<(), EmuError> {
        let escaped = json_escape_string(&path.to_string_lossy());
        let cmd = format!(
            "{{\"execute\":\"screendump\",\"arguments\":{{\"filename\":{escaped}}}}}\r\n"
        );
        let _ = self.execute(&cmd)?;
        Ok(())
    }

    /// Requests QEMU to exit cleanly via `quit`.
    pub fn quit(&self) -> Result<(), EmuError> {
        let mut conn = self
            .conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        conn.writer
            .write_all(b"{\"execute\":\"quit\"}\r\n")
            .map_err(|e| EmuError::QmpError(format!("failed to send quit: {e}")))?;
        let _ = conn.writer.flush();

        // QEMU may close the socket immediately after acknowledging quit.
        match wait_for_response(&mut conn.reader) {
            Ok(_) => Ok(()),
            Err(EmuError::QmpError(msg)) if msg.contains("closed connection") => Ok(()),
            Err(e) => Err(e),
        }
    }

    fn execute(&self, raw_cmd: &str) -> Result<JsonValue, EmuError> {
        let mut conn = self
            .conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        execute_on_conn(&mut conn, raw_cmd)
    }
}

fn connect_with_retry(addr: &str, port: u16, timeout: Duration) -> Result<TcpStream, EmuError> {
    let deadline = Instant::now() + timeout;
    loop {
        match TcpStream::connect(addr) {
            Ok(stream) => return Ok(stream),
            Err(_) => {
                if Instant::now() >= deadline {
                    return Err(EmuError::ConnectionTimeout {
                        service: "QMP",
                        port,
                    });
                }
                thread::sleep(Duration::from_millis(50));
            }
        }
    }
}

#[cfg(unix)]
fn connect_unix_with_retry(
    path: &Path,
    timeout: Duration,
) -> Result<std::os::unix::net::UnixStream, EmuError> {
    let deadline = Instant::now() + timeout;
    loop {
        match std::os::unix::net::UnixStream::connect(path) {
            Ok(stream) => return Ok(stream),
            Err(err) => {
                if Instant::now() >= deadline {
                    return Err(EmuError::QmpError(format!(
                        "timed out connecting to QMP socket {}: {err}",
                        path.display()
                    )));
                }
                thread::sleep(Duration::from_millis(50));
            }
        }
    }
}

fn execute_on_conn(conn: &mut QmpConn, raw_cmd: &str) -> Result<JsonValue, EmuError> {
    conn.writer
        .write_all(raw_cmd.as_bytes())
        .map_err(|e| EmuError::QmpError(format!("write failed: {e}")))?;
    conn.writer
        .flush()
        .map_err(|e| EmuError::QmpError(format!("flush failed: {e}")))?;
    wait_for_response(&mut conn.reader)
}

fn wait_for_response(reader: &mut BufReader<QmpStream>) -> Result<JsonValue, EmuError> {
    loop {
        let val = read_json_line(reader)?;
        // Safely skip asynchronous QMP events while waiting for command response.
        if val.get("event").is_some() {
            continue;
        }
        if let Some(err) = val.get("error") {
            let class = err
                .get("class")
                .and_then(JsonValue::as_str)
                .unwrap_or("GenericError");
            let desc = err
                .get("desc")
                .and_then(JsonValue::as_str)
                .unwrap_or("unknown QMP error");
            return Err(EmuError::QmpError(format!("{class}: {desc}")));
        }
        if let Some(ret) = val.get("return") {
            return Ok(ret.clone());
        }
        return Err(EmuError::QmpError(format!(
            "unexpected QMP message: {val:?}"
        )));
    }
}

fn read_json_line(reader: &mut BufReader<QmpStream>) -> Result<JsonValue, EmuError> {
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader
            .read_line(&mut line)
            .map_err(|e| EmuError::QmpError(format!("read failed: {e}")))?;
        if n == 0 {
            return Err(EmuError::QmpError("QMP server closed connection".into()));
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        return parse_json(trimmed)
            .map_err(|e| EmuError::QmpError(format!("invalid JSON ({e}): {trimmed}")));
    }
}

fn json_escape_string(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 2);
    out.push('"');
    for ch in input.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0C}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

// ---------------------------------------------------------------------------
// Minimal pure-Rust JSON value & recursive-descent parser (zero dependencies)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum JsonValue {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<JsonValue>),
    Object(BTreeMap<String, JsonValue>),
}

impl JsonValue {
    pub(crate) fn get(&self, key: &str) -> Option<&JsonValue> {
        match self {
            JsonValue::Object(map) => map.get(key),
            _ => None,
        }
    }

    pub(crate) fn as_str(&self) -> Option<&str> {
        match self {
            JsonValue::String(s) => Some(s.as_str()),
            _ => None,
        }
    }
}

pub(crate) fn parse_json(input: &str) -> Result<JsonValue, String> {
    let mut parser = JsonParser::new(input);
    let value = parser.parse_value()?;
    parser.skip_ws();
    if !parser.is_eof() {
        return Err(format!("trailing bytes at offset {}", parser.pos));
    }
    Ok(value)
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            bytes: input.as_bytes(),
            pos: 0,
        }
    }

    fn is_eof(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn next_byte(&mut self) -> Option<u8> {
        let b = self.peek()?;
        self.pos += 1;
        Some(b)
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.peek() {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn parse_value(&mut self) -> Result<JsonValue, String> {
        self.skip_ws();
        match self.peek() {
            Some(b'{') => self.parse_object(),
            Some(b'[') => self.parse_array(),
            Some(b'"') => self.parse_string().map(JsonValue::String),
            Some(b't') => self.expect_literal(b"true", JsonValue::Bool(true)),
            Some(b'f') => self.expect_literal(b"false", JsonValue::Bool(false)),
            Some(b'n') => self.expect_literal(b"null", JsonValue::Null),
            Some(b'-' | b'0'..=b'9') => self.parse_number(),
            Some(b) => Err(format!("unexpected byte '{}' at {}", b as char, self.pos)),
            None => Err("unexpected EOF".into()),
        }
    }

    fn expect_literal(&mut self, lit: &[u8], val: JsonValue) -> Result<JsonValue, String> {
        if self.bytes[self.pos..].starts_with(lit) {
            self.pos += lit.len();
            Ok(val)
        } else {
            Err(format!("invalid literal at offset {}", self.pos))
        }
    }

    fn parse_object(&mut self) -> Result<JsonValue, String> {
        self.next_byte(); // '{'
        let mut map = BTreeMap::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(JsonValue::Object(map));
        }
        loop {
            self.skip_ws();
            if self.peek() != Some(b'"') {
                return Err(format!("expected string key at {}", self.pos));
            }
            let key = self.parse_string()?;
            self.skip_ws();
            if self.next_byte() != Some(b':') {
                return Err(format!("expected ':' at {}", self.pos));
            }
            let val = self.parse_value()?;
            map.insert(key, val);
            self.skip_ws();
            match self.next_byte() {
                Some(b',') => continue,
                Some(b'}') => return Ok(JsonValue::Object(map)),
                _ => return Err(format!("expected ',' or '}}' at {}", self.pos)),
            }
        }
    }

    fn parse_array(&mut self) -> Result<JsonValue, String> {
        self.next_byte(); // '['
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(JsonValue::Array(items));
        }
        loop {
            let val = self.parse_value()?;
            items.push(val);
            self.skip_ws();
            match self.next_byte() {
                Some(b',') => continue,
                Some(b']') => return Ok(JsonValue::Array(items)),
                _ => return Err(format!("expected ',' or ']' at {}", self.pos)),
            }
        }
    }

    fn parse_string(&mut self) -> Result<String, String> {
        if self.next_byte() != Some(b'"') {
            return Err(format!("expected '\"' at {}", self.pos));
        }
        let mut out = String::new();
        while let Some(b) = self.next_byte() {
            match b {
                b'"' => return Ok(out),
                b'\\' => match self.next_byte() {
                    Some(b'"') => out.push('"'),
                    Some(b'\\') => out.push('\\'),
                    Some(b'/') => out.push('/'),
                    Some(b'b') => out.push('\u{08}'),
                    Some(b'f') => out.push('\u{0C}'),
                    Some(b'n') => out.push('\n'),
                    Some(b'r') => out.push('\r'),
                    Some(b't') => out.push('\t'),
                    Some(b'u') => {
                        let code = self.parse_hex4()?;
                        if (0xD800..=0xDBFF).contains(&code) {
                            // UTF-16 surrogate pair
                            if self.next_byte() != Some(b'\\') || self.next_byte() != Some(b'u') {
                                return Err("missing low surrogate".into());
                            }
                            let low = self.parse_hex4()?;
                            if !(0xDC00..=0xDFFF).contains(&low) {
                                return Err("invalid low surrogate".into());
                            }
                            let combined = 0x10000
                                + (((code as u32 - 0xD800) << 10) | (low as u32 - 0xDC00));
                            let ch = char::from_u32(combined)
                                .ok_or_else(|| "invalid unicode scalar".to_string())?;
                            out.push(ch);
                        } else {
                            let ch = char::from_u32(code as u32)
                                .ok_or_else(|| "invalid unicode escape".to_string())?;
                            out.push(ch);
                        }
                    }
                    _ => return Err(format!("invalid escape at {}", self.pos)),
                },
                0..=0x1F => return Err(format!("unescaped control byte at {}", self.pos)),
                _ => {
                    // Preserve full UTF-8 multibyte sequence starting at `b`.
                    let start = self.pos - 1;
                    let mut end = self.pos;
                    while end < self.bytes.len() && (self.bytes[end] & 0xC0) == 0x80 {
                        end += 1;
                    }
                    let slice = std::str::from_utf8(&self.bytes[start..end])
                        .map_err(|_| "invalid UTF-8 in JSON string".to_string())?;
                    out.push_str(slice);
                    self.pos = end;
                }
            }
        }
        Err("unterminated string".into())
    }

    fn parse_hex4(&mut self) -> Result<u16, String> {
        if self.pos + 4 > self.bytes.len() {
            return Err("truncated \\u escape".into());
        }
        let s = std::str::from_utf8(&self.bytes[self.pos..self.pos + 4])
            .map_err(|_| "invalid hex escape".to_string())?;
        self.pos += 4;
        u16::from_str_radix(s, 16).map_err(|_| format!("invalid hex escape: {s}"))
    }

    fn parse_number(&mut self) -> Result<JsonValue, String> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.pos += 1;
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        let num_str = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| "invalid number".to_string())?;
        let val = num_str
            .parse::<f64>()
            .map_err(|_| format!("invalid number: {num_str}"))?;
        Ok(JsonValue::Number(val))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_qmp_objects_and_escapes() {
        let greeting = parse_json(
            r#"{"QMP": {"version": {"qemu": {"micro": 3, "minor": 1, "major": 11}}, "capabilities": ["oob"]}}"#,
        )
        .unwrap();
        assert!(greeting.get("QMP").is_some());

        let status =
            parse_json(r#"{"return": {"running": true, "singlestep": false, "status": "running"}}"#)
                .unwrap();
        assert_eq!(
            status
                .get("return")
                .and_then(|v| v.get("status"))
                .and_then(JsonValue::as_str),
            Some("running")
        );

        assert_eq!(json_escape_string("a\"b\\c\nd"), "\"a\\\"b\\\\c\\nd\"");
    }

    #[cfg(unix)]
    #[test]
    fn unix_qmp_client_supports_status_input_screendump_and_quit() {
        use std::os::unix::net::UnixListener;
        use std::path::PathBuf;
        use std::sync::atomic::{AtomicU64, Ordering};

        struct TempDirGuard(PathBuf);
        impl Drop for TempDirGuard {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        static NEXT_ID: AtomicU64 = AtomicU64::new(0);
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("wqmp-{}-{id}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let _guard = TempDirGuard(dir.clone());
        let sock_path = dir.join("q.sock");

        let listener = UnixListener::bind(&sock_path).unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            stream
                .write_all(
                    b"{\"QMP\":{\"version\":{\"qemu\":{\"major\":9,\"minor\":0,\"micro\":0}},\"capabilities\":[\"oob\"]}}\r\n",
                )
                .unwrap();
            stream.flush().unwrap();

            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut received = Vec::new();
            let mut line = String::new();
            loop {
                line.clear();
                let n = reader.read_line(&mut line).unwrap();
                if n == 0 {
                    break;
                }
                let trimmed = line.trim().to_string();
                if trimmed.is_empty() {
                    continue;
                }
                let parsed = parse_json(&trimmed).unwrap();
                let cmd = parsed.get("execute").and_then(JsonValue::as_str);
                received.push(trimmed);

                match cmd {
                    Some("query-status") => {
                        stream
                            .write_all(b"{\"return\":{\"running\":true,\"status\":\"running\"}}\r\n")
                            .unwrap();
                    }
                    Some("quit") => {
                        stream.write_all(b"{\"return\":{}}\r\n").unwrap();
                        stream.flush().unwrap();
                        break;
                    }
                    _ => {
                        stream.write_all(b"{\"return\":{}}\r\n").unwrap();
                    }
                }
                stream.flush().unwrap();
            }
            received
        });

        let client = QmpClient::connect_unix(&sock_path, Duration::from_secs(2)).unwrap();
        assert_eq!(client.port(), 0);
        assert_eq!(client.query_status().unwrap(), "running");

        // Touch: up while already up is a no-op.
        client.input_send_touch(100, 200, false, false).unwrap();
        // Touch: down from up resets button, moves with clamping, and presses.
        client.input_send_touch(40_000, 50_000, true, false).unwrap();
        // Touch: move while down clamps coordinates to 0..=0x7FFF.
        client.input_send_touch(1_234, 60_000, true, true).unwrap();
        // Touch: up from down releases left button.
        client.input_send_touch(1_234, 5_678, false, true).unwrap();

        // Key numbers: <= 0 are no-ops; positive sends numeric evdev key events.
        client.input_send_key_number(0, true).unwrap();
        client.input_send_key_number(-12, false).unwrap();
        client.input_send_key_number(116, true).unwrap();
        client.input_send_key_number(116, false).unwrap();

        // Screendump uses the same execute path over Unix socket.
        let dump_path = dir.join("screen.ppm");
        client.screendump(&dump_path).unwrap();

        client.quit().unwrap();

        let received = server.join().unwrap();
        let expected_screendump = format!(
            "{{\"execute\":\"screendump\",\"arguments\":{{\"filename\":{}}}}}",
            json_escape_string(&dump_path.to_string_lossy())
        );
        let expected = vec![
            r#"{"execute":"qmp_capabilities"}"#.to_string(),
            r#"{"execute":"query-status"}"#.to_string(),
            r#"{"execute":"input-send-event","arguments":{"events":[{"type":"btn","data":{"down":false,"button":"left"}},{"type":"abs","data":{"axis":"x","value":32767}},{"type":"abs","data":{"axis":"y","value":32767}},{"type":"btn","data":{"down":true,"button":"left"}}]}}"#.to_string(),
            r#"{"execute":"input-send-event","arguments":{"events":[{"type":"abs","data":{"axis":"x","value":1234}},{"type":"abs","data":{"axis":"y","value":32767}}]}}"#.to_string(),
            r#"{"execute":"input-send-event","arguments":{"events":[{"type":"btn","data":{"down":false,"button":"left"}}]}}"#.to_string(),
            r#"{"execute":"input-send-event","arguments":{"events":[{"type":"key","data":{"down":true,"key":{"type":"number","data":116}}}]}}"#.to_string(),
            r#"{"execute":"input-send-event","arguments":{"events":[{"type":"key","data":{"down":false,"key":{"type":"number","data":116}}}]}}"#.to_string(),
            expected_screendump,
            r#"{"execute":"quit"}"#.to_string(),
        ];
        assert_eq!(received, expected);
    }
}
