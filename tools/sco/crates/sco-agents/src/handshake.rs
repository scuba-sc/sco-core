// SPDX-License-Identifier: GPL-3.0-only

use sco_pyjson::Value;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use crate::Result;

const INITIALIZE: &[u8] = b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2025-11-25\",\"capabilities\":{},\"clientInfo\":{\"name\":\"sco-doctor\",\"version\":\"1\"}}}\n";
const LIST: &[u8] = b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\",\"params\":{}}\n";
const INVALID: &str = "invalid JSON-RPC response";
const PIPE: &str = "handshake pipe failed";
// The discovery server's wire limit includes the terminating LF.
const RESPONSE_LIMIT: usize = 4 * 1024 * 1024;

struct Session(Child);

impl Session {
    fn wait_for_exit(mut self, deadline: Instant) -> Result<()> {
        loop {
            if let Some(status) = self
                .0
                .try_wait()
                .map_err(|_| "could not obtain command exit status")?
            {
                return if status.success() {
                    Ok(())
                } else {
                    Err("configured command exited unsuccessfully")
                };
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err("configured command did not exit by the handshake deadline and had to be killed");
            }
            thread::sleep(remaining.min(Duration::from_millis(5)));
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // try_wait caches a reaped child's status. Only kill a still-running child.
        if matches!(self.0.try_wait(), Ok(Some(_))) {
            return;
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub(super) fn tools(command: &Path, args: &[&str]) -> Result<Vec<String>> {
    let deadline = Instant::now() + Duration::from_secs(10);
    let child = Command::new(command)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "could not start configured command")?;
    let mut child = Session(child);
    let input = child.0.stdin.take().ok_or(PIPE)?;
    let output = child.0.stdout.take().ok_or(PIPE)?;
    let (tx, rx) = mpsc::channel();
    // Both directions use the worker; even a stalled write cannot block the timer.
    // Do not join a pipe reader on timeout: a descendant may have inherited stdout.
    let _worker = thread::Builder::new()
        .name("sco-handshake".into())
        .spawn(move || {
            let _ = tx.send(exchange(BufReader::new(output), input));
        })
        .map_err(|_| "could not start handshake worker")?;
    let names = rx
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .map_err(|e| match e {
            mpsc::RecvTimeoutError::Timeout => "handshake timed out while waiting for a reply",
            mpsc::RecvTimeoutError::Disconnected => "handshake worker stopped",
        })??;
    child.wait_for_exit(deadline)?;
    Ok(names)
}

fn reply(reader: &mut impl BufRead, line: &mut Vec<u8>, id: u64) -> Result<Value> {
    loop {
        line.clear();
        let n = reader
            .by_ref()
            .take(RESPONSE_LIMIT as u64 + 1)
            .read_until(b'\n', line)
            .map_err(|_| PIPE)?;
        if n == 0 {
            return Err("command closed the handshake pipe");
        }
        if n > RESPONSE_LIMIT {
            return Err("handshake response exceeds server frame size");
        }
        if line.last() != Some(&b'\n') {
            return Err("handshake response ended without LF");
        }
        let mut frame = sco_pyjson::loads(line).map_err(|_| INVALID)?;
        if frame.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            return Err(INVALID);
        }
        if frame.get("id").is_none() && frame.get("method").and_then(Value::as_str).is_some() {
            continue;
        }
        if frame.get("id").and_then(Value::as_u64) != Some(id) || frame.get("method").is_some() {
            return Err(INVALID);
        }
        if frame.get("error").is_some() {
            return Err("command returned a JSON-RPC error");
        }
        return frame
            .get_mut("result")
            .filter(|r| r.is_object())
            .map(Value::take)
            .ok_or(INVALID);
    }
}

fn exchange(mut reader: impl BufRead, mut writer: impl Write) -> Result<Vec<String>> {
    let mut line = Vec::new();
    writer
        .write_all(INITIALIZE)
        .and_then(|()| writer.flush())
        .map_err(|_| PIPE)?;
    let init = reply(&mut reader, &mut line, 1)?;
    if init.get("protocolVersion").and_then(Value::as_str) != Some("2025-11-25") {
        return Err("command did not negotiate the requested MCP version");
    }
    writer
        .write_all(LIST)
        .and_then(|()| writer.flush())
        .map_err(|_| PIPE)?;
    let mut listing = reply(&mut reader, &mut line, 2)?;
    // Deliver EOF before reporting the exchange to the child-process supervisor.
    drop(writer);
    let tools = listing
        .get_mut("tools")
        .and_then(Value::as_array_mut)
        .ok_or(INVALID)?;
    tools
        .iter_mut()
        .map(|tool| match tool.get_mut("name").map(Value::take) {
            Some(Value::String(name)) => Ok(name),
            _ => Err(INVALID),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_exchange_correlates_replies_and_preserves_tool_order() -> Result<()> {
        let replies = concat!(
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"protocolVersion\":\"2025-11-25\"}}\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/message\",\"params\":{}}\r\n",
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"tools\":[{\"name\":\"second\"},{\"name\":\"first\"}]}}\n"
        );
        let mut sent = Vec::new();
        assert_eq!(
            exchange(replies.as_bytes(), &mut sent)?,
            ["second", "first"]
        );
        let frames: std::result::Result<Vec<_>, _> = sent
            .split(|b| *b == b'\n')
            .filter(|l| !l.is_empty())
            .map(sco_pyjson::loads)
            .collect();
        let frames = frames.map_err(|_| INVALID)?;
        assert_eq!(frames[0]["params"]["protocolVersion"], "2025-11-25");
        assert_eq!(frames[1]["method"], "notifications/initialized");
        assert!(frames[1].get("id").is_none());
        assert_eq!(frames[2]["method"], "tools/list");
        Ok(())
    }

    #[test]
    fn rejects_mismatched_ids_and_does_not_relay_peer_errors() {
        let frame = b"{\"jsonrpc\":\"2.0\",\"id\":9,\"result\":{}}\n";
        assert_eq!(exchange(&frame[..], Vec::new()), Err(INVALID));
        let frame = b"{\"jsonrpc\":\"2.0\",\"id\":1,\"error\":{\"code\":-1,\"message\":\"private@example.com\"}}\n";
        assert_eq!(
            exchange(&frame[..], Vec::new()),
            Err("command returned a JSON-RPC error")
        );
    }

    #[test]
    fn eof_is_not_a_frame_delimiter() {
        let complete =
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"protocolVersion\":\"2025-11-25\"}}";
        let listing = "{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"tools\":[]}}";
        for replies in [
            complete.to_owned(),
            format!("{complete}\n{listing}"),
            format!("{complete}\n{listing}\r"),
        ] {
            assert_eq!(
                exchange(replies.as_bytes(), Vec::new()),
                Err("handshake response ended without LF")
            );
        }
    }

    // A real pipe peer, using the workspace's Python interpreter only in tests.
    fn python() -> &'static Path {
        Path::new(if cfg!(windows) { "python" } else { "python3" })
    }

    #[test]
    fn valid_tool_list_requires_a_clean_exit_after_stdin_closes() -> Result<()> {
        let peer = r#"import sys
s = sys.stdin.buffer
if not s.readline(): sys.exit(90)
print('{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-11-25"}}', flush=True)
if not s.readline() or not s.readline(): sys.exit(91)
print('{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"example"}]}}', flush=True)
if s.read(1): sys.exit(92)
sys.exit(int(sys.argv[1]))
"#;
        assert_eq!(
            tools(python(), &["-I", "-S", "-c", peer, "0"])?,
            ["example"]
        );
        assert_eq!(
            tools(python(), &["-I", "-S", "-c", peer, "7"]),
            Err("configured command exited unsuccessfully")
        );
        Ok(())
    }

    #[test]
    fn a_child_still_running_at_the_exit_deadline_is_a_failure() -> Result<()> {
        let child = Command::new(python())
            .args(["-I", "-S", "-c", "import sys; sys.stdin.buffer.read()"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| "could not start fixture")?;
        // Its stdin remains open, so it cannot exit normally before the deadline.
        assert_eq!(
            Session(child).wait_for_exit(Instant::now()),
            Err("configured command did not exit by the handshake deadline and had to be killed")
        );
        Ok(())
    }
}
