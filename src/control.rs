use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::time::Duration;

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
                        if self.cfg.beep {
                            util::beep(880.0, 70);
                        }
                        util::notify("🎙 录音中", "再按一次结束");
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
        let Some(recorder) = self.recorder.take() else {
            self.state = State::Idle;
            return "ERR no-recording".to_string();
        };

        self.state = State::Transcribing;
        if self.cfg.beep {
            util::beep(660.0, 60);
        }
        util::notify("⏳ 转写中", "");

        let result = self.process(recorder);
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
            util::notify("未检测到语音", "");
            return Ok("OK no-speech".to_string());
        }

        let raw = asr::transcribe(&self.cfg, wav).map_err(|err| format!("asr: {err}"))?;
        let text = post::clean(&raw, &self.cfg);
        if text.is_empty() {
            util::notify("没听清", "");
            return Ok("OK empty".to_string());
        }

        match commit::deliver(&self.cfg, &text) {
            Delivery::Plugin => {
                util::notify("✅ 已上屏", "");
                Ok("OK committed".to_string())
            }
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
