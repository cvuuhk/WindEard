mod asr;
mod commit;
mod config;
mod control;
mod post;
mod record;
mod server;
mod util;
mod vad;

use std::env;

fn usage() {
    println!(
        "windEar {} - local voice input for fcitx5

USAGE:
    windEar daemon                 run the daemon and manage whisper-server
    windEar toggle                 start/stop recording
    windEar restart                restart the daemon (and whisper-server)
    windEar status                 print daemon state
    windEar transcribe <file.wav>  transcribe a wav and print raw + cleaned text
    windEar test <file.wav> [--commit]  run VAD+ASR+post, optionally commit
    windEar probe                  ask the fcitx5 plugin for its state (OK/FAIL)
    windEar commit <text>          send text through the plugin (debug)
    windEar --version
",
        env!("CARGO_PKG_VERSION")
    );
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let cmd = args.first().map(String::as_str).unwrap_or("");

    let code = match cmd {
        "daemon" => control::run_daemon(),
        "restart" => control::run_restart(),
        "toggle" | "status" => control::run_client(cmd),
        "probe" => {
            let cfg = config::Config::load();
            match commit::probe(&cfg) {
                Ok(reply) => {
                    println!("{reply}");
                    0
                }
                Err(err) => {
                    eprintln!("probe failed: {err}");
                    1
                }
            }
        }
        "commit" => {
            let text = args[1..].join(" ");
            if text.is_empty() {
                eprintln!("usage: windEar commit <text>");
                std::process::exit(2);
            }
            let cfg = config::Config::load();
            match commit::deliver_armed(&cfg, &text) {
                Err(err) => {
                    eprintln!("commit failed: {err}");
                    1
                }
                Ok(commit::Delivery::Plugin) => {
                    println!("committed via fcitx5");
                    0
                }
                Ok(commit::Delivery::Failed(reason)) => {
                    eprintln!("commit failed: {reason}");
                    1
                }
            }
        }
        "transcribe" => {
            let Some(path) = args.get(1) else {
                eprintln!("usage: windEar transcribe <file.wav>");
                std::process::exit(2);
            };
            let cfg = config::Config::load();
            match asr::transcribe(&cfg, std::path::Path::new(path)) {
                Ok(raw) => {
                    println!("[raw]   {}", raw.trim());
                    println!("[clean] {}", post::clean(&raw, &cfg));
                    0
                }
                Err(err) => {
                    eprintln!("transcribe failed: {err}");
                    1
                }
            }
        }
        "test" => {
            let Some(path) = args.get(1) else {
                eprintln!("usage: windEar test <file.wav> [--commit]");
                std::process::exit(2);
            };
            let cfg = config::Config::load();
            let path = std::path::Path::new(path);
            match vad::has_speech(&cfg, path) {
                Ok(false) => {
                    println!("[vad]   no speech, would drop");
                    0
                }
                Ok(true) => match asr::transcribe(&cfg, path) {
                    Ok(raw) => {
                        let text = post::clean(&raw, &cfg);
                        println!("[vad]   speech");
                        println!("[raw]   {}", raw.trim());
                        println!("[clean] {text}");
                        let mut rc = 0;
                        if args.iter().any(|a| a == "--commit") {
                            match commit::deliver_armed(&cfg, &text) {
                                Err(err) => {
                                    eprintln!("[commit] failed: {err}");
                                    rc = 1;
                                }
                                Ok(commit::Delivery::Plugin) => {
                                    println!("[commit] OK (fcitx5)")
                                }
                                Ok(commit::Delivery::Failed(reason)) => {
                                    eprintln!("[commit] failed: {reason}");
                                    rc = 1;
                                }
                            }
                        }
                        rc
                    }
                    Err(err) => {
                        eprintln!("asr failed: {err}");
                        1
                    }
                },
                Err(err) => {
                    eprintln!("vad failed: {err}");
                    1
                }
            }
        }
        "--version" | "-V" | "version" => {
            println!("windEar {}", env!("CARGO_PKG_VERSION"));
            0
        }
        "" | "-h" | "--help" | "help" => {
            usage();
            0
        }
        other => {
            eprintln!("unknown command: {other}");
            usage();
            2
        }
    };

    std::process::exit(code);
}
