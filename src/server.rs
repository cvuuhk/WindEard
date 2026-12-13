use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::util;

pub const HOST: &str = "127.0.0.1";
pub const THREADS: u32 = 8;
pub const LANGUAGE: &str = "zh";
pub const PROMPT: &str = "以下是普通话的句子，包含英文技术术语，例如 niri、fcitx5、whisper server、GPU、Super、Semicolon、PipeWire、Wayland。";

pub struct WhisperServer {
    child: Child,
    port: u16,
    port_file: PathBuf,
}

impl WhisperServer {
    pub fn start() -> io::Result<Self> {
        let _ = fs::remove_file(port_file_path());
        let mut last_error = None;
        for _ in 0..3 {
            match Self::start_once() {
                Ok(server) => return Ok(server),
                Err(err) => last_error = Some(err),
            }
        }
        Err(last_error.unwrap_or_else(|| {
            io::Error::new(io::ErrorKind::Other, "cannot start whisper-server")
        }))
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    fn start_once() -> io::Result<Self> {
        let model = model_path();
        if !model.exists() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("whisper model not found: {}", model.display()),
            ));
        }

        let port = pick_port()?;
        let mut log = open_log()?;
        let _ = writeln!(
            log,
            "[{}] windEar starting whisper-server on {}:{}",
            util::now_secs(),
            HOST,
            port
        );
        let stdout = log.try_clone()?;

        let mut command = Command::new("whisper-server");
        command
            .arg("-m")
            .arg(&model)
            .arg("--host")
            .arg(HOST)
            .arg("--port")
            .arg(port.to_string())
            .arg("-t")
            .arg(THREADS.to_string())
            .arg("-l")
            .arg(LANGUAGE)
            .arg("-nt")
            .arg("--prompt")
            .arg(PROMPT)
            .stdin(Stdio::null())
            .stdout(Stdio::from(stdout))
            .stderr(Stdio::from(log));

        #[cfg(target_os = "linux")]
        unsafe {
            command.pre_exec(|| set_pdeathsig());
        }

        let mut child = command.spawn()?;
        if let Err(err) = wait_ready(port, &mut child) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(err);
        }

        let port_file = port_file_path();
        if let Some(dir) = port_file.parent() {
            util::ensure_dir(dir)?;
        }
        fs::write(&port_file, format!("{port}\n"))?;
        fs::set_permissions(&port_file, fs::Permissions::from_mode(0o600))?;

        Ok(Self {
            child,
            port,
            port_file,
        })
    }
}

impl Drop for WhisperServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_file(&self.port_file);
    }
}

pub fn read_port() -> Option<u16> {
    fs::read_to_string(port_file_path())
        .ok()
        .and_then(|text| text.trim().parse().ok())
}

pub fn model_path() -> PathBuf {
    util::home().join(".local/share/windEar/models/ggml-large-v3-turbo.bin")
}

fn port_file_path() -> PathBuf {
    util::runtime_home().join("windEar/whisper.port")
}

fn pick_port() -> io::Result<u16> {
    let listener = TcpListener::bind((HOST, 0))?;
    let port = listener.local_addr()?.port();
    drop(listener);
    Ok(port)
}

fn wait_ready(port: u16, child: &mut Child) -> io::Result<()> {
    let address = SocketAddr::from(([127, 0, 0, 1], port));
    let deadline = Instant::now() + Duration::from_secs(10);

    loop {
        if let Some(status) = child.try_wait()? {
            return Err(io::Error::new(
                io::ErrorKind::Other,
                format!("whisper-server exited early: {status}"),
            ));
        }
        if TcpStream::connect_timeout(&address, Duration::from_millis(200)).is_ok() {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("whisper-server did not listen on {HOST}:{port}"),
            ));
        }
        thread::sleep(Duration::from_millis(50));
    }
}

fn open_log() -> io::Result<File> {
    let primary = PathBuf::from("/var/log/windEar/whisper-server.log");
    if let Some(dir) = primary.parent() {
        let _ = fs::create_dir_all(dir);
    }
    if let Ok(file) = OpenOptions::new().create(true).append(true).open(&primary) {
        return Ok(file);
    }

    let fallback = util::home().join(".local/state/whisper-server.log");
    if let Some(dir) = fallback.parent() {
        fs::create_dir_all(dir)?;
    }
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(fallback)
}

#[cfg(target_os = "linux")]
unsafe fn set_pdeathsig() -> io::Result<()> {
    extern "C" {
        fn prctl(option: std::os::raw::c_int, ...) -> std::os::raw::c_int;
    }
    const PR_SET_PDEATHSIG: std::os::raw::c_int = 1;
    const SIGTERM: std::os::raw::c_int = 15;
    if prctl(PR_SET_PDEATHSIG, SIGTERM) == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
