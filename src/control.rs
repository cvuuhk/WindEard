use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::commit::{self, Delivery};
use crate::config::Config;
use crate::{asr, post, record, server, util, vad};

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Idle,
    Recording,
    Transcribing,
}

impl State {
    fn name(self) -> &'static str {
        match self {
            State::Idle => "idle",
            State::Recording => "recording",
            State::Transcribing => "transcribing",
        }
    }
}

struct Daemon {
    cfg: Config,
    state: State,
    recorder: Option<record::Recorder>,
    listener: UnixListener,
    _whisper: server::WhisperServer,
    quit: bool,
    stream_last_secs: f64,
    stream_last_tick: Instant,
    /// End of the last segment whose text reached the input context.
    stream_last_speech_end: Option<f64>,
    /// The last committed text has no trailing mark yet; the next commit decides it.
    stream_pending_boundary: bool,
    recording_notification: Option<u32>,
}

pub fn run_daemon() -> i32 {
    match Daemon::new(Config::load()) {
        Ok(mut daemon) => match daemon.run() {
            Ok(()) => 0,
            Err(err) => {
                util::log(&format!("fatal: {err}"));
                1
            }
        },
        Err(err) => {
            eprintln!("windEar: {err}");
            1
        }
    }
}

pub fn run_client(cmd: &str) -> i32 {
    let cfg = Config::load();
    let request = match cmd {
        "toggle" => "TOGGLE",
        "status" => "STATUS",
        _ => return 2,
    };

    match UnixStream::connect(&cfg.control_socket) {
        Ok(mut stream) => {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
            if let Err(err) = stream.write_all(format!("{request}\n").as_bytes()) {
                eprintln!("windEar: {err}");
                return 1;
            }
            let mut reply = String::new();
            let _ = BufReader::new(stream).read_line(&mut reply);
            println!("{}", reply.trim());
            0
        }
        Err(err) => {
            eprintln!(
                "windEar: daemon not running at {} ({err})",
                cfg.control_socket.display()
            );
            1
        }
    }
}

pub fn run_restart() -> i32 {
    let cfg = Config::load();

    if let Ok(mut stream) = UnixStream::connect(&cfg.control_socket) {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
        let _ = stream.write_all(b"QUIT\n");
        let mut reply = String::new();
        let _ = BufReader::new(stream).read_line(&mut reply);
        let reply = reply.trim();
        if reply == "BUSY" {
            eprintln!("windEar: daemon busy; stop the current take first");
            return 1;
        }
        if !reply.starts_with("OK") {
            eprintln!("windEar: old daemon did not accept QUIT: {reply}");
            return 1;
        }

        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if UnixStream::connect(&cfg.control_socket).is_err() {
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
    }

    let child = match spawn_daemon() {
        Ok(child) => child,
        Err(err) => {
            eprintln!("windEar: cannot start daemon: {err}");
            return 1;
        }
    };

    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Ok(mut stream) = UnixStream::connect(&cfg.control_socket) {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
            let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
            if stream.write_all(b"STATUS\n").is_ok() {
                let mut reply = String::new();
                if BufReader::new(stream).read_line(&mut reply).is_ok() {
                    let reply = reply.trim();
                    if reply.starts_with("OK ") {
                        println!("{reply} (pid {})", child.id());
                        return 0;
                    }
                }
            }
        }
        if Instant::now() >= deadline {
            eprintln!("windEar: daemon did not become ready");
            return 1;
        }
        thread::sleep(Duration::from_millis(100));
    }
}

fn spawn_daemon() -> io::Result<std::process::Child> {
    let exe = std::env::current_exe()?;
    let log = open_daemon_log()?;
    let err_log = log.try_clone()?;

    let mut command = Command::new("setsid");
    command
        .arg(&exe)
        .arg("daemon")
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(err_log));

    match command.spawn() {
        Ok(child) => Ok(child),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            let log = open_daemon_log()?;
            let err_log = log.try_clone()?;
            let mut fallback = Command::new(&exe);
            fallback
                .arg("daemon")
                .stdin(Stdio::null())
                .stdout(Stdio::from(log))
                .stderr(Stdio::from(err_log));
            fallback.spawn()
        }
        Err(err) => Err(err),
    }
}

fn open_daemon_log() -> io::Result<fs::File> {
    let primary = PathBuf::from("/var/log/windEar/windEar.log");
    if let Some(dir) = primary.parent() {
        let _ = fs::create_dir_all(dir);
    }
    if let Ok(file) = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&primary)
    {
        return Ok(file);
    }

    let fallback = util::home().join(".local/state/windEar.log");
    if let Some(dir) = fallback.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(fallback)
}

impl Daemon {
    fn new(mut cfg: Config) -> io::Result<Self> {
        util::ensure_dir(&cfg.runtime_dir)?;
        let listener = bind_control(&cfg.control_socket)?;
        listener.set_nonblocking(true)?;

        let whisper = match server::WhisperServer::start() {
            Ok(server) => server,
            Err(err) => {
                let _ = fs::remove_file(&cfg.control_socket);
                return Err(err);
            }
        };
        cfg.whisper_port = whisper.port();

        Ok(Self {
            cfg,
            state: State::Idle,
            recorder: None,
            listener,
            _whisper: whisper,
            quit: false,
            stream_last_secs: 0.0,
            stream_last_tick: Instant::now(),
            stream_last_speech_end: None,
            stream_pending_boundary: false,
            recording_notification: None,
        })
    }

    fn run(&mut self) -> io::Result<()> {
        util::log(&format!(
            "daemon ready: whisper {}:{} control={} plugin={}",
            self.cfg.whisper_host,
            self.cfg.whisper_port,
            self.cfg.control_socket.display(),
            self.cfg.plugin_socket.display()
        ));

        loop {
            match self.listener.accept() {
                Ok((stream, _)) => self.handle(stream),
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => {}
                Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                Err(err) => util::log(&format!("accept failed: {err}")),
            }

            if self.quit {
                return Ok(());
            }

            if self.state == State::Recording && self.cfg.streaming {
                if let Err(err) = self.maybe_stream() {
                    util::log(&format!("streaming stopped: {err}"));
                    util::notify_error("流式输出已停止，未提交部分已丢弃");
                    self.abort_recording();
                }
            }

            if self.state == State::Recording {
                let too_long = self
                    .recorder
                    .as_ref()
                    .map(|rec| rec.elapsed() > Duration::from_secs(self.cfg.max_record_secs))
                    .unwrap_or(false);
                if too_long {
                    util::log("max recording length reached");
                    let reply = self.finish();
                    util::log(&reply);
                }
            }

            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn handle(&mut self, mut stream: UnixStream) {
        let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
        let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));

        let mut line = String::new();
        let Ok(mut reader) = stream.try_clone() else {
            return;
        };
        let _ = BufReader::new(&mut reader).read_line(&mut line);

        let reply = match line.trim().to_ascii_uppercase().as_str() {
            "TOGGLE" => self.toggle(),
            "STATUS" => format!("OK {}", self.state.name()),
            "QUIT" => {
                if self.state == State::Idle {
                    self.quit = true;
                    "OK quitting".to_string()
                } else {
                    "BUSY".to_string()
                }
            }
            "" => "ERR empty".to_string(),
            other => format!("ERR unknown-command {other}"),
        };

        let _ = stream.write_all(format!("{reply}\n").as_bytes());
    }

    fn toggle(&mut self) -> String {
        match self.state {
            State::Idle => {
                if let Err(err) = commit::arm(&self.cfg) {
                    util::log(&format!("arm failed: {err}"));
                    util::notify_error("当前没有可输入焦点，已取消录音");
                    return format!("ERR no-focus: {err}");
                }

                match record::Recorder::start(&self.cfg) {
                    Ok(recorder) => {
                        self.recorder = Some(recorder);
                        self.state = State::Recording;
                        self.stream_last_secs = 0.0;
                        self.stream_last_tick = Instant::now();
                        self.stream_last_speech_end = None;
                        self.stream_pending_boundary = false;
                        if self.cfg.beep {
                            util::beep(880.0, 70);
                        }
                        if self.cfg.sticky_recording {
                            self.recording_notification =
                                util::notify_persistent("🎙 录音中", "再按一次结束");
                            if self.recording_notification.is_none() {
                                util::notify("🎙 录音中", "再按一次结束");
                            }
                        } else {
                            util::notify("🎙 录音中", "再按一次结束");
                        }
                        "OK recording".to_string()
                    }
                    Err(err) => {
                        commit::disarm(&self.cfg);
                        util::notify_error(&format!("无法启动录音: {err}"));
                        format!("ERR start: {err}")
                    }
                }
            }
            State::Recording => self.finish(),
            State::Transcribing => "BUSY transcribing".to_string(),
        }
    }

    fn finish(&mut self) -> String {
        if let Some(id) = self.recording_notification.take() {
            util::close_notification(id);
        }

        let Some(recorder) = self.recorder.take() else {
            self.state = State::Idle;
            return "ERR no-recording".to_string();
        };

        self.state = State::Transcribing;
        if self.cfg.beep {
            util::beep(660.0, 60);
        }

        let result = if self.cfg.streaming && self.stream_last_secs > 0.0 {
            self.process_tail(recorder, self.stream_last_secs)
        } else {
            self.process(recorder)
        };
        self.stream_last_secs = 0.0;
        self.stream_last_speech_end = None;
        self.stream_pending_boundary = false;
        commit::disarm(&self.cfg);
        self.state = State::Idle;

        match result {
            Ok(reply) => reply,
            Err(err) => {
                util::notify_error(&format!("识别失败: {err}"));
                format!("ERR {err}")
            }
        }
    }

    fn maybe_stream(&mut self) -> Result<(), String> {
        if self.stream_last_tick.elapsed() < Duration::from_millis(500) {
            return Ok(());
        }
        self.stream_last_tick = Instant::now();
        if !self.cfg.vad_model.exists() {
            return Ok(());
        }

        let Some(recorder) = self.recorder.take() else {
            return Ok(());
        };
        let result = self.stream_with(&recorder);
        self.recorder = Some(recorder);
        result
    }

    fn stream_with(&mut self, recorder: &record::Recorder) -> Result<(), String> {
        let duration = recorder.recorded_secs();
        if duration - self.stream_last_secs < 0.8 {
            return Ok(());
        }

        let snapshot = self.cfg.runtime_dir.join("stream-vad.wav");
        recorder
            .snapshot_wav(&snapshot)
            .map_err(|err| format!("stream snapshot: {err}"))?;
        let segments = vad::speech_segments(&self.cfg, &snapshot)
            .map_err(|err| format!("stream vad: {err}"))?;
        let _ = fs::remove_file(&snapshot);

        let close_delay = self.cfg.stream_close_delay_ms as f64 / 1000.0;
        let closed_before = duration - close_delay;
        let mut committed = 0;
        for index in 0..segments.len() {
            let (start, end) = segments[index];
            if committed >= 3 {
                break;
            }
            if end > closed_before || end <= self.stream_last_secs + 0.05 {
                continue;
            }
            let start = start.max(self.stream_last_secs);
            if end <= start + 0.02 {
                continue;
            }

            let segment = self.cfg.runtime_dir.join("stream-seg.wav");
            recorder
                .extract_wav(&segment, start, end)
                .map_err(|err| format!("stream extract: {err}"))?;
            let raw = asr::transcribe(&self.cfg, &segment)
                .map_err(|err| format!("stream asr: {err}"))?;
            let _ = fs::remove_file(&segment);

            let mut text = post::strip_stream_tail(&post::clean(&raw, &self.cfg));
            if text.is_empty() {
                self.stream_last_secs = end;
                continue;
            }

            if let Some(mark) = self.boundary_mark(start) {
                text.insert(0, mark);
            }
            let needs_boundary = !post::ends_with_punctuation(&text);

            match commit::deliver(&self.cfg, &text) {
                Delivery::Plugin => {
                    util::log(&format!("streamed {start:.2}s-{end:.2}s"));
                    self.stream_last_secs = end;
                    self.stream_last_speech_end = Some(end);
                    self.stream_pending_boundary = needs_boundary;
                    committed += 1;
                }
                Delivery::Failed(reason) => return Err(reason),
            }
        }
        Ok(())
    }

    /// Mark owed before the next streaming segment, decided by the real pause.
    fn boundary_mark(&self, next_start: f64) -> Option<char> {
        stream_boundary_mark(
            self.stream_pending_boundary,
            self.stream_last_speech_end,
            next_start,
            self.cfg.stream_comma_min_ms,
            self.cfg.stream_period_pause_ms,
        )
    }

    fn abort_recording(&mut self) {
        if let Some(id) = self.recording_notification.take() {
            util::close_notification(id);
        }
        if let Some(recorder) = self.recorder.take() {
            if let Ok(wav) = recorder.stop() {
                let _ = fs::remove_file(wav);
            }
        }
        self.state = State::Idle;
        self.stream_last_secs = 0.0;
        self.stream_last_speech_end = None;
        self.stream_pending_boundary = false;
        commit::disarm(&self.cfg);
    }

    fn process_tail(&mut self, recorder: record::Recorder, start: f64) -> Result<String, String> {
        let wav = recorder.stop().map_err(|err| format!("record stop: {err}"))?;
        let duration = record::wav_duration_secs(&wav, self.cfg.record_rate);
        if duration <= start + 0.05 {
            let _ = fs::remove_file(&wav);
            self.close_stream_boundary();
            return Ok("OK no-speech".to_string());
        }

        let tail = self.cfg.runtime_dir.join("stream-tail.wav");
        if let Err(err) = record::slice_wav(&wav, &tail, start, duration, self.cfg.record_rate) {
            let _ = fs::remove_file(&wav);
            return Err(format!("stream tail: {err}"));
        }
        let _ = fs::remove_file(&wav);

        let outcome = self.process_stream_tail(&tail, start);
        let _ = fs::remove_file(&tail);
        outcome
    }

    fn process_stream_tail(&mut self, wav: &Path, stream_start: f64) -> Result<String, String> {
        let seconds = record::wav_duration_secs(wav, self.cfg.record_rate);
        if seconds * 1000.0 < self.cfg.min_record_ms as f64 {
            util::log(&format!("tail too short ({seconds:.2}s)"));
            self.close_stream_boundary();
            return Ok("OK too-short".to_string());
        }

        let segments =
            vad::speech_segments(&self.cfg, wav).map_err(|err| format!("vad: {err}"))?;
        if segments.is_empty() {
            self.close_stream_boundary();
            return Ok("OK no-speech".to_string());
        }

        let raw = asr::transcribe(&self.cfg, wav).map_err(|err| format!("asr: {err}"))?;
        let mut text = post::strip_stream_tail(&post::clean(&raw, &self.cfg));
        if text.is_empty() {
            self.close_stream_boundary();
            return Ok("OK empty".to_string());
        }

        if let Some(mark) = self.boundary_mark(stream_start + segments[0].0) {
            text.insert(0, mark);
        }
        let text = post::ensure_final_punctuation(&text);
        self.stream_pending_boundary = false;

        match commit::deliver(&self.cfg, &text) {
            Delivery::Plugin => Ok("OK committed".to_string()),
            Delivery::Failed(reason)
                if reason.contains("focus-changed") || reason.contains("not-armed") =>
            {
                util::notify("焦点已切换", "已丢弃本次识别结果");
                Ok("ERR focus-changed".to_string())
            }
            Delivery::Failed(reason) => {
                util::notify_error(&format!("上屏失败: {reason}"));
                Ok(format!("ERR {reason}"))
            }
        }
    }

    /// Close the last sentence when no further speech followed the last segment.
    fn close_stream_boundary(&mut self) {
        if !self.stream_pending_boundary || self.stream_last_speech_end.is_none() {
            return;
        }
        self.stream_pending_boundary = false;
        match commit::deliver(&self.cfg, "。") {
            Delivery::Plugin => {}
            Delivery::Failed(reason) => {
                util::log(&format!("final punctuation skipped: {reason}"));
            }
        }
    }

    fn process(&self, recorder: record::Recorder) -> Result<String, String> {
        let wav = recorder
            .stop()
            .map_err(|err| format!("record stop: {err}"))?;
        let outcome = self.process_wav(&wav);
        let _ = fs::remove_file(&wav);
        outcome
    }

    fn process_wav(&self, wav: &Path) -> Result<String, String> {
        let seconds = record::wav_duration_secs(wav, self.cfg.record_rate);
        if seconds * 1000.0 < self.cfg.min_record_ms as f64 {
            util::log(&format!("take too short ({seconds:.2}s)"));
            return Ok("OK too-short".to_string());
        }

        let has_speech =
            vad::has_speech(&self.cfg, wav).map_err(|err| format!("vad: {err}"))?;
        if !has_speech {
            util::log(&format!("no speech in {seconds:.2}s take"));
            return Ok("OK no-speech".to_string());
        }

        let raw = asr::transcribe(&self.cfg, wav).map_err(|err| format!("asr: {err}"))?;
        let text = post::ensure_final_punctuation(&post::clean(&raw, &self.cfg));
        if text.is_empty() {
            util::notify("没听清", "");
            return Ok("OK empty".to_string());
        }

        match commit::deliver(&self.cfg, &text) {
            Delivery::Plugin => Ok("OK committed".to_string()),
            Delivery::Failed(reason)
                if reason.contains("focus-changed") || reason.contains("not-armed") =>
            {
                util::notify("焦点已切换", "已丢弃本次识别结果");
                Ok("ERR focus-changed".to_string())
            }
            Delivery::Failed(reason) => {
                util::notify_error(&format!("上屏失败: {reason}"));
                Ok(format!("ERR {reason}"))
            }
        }
    }
}

fn bind_control(path: &Path) -> io::Result<UnixListener> {
    if path.exists() {
        if UnixStream::connect(path).is_ok() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("another daemon is listening on {}", path.display()),
            ));
        }
        let _ = fs::remove_file(path);
    }

    if let Some(dir) = path.parent() {
        util::ensure_dir(dir)?;
    }
    let listener = UnixListener::bind(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

/// Pick the mark between two streamed segments from their real pause.
///
/// `None` means no mark at all: the previous text already ends with
/// punctuation, nothing has been committed yet, or the pause is too short to
/// deserve a comma. In the last case the segments are simply joined.
fn stream_boundary_mark(
    pending: bool,
    prev_end: Option<f64>,
    next_start: f64,
    comma_min_ms: u64,
    period_pause_ms: u64,
) -> Option<char> {
    if !pending {
        return None;
    }
    let prev_end = prev_end?;
    let gap_ms = ((next_start - prev_end).max(0.0) * 1000.0) as u64;
    if gap_ms >= period_pause_ms {
        Some('。')
    } else if gap_ms >= comma_min_ms {
        Some('，')
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::stream_boundary_mark;

    #[test]
    fn boundary_mark_follows_real_pause() {
        assert_eq!(stream_boundary_mark(false, Some(1.0), 9.0, 1500, 3000), None);
        assert_eq!(stream_boundary_mark(true, None, 9.0, 1500, 3000), None);
        assert_eq!(
            stream_boundary_mark(true, Some(1.0), 2.4, 1500, 3000),
            None
        );
        assert_eq!(
            stream_boundary_mark(true, Some(1.0), 2.5, 1500, 3000),
            Some('，')
        );
        assert_eq!(
            stream_boundary_mark(true, Some(1.0), 3.9, 1500, 3000),
            Some('，')
        );
        assert_eq!(
            stream_boundary_mark(true, Some(1.0), 4.0, 1500, 3000),
            Some('。')
        );
    }
}
