//! Pure-Rust Android Emulator Console TCP client (`127.0.0.1:<console_port>`).

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use crate::qemu::EmuError;

struct ConsoleConn {
    reader: BufReader<TcpStream>,
    writer: TcpStream,
}

/// Thread-safe TCP client for the Android Emulator Console control protocol.
pub struct EmuConsoleClient {
    conn: Mutex<ConsoleConn>,
    port: u16,
}

impl EmuConsoleClient {
    /// Connects to `127.0.0.1:<port>`, drains the greeting banner, and authenticates using
    /// `$HOME/.emulator_console_auth_token` if present.
    pub fn connect(port: u16, timeout: Duration) -> Result<Self, EmuError> {
        let addr: SocketAddr = format!("127.0.0.1:{port}")
            .parse()
            .map_err(|e| EmuError::AndroidError(format!("invalid console address: {e}")))?;

        let deadline = Instant::now() + timeout;
        let stream = loop {
            match TcpStream::connect_timeout(&addr, Duration::from_millis(500)) {
                Ok(s) => break s,
                Err(err) => {
                    if Instant::now() >= deadline {
                        return Err(EmuError::ConnectionTimeout {
                            service: "emulator console",
                            port,
                        });
                    }
                    let _ = err;
                    thread::sleep(Duration::from_millis(100));
                }
            }
        };

        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));

        let reader_stream = stream.try_clone().map_err(EmuError::Io)?;
        let mut conn = ConsoleConn {
            reader: BufReader::new(reader_stream),
            writer: stream,
        };

        // Drain initial banner ending in OK.
        let _banner = read_until_ok(&mut conn.reader)?;

        if let Some(token) = read_auth_token() {
            let cmd = format!("auth {token}\r\n");
            send_and_read_ok(&mut conn, &cmd)?;
        }

        Ok(Self {
            conn: Mutex::new(conn),
            port,
        })
    }

    /// Returns the local TCP console port this client is connected to.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Sends a touch/pointer event at absolute pixel coordinates (`x`, `y`).
    pub fn send_touch_px(&self, x: i32, y: i32, pressed: bool) -> Result<(), EmuError> {
        let cmd = format_touch_cmd(x, y, pressed);
        let _ = self.send_raw(&cmd)?;
        Ok(())
    }

    /// Sends a Linux `EV_KEY` event followed by `EV_SYN:SYN_REPORT:0`.
    pub fn send_key_event(&self, key_name: &str, down: bool) -> Result<(), EmuError> {
        let cmd = format_key_cmd(key_name, down);
        let _ = self.send_raw(&cmd)?;
        Ok(())
    }

    /// Maps an X11 keysym to an Android Linux key name and sends it if supported.
    ///
    /// Returns `Ok(true)` if mapped and dispatched, or `Ok(false)` if unmapped.
    pub fn send_x11_keysym(&self, keysym: u32, down: bool) -> Result<bool, EmuError> {
        let Some(key_name) = x11_keysym_to_evdev(keysym) else {
            return Ok(false);
        };
        self.send_key_event(key_name, down)?;
        Ok(true)
    }

    /// Sends a raw console command (appending `\r\n` if missing) and returns lines prior to `OK`.
    pub fn send_raw(&self, cmd: &str) -> Result<String, EmuError> {
        let mut conn = self
            .conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let wire = if cmd.ends_with('\n') {
            cmd.to_string()
        } else {
            format!("{cmd}\r\n")
        };
        send_and_read_ok(&mut conn, &wire)
    }

    /// Requests a clean shutdown of the emulator instance via `kill`.
    pub fn kill(&self) -> Result<(), EmuError> {
        let mut conn = self
            .conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let _ = conn.writer.write_all(b"kill\r\n");
        let _ = conn.writer.flush();
        let _ = read_until_ok(&mut conn.reader);
        Ok(())
    }
}

/// Formats an emulator console mouse/touch command.
pub fn format_touch_cmd(x: i32, y: i32, pressed: bool) -> String {
    format!("event mouse {x} {y} 0 {}\r\n", i32::from(pressed))
}

/// Formats an emulator console `EV_KEY` + `EV_SYN` command.
pub fn format_key_cmd(key_name: &str, down: bool) -> String {
    format!(
        "event send EV_KEY:{key_name}:{} EV_SYN:SYN_REPORT:0\r\n",
        i32::from(down)
    )
}

/// Maps common X11 keysyms to Linux evdev key names accepted by the Android emulator console.
pub fn x11_keysym_to_evdev(keysym: u32) -> Option<&'static str> {
    match keysym {
        0xff50 => Some("KEY_HOME"),
        0xff1b => Some("KEY_BACK"),
        0xff67 => Some("KEY_MENU"),
        0xff54 => Some("KEY_VOLUMEDOWN"),
        0xff52 => Some("KEY_VOLUMEUP"),
        0x1008ff2a => Some("KEY_POWER"),
        _ => None,
    }
}

fn read_auth_token() -> Option<String> {
    let mut candidates = Vec::new();
    if let Some(home) = std::env::var_os("HOME") {
        candidates.push(PathBuf::from(home).join(".emulator_console_auth_token"));
    }
    let fallback = PathBuf::from("/home/atlas/.emulator_console_auth_token");
    if !candidates.contains(&fallback) {
        candidates.push(fallback);
    }

    for path in candidates {
        if let Ok(content) = fs::read_to_string(path) {
            let trimmed = content.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

fn send_and_read_ok(conn: &mut ConsoleConn, cmd: &str) -> Result<String, EmuError> {
    conn.writer
        .write_all(cmd.as_bytes())
        .map_err(|e| EmuError::AndroidError(format!("console write failed: {e}")))?;
    conn.writer
        .flush()
        .map_err(|e| EmuError::AndroidError(format!("console flush failed: {e}")))?;
    read_until_ok(&mut conn.reader)
}

fn read_until_ok(reader: &mut BufReader<TcpStream>) -> Result<String, EmuError> {
    let mut collected = String::new();
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader
            .read_line(&mut line)
            .map_err(|e| EmuError::AndroidError(format!("console read failed: {e}")))?;
        if n == 0 {
            return Err(EmuError::AndroidError(
                "emulator console closed connection unexpectedly".into(),
            ));
        }
        let trimmed = line.trim();
        if trimmed == "OK" {
            return Ok(collected);
        }
        if let Some(err_msg) = trimmed.strip_prefix("KO:") {
            return Err(EmuError::AndroidError(format!(
                "emulator console error: {}",
                err_msg.trim()
            )));
        }
        collected.push_str(&line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn keysym_mapping_and_command_formatting() {
        assert_eq!(x11_keysym_to_evdev(0xff50), Some("KEY_HOME"));
        assert_eq!(x11_keysym_to_evdev(0xff1b), Some("KEY_BACK"));
        assert_eq!(x11_keysym_to_evdev(0xff67), Some("KEY_MENU"));
        assert_eq!(x11_keysym_to_evdev(0xff54), Some("KEY_VOLUMEDOWN"));
        assert_eq!(x11_keysym_to_evdev(0xff52), Some("KEY_VOLUMEUP"));
        assert_eq!(x11_keysym_to_evdev(0x1008ff2a), Some("KEY_POWER"));
        assert_eq!(x11_keysym_to_evdev(0x0041), None);

        assert_eq!(format_touch_cmd(120, 240, true), "event mouse 120 240 0 1\r\n");
        assert_eq!(format_touch_cmd(12, 34, false), "event mouse 12 34 0 0\r\n");
        assert_eq!(
            format_key_cmd("KEY_HOME", true),
            "event send EV_KEY:KEY_HOME:1 EV_SYN:SYN_REPORT:0\r\n"
        );
        assert_eq!(
            format_key_cmd("KEY_BACK", false),
            "event send EV_KEY:KEY_BACK:0 EV_SYN:SYN_REPORT:0\r\n"
        );
    }

    #[test]
    fn mock_console_handshake_input_and_kill() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock console");
        let port = listener.local_addr().unwrap().port();

        let server = thread::spawn(move || {
            let (mut sock, _) = listener.accept().expect("accept client");
            sock.write_all(b"Android Console: type 'help' for a list of commands\r\nOK\r\n")
                .unwrap();

            let mut reader = BufReader::new(sock.try_clone().unwrap());
            let mut seen = Vec::new();
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap() > 0 {
                let cmd = line.trim().to_string();
                seen.push(cmd.clone());
                sock.write_all(b"OK\r\n").unwrap();
                if cmd == "kill" {
                    break;
                }
                line.clear();
            }
            seen
        });

        let client = EmuConsoleClient::connect(port, Duration::from_secs(2)).expect("connect");
        assert_eq!(client.port(), port);
        client.send_touch_px(100, 150, true).unwrap();
        assert!(client.send_x11_keysym(0xff50, true).unwrap());
        assert!(!client.send_x11_keysym(0x0041, true).unwrap());
        client.kill().unwrap();

        let cmds = server.join().expect("server join");
        assert!(cmds.iter().any(|c| c == "event mouse 100 150 0 1"));
        assert!(
            cmds.iter()
                .any(|c| c == "event send EV_KEY:KEY_HOME:1 EV_SYN:SYN_REPORT:0")
        );
        assert_eq!(cmds.last().map(String::as_str), Some("kill"));
    }
}
