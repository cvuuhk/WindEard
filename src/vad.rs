use std::io;
use std::path::Path;
use std::process::Command;

use crate::config::Config;
use crate::util;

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

    let output = Command::new("whisper-vad-speech-segments")
        .arg("-vm")
        .arg(&cfg.vad_model)
        .arg("-f")
        .arg(wav)
        .output()?;

    let text = String::from_utf8_lossy(&output.stdout);
    for line in text.lines() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix("Detected ") else {
            continue;
        };
        if let Some(count) = rest.split_whitespace().next() {
            if let Ok(n) = count.parse::<u32>() {
                return Ok(n > 0);
            }
        }
    }

    // Unparsable output: be permissive rather than silently dropping speech.
    util::log("VAD output not understood, gate disabled for this take");
    Ok(true)
}
