use std::io;
use std::path::Path;
use std::process::Command;

use crate::config::Config;
use crate::util;

pub struct VadResult {
    pub detected: Option<u32>,
    pub segments: Vec<(f64, f64)>,
}

/// Run Silero VAD only as a gate: 0 speech segments means "drop this take".
/// Never pass --vad to the transcription request, it destroys punctuation.
pub fn has_speech(cfg: &Config, wav: &Path) -> io::Result<bool> {
    if !cfg.vad_model.exists() {
        util::log(&format!(
            "VAD model missing at {}, gate disabled",
            cfg.vad_model.display()
        ));
        return Ok(true);
    }

    let result = analyze(cfg, wav)?;
    if let Some(count) = result.detected {
        return Ok(count > 0);
    }

    // Unparsable output: be permissive rather than silently dropping speech.
    util::log("VAD output not understood, gate disabled for this take");
    Ok(true)
}

/// Speech segments in seconds, used by streaming mode.
pub fn speech_segments(cfg: &Config, wav: &Path) -> io::Result<Vec<(f64, f64)>> {
    if !cfg.vad_model.exists() {
        return Ok(Vec::new());
    }
    Ok(analyze(cfg, wav)?.segments)
}

fn analyze(cfg: &Config, wav: &Path) -> io::Result<VadResult> {
    let output = Command::new("whisper-vad-speech-segments")
        .arg("-vm")
        .arg(&cfg.vad_model)
        .arg("-vsd")
        .arg(cfg.vad_silence_ms.to_string())
        .arg("-f")
        .arg(wav)
        .output()?;

    let text = String::from_utf8_lossy(&output.stdout);
    Ok(parse_output(&text))
}

fn parse_output(text: &str) -> VadResult {
    let mut detected = None;
    let mut segments = Vec::new();

    for line in text.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("Detected ") {
            if let Some(count) = rest.split_whitespace().next() {
                if let Ok(value) = count.parse::<u32>() {
                    detected = Some(value);
                }
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("Speech segment ") {
            if let Some((_, values)) = rest.split_once(':') {
                let mut parts = values.split(',');
                let start = parse_centiseconds(parts.next());
                let end = parse_centiseconds(parts.next());
                if let (Some(start), Some(end)) = (start, end) {
                    segments.push((start, end));
                }
            }
        }
    }

    VadResult { detected, segments }
}

fn parse_centiseconds(part: Option<&str>) -> Option<f64> {
    let part = part?;
    let value = part.split('=').nth(1)?.trim();
    let centiseconds = value.parse::<f64>().ok()?;
    Some(centiseconds / 100.0)
}

#[cfg(test)]
mod tests {
    use super::parse_output;

    #[test]
    fn parses_segments() {
        let text = "\
Detected 2 speech segments:
Speech segment 0: start = 163.00, end = 569.00
Speech segment 1: start = 815.00, end = 1065.00
";
        let result = parse_output(text);
        assert_eq!(result.detected, Some(2));
        assert_eq!(result.segments, vec![(1.63, 5.69), (8.15, 10.65)]);
    }

    #[test]
    fn parses_empty_output() {
        let result = parse_output("Detected 0 speech segments:\n");
        assert_eq!(result.detected, Some(0));
        assert!(result.segments.is_empty());
    }
}
