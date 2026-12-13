use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn home() -> PathBuf {
    env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"))
}

pub fn config_home() -> PathBuf {
    env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".config"))
}

pub fn runtime_home() -> PathBuf {
    env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp/windEar-runtime"))
}

pub fn ensure_dir(path: &Path) -> std::io::Result<()> {
    fs::create_dir_all(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perm = fs::metadata(path)?.permissions();
        perm.set_mode(0o700);
        fs::set_permissions(path, perm)?;
    }
    Ok(())
}

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn log(msg: &str) {
    eprintln!("[{}] windEar: {msg}", now_secs());
}

pub fn notify(summary: &str, body: &str) {
    let _ = Command::new("notify-send")
        .args(["-a", "windEar", "-u", "low", "-t", "1500", summary, body])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

pub fn notify_error(body: &str) {
    let _ = Command::new("notify-send")
        .args(["-a", "windEar", "-u", "critical", "-t", "4000", "WindEar", body])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Send a notification that stays until it is closed or replaced.
/// Returns the notification id so the caller can close it later.
pub fn notify_persistent(summary: &str, body: &str) -> Option<u32> {
    let output = Command::new("notify-send")
        .args([
            "-p", "-a", "windEar", "-u", "low", "-t", "0", summary, body,
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8_lossy(&output.stdout).trim().parse().ok()
}

pub fn close_notification(id: u32) {
    let id_text = id.to_string();
    let closed = Command::new("gdbus")
        .args([
            "call",
            "--session",
            "--dest",
            "org.freedesktop.Notifications",
            "--object-path",
            "/org/freedesktop/Notifications",
            "--method",
            "org.freedesktop.Notifications.CloseNotification",
            &id_text,
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false);

    if !closed {
        let _ = Command::new("makoctl")
            .args(["dismiss", "-n", &id_text])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// Play a short beep through the default sink. Fire-and-forget on a thread so
/// starting/stopping a recording is never delayed by audio playback.
pub fn beep(freq: f64, duration_ms: u64) {
    std::thread::spawn(move || {
        const RATE: u32 = 44_100;
        let samples = (RATE as u64 * duration_ms / 1000) as usize;
        let mut pcm = Vec::with_capacity(samples * 2);
        for i in 0..samples {
            let t = i as f64 / RATE as f64;
            let fade = 1.0 - (i as f64 / samples.max(1) as f64);
            let value = (2.0 * std::f64::consts::PI * freq * t).sin() * 0.18 * fade;
            let sample = (value * i16::MAX as f64) as i16;
            pcm.extend_from_slice(&sample.to_le_bytes());
        }

        let Ok(mut child) = Command::new("pacat")
            .args([
                "--playback",
                "--rate=44100",
                "--channels=1",
                "--format=s16le",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        else {
            return;
        };

        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(&pcm);
        }
        let _ = child.wait();
    });
}
