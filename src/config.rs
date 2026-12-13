use std::collections::HashMap;
use std::env;
use std::fs;
use std::path::PathBuf;

use crate::util;

#[derive(Debug, Clone)]
pub struct Config {
    pub whisper_host: String,
    pub whisper_port: u16,
    pub language: String,
    pub prompt: String,
    pub vad_model: PathBuf,
    pub vad_silence_ms: u64,
    pub record_device: String,
    pub record_rate: u32,
    pub max_record_secs: u64,
    pub min_record_ms: u64,
    pub runtime_dir: PathBuf,
    pub control_socket: PathBuf,
    pub plugin_socket: PathBuf,
    pub commit_timeout_ms: u64,
    pub replacements_file: PathBuf,
    pub beep: bool,
    pub cjk_spacing: bool,
    pub streaming: bool,
    pub stream_close_delay_ms: u64,
    pub stream_comma_pause_ms: u64,
    pub stream_period_pause_ms: u64,
    pub sticky_recording: bool,
}

impl Config {
    pub fn load() -> Self {
        let mut vars: HashMap<String, String> = HashMap::new();
        let cfg_home = util::config_home();

        // Single config location: windEar/config.env.
        load_env_file(&cfg_home.join("windEar/config.env"), &mut vars);

        let get = |key: &str| vars.get(key).cloned();
        let get_bool = |key: &str, default: bool| {
            get(key)
                .map(|v| matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
                .unwrap_or(default)
        };
        let get_u64 = |key: &str, default: u64| {
            get(key)
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(default)
        };

        let runtime_dir = util::runtime_home().join("windEar");
        let plugin_socket = env::var_os("WINDEAR_PLUGIN_SOCKET")
            .map(PathBuf::from)
            .or_else(|| get("WINDEAR_PLUGIN_SOCKET").map(PathBuf::from))
            .unwrap_or_else(|| runtime_dir.join("plugin.sock"));
        let control_socket = get("WINDEAR_CONTROL_SOCKET")
            .map(PathBuf::from)
            .unwrap_or_else(|| runtime_dir.join("control.sock"));

        Self {
            whisper_host: crate::server::HOST.to_string(),
            whisper_port: crate::server::read_port().unwrap_or(0),
            language: crate::server::LANGUAGE.to_string(),
            prompt: crate::server::PROMPT.to_string(),
            vad_model: get("VAD_MODEL")
                .map(PathBuf::from)
                .unwrap_or_else(|| {
                    util::home().join(".local/share/windEar/models/ggml-silero-v5.1.2.bin")
                }),
            vad_silence_ms: get_u64("VAD_SILENCE_MS", 300),
            record_device: get("RECORD_DEVICE")
                .unwrap_or_else(|| "@DEFAULT_SOURCE@".into()),
            record_rate: get("RECORD_RATE")
                .and_then(|v| v.parse().ok())
                .unwrap_or(16_000),
            max_record_secs: get_u64("MAX_RECORD_SECS", 180),
            min_record_ms: get_u64("MIN_RECORD_MS", 300),
            runtime_dir: runtime_dir.clone(),
            control_socket,
            plugin_socket,
            commit_timeout_ms: get_u64("COMMIT_TIMEOUT_MS", 800),
            replacements_file: get("REPLACEMENTS_FILE")
                .map(PathBuf::from)
                .unwrap_or_else(|| util::config_home().join("windEar/replacements.tsv")),
            beep: get_bool("BEEP", true),
            cjk_spacing: get_bool("CJK_SPACING", true),
            streaming: get_bool("STREAMING", true),
            stream_close_delay_ms: get_u64("STREAM_CLOSE_DELAY_MS", 400),
            stream_comma_pause_ms: get_u64("STREAM_COMMA_PAUSE_MS", 500),
            stream_period_pause_ms: get_u64("STREAM_PERIOD_PAUSE_MS", 1000),
            sticky_recording: get_bool("STICKY_RECORDING", true),
        }
    }
}

fn load_env_file(path: &std::path::Path, vars: &mut HashMap<String, String>) {
    let Ok(text) = fs::read_to_string(path) else {
        return;
    };
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if key.is_empty() {
            continue;
        }
        let mut value = value.trim().to_string();
        if value.len() >= 2 {
            let quoted = (value.starts_with('"') && value.ends_with('"'))
                || (value.starts_with('\'') && value.ends_with('\''));
            if quoted {
                value = value[1..value.len() - 1].to_string();
            }
        }
        vars.insert(key.to_string(), expand_home(&value));
    }
}

fn expand_home(value: &str) -> String {
    let home = util::home();
    if let Some(rest) = value.strip_prefix("$HOME") {
        return format!("{}{}", home.display(), rest);
    }
    if let Some(rest) = value.strip_prefix("~/") {
        return home.join(rest).display().to_string();
    }
    value.to_string()
}
