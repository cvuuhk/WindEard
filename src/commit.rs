use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use crate::config::Config;

pub enum Delivery {
    Plugin,
    Failed(String),
}

/// Ask the plugin to remember the currently focused fcitx input context.
/// The daemon refuses to start recording if this fails.
pub fn arm(cfg: &Config) -> Result<(), String> {
    match send_command(cfg, "START\n")? {
        reply if reply == "OK" => Ok(()),
        reply => Err(reply),
    }
}

/// Clear the armed context after a take was dropped or committed.
pub fn disarm(cfg: &Config) {
    let _ = send_command(cfg, "DISARM\n");
}

/// Deliver text to the fcitx5 addon. There is deliberately no clipboard
/// fallback: if the plugin is gone, the caller drops the text and reports it.
pub fn deliver(cfg: &Config, text: &str) -> Delivery {
    let payload = text.replace('\n', " ").replace('\r', " ");
    match send_command(cfg, &format!("COMMIT {payload}\n")) {
        Ok(reply) if reply == "OK" => Delivery::Plugin,
        Ok(reply) => Delivery::Failed(reply),
        Err(err) => Delivery::Failed(err),
    }
}

pub fn probe(cfg: &Config) -> Result<String, String> {
    send_command(cfg, "PROBE\n")
}

/// Arm the current input context, deliver, then clear the armed state.
pub fn deliver_armed(cfg: &Config, text: &str) -> Result<Delivery, String> {
    arm(cfg)?;
    let outcome = deliver(cfg, text);
    disarm(cfg);
    Ok(outcome)
}

fn send_command(cfg: &Config, line: &str) -> Result<String, String> {
    let mut stream = UnixStream::connect(&cfg.plugin_socket)
        .map_err(|e| format!("plugin socket: {e}"))?;
    stream
        .set_write_timeout(Some(Duration::from_millis(500)))
        .ok();
    stream
        .set_read_timeout(Some(Duration::from_millis(cfg.commit_timeout_ms)))
        .ok();

    stream
        .write_all(line.as_bytes())
        .map_err(|e| format!("write: {e}"))?;

    let mut reply = String::new();
    BufReader::new(stream)
        .read_line(&mut reply)
        .map_err(|e| format!("read: {e}"))?;
    Ok(reply.trim().to_string())
}
