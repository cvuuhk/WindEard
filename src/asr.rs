use std::fs;
use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::Path;
use std::time::Duration;

use crate::config::Config;

/// POST a 16 kHz mono WAV to whisper-server and return its plain-text result.
pub fn transcribe(cfg: &Config, wav: &Path) -> io::Result<String> {
    if cfg.whisper_port == 0 {
        return Err(io::Error::new(
            io::ErrorKind::NotConnected,
            "whisper-server port unknown (is windEar daemon running?)",
        ));
    }
    let audio = fs::read(wav)?;
    let boundary = format!("----windEar-{}", std::process::id());
    let mut body = Vec::with_capacity(audio.len() + 2048);

    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"audio.wav\"\r\nContent-Type: audio/wav\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(&audio);
    body.extend_from_slice(b"\r\n");

    push_field(&mut body, &boundary, "language", &cfg.language);
    if !cfg.prompt.is_empty() {
        push_field(&mut body, &boundary, "prompt", &cfg.prompt);
    }
    // Plain text keeps the daemon free of a JSON dependency.
    push_field(&mut body, &boundary, "response_format", "text");

    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());

    let host = format!("{}:{}", cfg.whisper_host, cfg.whisper_port);
    let addr = host
        .to_socket_addrs()?
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "cannot resolve whisper host"))?;

    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(2))?;
    stream.set_read_timeout(Some(Duration::from_secs(30)))?;
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;

    let header = format!(
        "POST /inference HTTP/1.1\r\nHost: {host}\r\nContent-Type: multipart/form-data; boundary={boundary}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes())?;
    stream.write_all(&body)?;
    stream.flush()?;

    let mut response = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => response.extend_from_slice(&chunk[..n]),
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }

    let split = find_subslice(&response, b"\r\n\r\n")
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "malformed HTTP response"))?;
    let head = String::from_utf8_lossy(&response[..split]);
    let status = head.lines().next().unwrap_or_default();
    if !status.contains(" 200") {
        return Err(io::Error::new(
            io::ErrorKind::Other,
            format!("whisper-server returned: {status}"),
        ));
    }

    let mut content_length = None;
    for line in head.lines().skip(1) {
        if let Some((key, value)) = line.split_once(':') {
            if key.eq_ignore_ascii_case("content-length") {
                content_length = value.trim().parse::<usize>().ok();
            }
        }
    }

    let start = split + 4;
    let end = match content_length {
        Some(len) => (start + len).min(response.len()),
        None => response.len(),
    };
    Ok(String::from_utf8_lossy(&response[start..end])
        .trim()
        .to_string())
}

fn push_field(body: &mut Vec<u8>, boundary: &str, name: &str, value: &str) {
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
        )
        .as_bytes(),
    );
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}
