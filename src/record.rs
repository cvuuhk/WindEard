use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::config::Config;
use crate::util;

pub struct Recorder {
    child: Child,
    raw: PathBuf,
    wav: PathBuf,
    rate: u32,
    started: Instant,
}

impl Recorder {
    pub fn start(cfg: &Config) -> io::Result<Self> {
        util::ensure_dir(&cfg.runtime_dir)?;

        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let raw = cfg.runtime_dir.join(format!("rec-{stamp}.raw"));
        let wav = cfg.runtime_dir.join(format!("rec-{stamp}.wav"));
        let file = File::create(&raw)?;

        let child = Command::new("parec")
            .args([
                "--raw",
                "--latency-msec=100",
                &format!("--rate={}", cfg.record_rate),
                "--channels=1",
                "--format=s16le",
                &format!("--device={}", cfg.record_device),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::from(file))
            .stderr(Stdio::null())
            .spawn()?;

        Ok(Self {
            child,
            raw,
            wav,
            rate: cfg.record_rate,
            started: Instant::now(),
        })
    }

    pub fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    /// Ask parec to stop (SIGINT lets libpulse drain), then convert raw PCM to WAV.
    pub fn stop(mut self) -> io::Result<PathBuf> {
        let pid = self.child.id().to_string();
        let _ = Command::new("kill")
            .args(["-INT", &pid])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();

        let deadline = Instant::now() + Duration::from_millis(400);
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                _ => {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    break;
                }
            }
        }

        write_wav(&self.raw, &self.wav, self.rate)?;
        let _ = fs::remove_file(&self.raw);
        Ok(self.wav)
    }
}

pub fn wav_duration_secs(path: &Path, rate: u32) -> f64 {
    let Ok(meta) = fs::metadata(path) else {
        return 0.0;
    };
    let bytes = meta.len().saturating_sub(44);
    bytes as f64 / (rate as f64 * 2.0)
}

fn write_wav(raw: &Path, wav: &Path, rate: u32) -> io::Result<()> {
    let data = fs::read(raw)?;
    let mut out = Vec::with_capacity(44 + data.len());
    let byte_rate = rate * 2;

    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&((36 + data.len()) as u32).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes()); // block align
    out.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&data);

    fs::write(wav, out)
}
