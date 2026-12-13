use std::fs;

use crate::config::Config;

/// Deterministic fixes for tokens whisper mangles repeatedly.
const BUILTIN_REPLACEMENTS: &[(&str, &str)] = &[
    ("fitex5", "fcitx5"),
    ("FETX5", "fcitx5"),
    ("fixtex5", "fcitx5"),
    ("fictx5", "fcitx5"),
    ("fcitx 5", "fcitx5"),
    ("尼瑞", "niri"),
    ("尼里", "niri"),
    ("VSPR", "whisper"),
    ("威士珀", "whisper"),
];

pub fn clean(text: &str, cfg: &Config) -> String {
    let mut s = text
        .replace('\n', " ")
        .replace('\r', " ")
        .replace('\t', " ");
    s = s.trim().to_string();

    for (from, to) in replacements(cfg) {
        s = s.replace(&from, &to);
    }

    s = fullwidth_punct(&s);
    if cfg.cjk_spacing {
        s = cjk_spacing(&s);
    }
    collapse_spaces(&s)
}

fn replacements(cfg: &Config) -> Vec<(String, String)> {
    let mut list: Vec<(String, String)> = BUILTIN_REPLACEMENTS
        .iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect();

    if let Ok(text) = fs::read_to_string(&cfg.replacements_file) {
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let pair = line
                .split_once('\t')
                .or_else(|| line.split_once("=>"))
                .or_else(|| line.split_once('='));
            if let Some((from, to)) = pair {
                let from = from.trim();
                if !from.is_empty() {
                    list.push((from.to_string(), to.trim().to_string()));
                }
            }
        }
    }

    list
}

fn is_cjk(c: char) -> bool {
    matches!(
        c as u32,
        0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF
    )
}

fn is_ascii_word(c: char) -> bool {
    c.is_ascii_alphanumeric()
}

fn fullwidth_punct(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    for (i, &c) in chars.iter().enumerate() {
        let prev_cjk = i > 0 && is_cjk(chars[i - 1]);
        let next_cjk = i + 1 < chars.len() && is_cjk(chars[i + 1]);
        match c {
            ',' if prev_cjk || next_cjk => out.push('，'),
            '?' if prev_cjk || next_cjk => out.push('？'),
            '!' if prev_cjk || next_cjk => out.push('！'),
            ';' if prev_cjk || next_cjk => out.push('；'),
            // Never touch '.' blindly: it would break versions like 1.9.5.
            '.' if prev_cjk && (i + 1 == chars.len() || chars[i + 1] == ' ') => out.push('。'),
            _ => out.push(c),
        }
    }
    out
}

fn cjk_spacing(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len() + 16);
    for (i, &c) in chars.iter().enumerate() {
        if i > 0 {
            let prev = chars[i - 1];
            let boundary = (is_cjk(prev) && is_ascii_word(c))
                || (is_ascii_word(prev) && is_cjk(c));
            if boundary && !out.ends_with(' ') && !out.ends_with('\u{3000}') {
                out.push(' ');
            }
        }
        out.push(c);
    }
    out
}

fn collapse_spaces(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut previous_space = false;
    for c in s.chars() {
        if c == ' ' {
            if !previous_space {
                out.push(c);
            }
            previous_space = true;
        } else {
            out.push(c);
            previous_space = false;
        }
    }
    out.trim().to_string()
}

/// Add punctuation between independently decoded streaming segments.
pub fn ensure_boundary_punctuation(
    text: &str,
    gap_ms: u64,
    sentence_end: bool,
    cfg: &Config,
) -> String {
    let mut value = text.trim_end().to_string();
    if value.is_empty() {
        return value;
    }

    if sentence_end {
        if ends_sentence(&value) {
            return value;
        }
        if ends_separator(&value) {
            value.pop();
        }
        value.push('。');
        return value;
    }

    if ends_sentence(&value) || ends_separator(&value) {
        return value;
    }

    if gap_ms >= cfg.stream_period_pause_ms {
        value.push('。');
    } else if gap_ms >= cfg.stream_comma_pause_ms {
        value.push('，');
    } else {
        value.push('，');
    }
    value
}

/// Ensure a final commit ends with a sentence-ending mark.
pub fn ensure_final_punctuation(text: &str) -> String {
    let mut value = text.trim_end().to_string();
    if value.is_empty() || ends_sentence(&value) {
        return value;
    }
    if ends_separator(&value) {
        value.pop();
    }
    value.push('。');
    value
}

fn ends_sentence(text: &str) -> bool {
    matches!(
        text.chars().last(),
        Some('。' | '！' | '？' | '!' | '?' | '.' | '…')
    )
}

fn ends_separator(text: &str) -> bool {
    matches!(
        text.chars().last(),
        Some('，' | ',' | '；' | ';' | '、' | '：' | ':')
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_config() -> Config {
        Config {
            whisper_host: "127.0.0.1".into(),
            whisper_port: 8124,
            language: "zh".into(),
            prompt: String::new(),
            vad_model: "".into(),
            vad_silence_ms: 300,
            record_device: "@DEFAULT_SOURCE@".into(),
            record_rate: 16000,
            max_record_secs: 60,
            min_record_ms: 300,
            runtime_dir: "/tmp".into(),
            control_socket: "/tmp/c".into(),
            plugin_socket: "/tmp/p".into(),
            commit_timeout_ms: 800,
            replacements_file: "/nonexistent".into(),
            beep: false,
            cjk_spacing: true,
            streaming: false,
            stream_close_delay_ms: 400,
            stream_comma_pause_ms: 500,
            stream_period_pause_ms: 1000,
            sticky_recording: true,
        }
    }

    #[test]
    fn fixes_terms_and_punctuation() {
        let cfg = test_config();
        let input = "把 niri的快捷键改成 super+semicolon,然后重启fitex5和whisper server,顺便看一下GPU的显存占用。";
        let got = clean(input, &cfg);
        assert!(got.contains("fcitx5"), "{got}");
        assert!(got.contains("niri 的"), "{got}");
        assert!(got.contains("，"), "{got}");
    }

    #[test]
    fn keeps_versions() {
        let cfg = test_config();
        assert_eq!(clean("升级到 1.9.5", &cfg), "升级到 1.9.5");
    }

    #[test]
    fn boundary_punctuation_uses_gap() {
        let cfg = test_config();
        assert_eq!(
            ensure_boundary_punctuation("第一段", 600, false, &cfg),
            "第一段，"
        );
        assert_eq!(
            ensure_boundary_punctuation("第一段", 1200, false, &cfg),
            "第一段。"
        );
        assert_eq!(
            ensure_boundary_punctuation("最后一段，", 0, true, &cfg),
            "最后一段。"
        );
        assert_eq!(
            ensure_boundary_punctuation("已经结束。", 0, true, &cfg),
            "已经结束。"
        );
    }

    #[test]
    fn final_punctuation_replaces_separator() {
        assert_eq!(ensure_final_punctuation("没有句号"), "没有句号。");
        assert_eq!(ensure_final_punctuation("只有逗号，"), "只有逗号。");
        assert_eq!(ensure_final_punctuation("已经结束！"), "已经结束！");
    }
}
