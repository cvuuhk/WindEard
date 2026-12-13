# windEard

WindEar 的守护进程：本地中文语音输入的后端。负责

- `parec` 录音（16 kHz mono，SIGINT 收尾，自拼 WAV 头）
- Silero VAD 闸门（0 个语音段直接丢弃，避免静音幻觉）
- 调 `whisper-server` 的 `/inference`
- 术语替换、半角标点转全角、中英之间加空格
- 通过 unix socket 把文本交给 fcitx5 插件；插件不可用时直接报错，不写剪贴板
- 状态机与 fcitx 输入上下文校验（START/COMMIT，焦点变化 → 丢弃本次结果）

上屏插件在 **[fcitx5-windEar](https://github.com/cvuuhk/fcitx5-windEar)**。

## 构建与测试

```sh
cargo build --release
cargo test
sudo make install PREFIX=/usr      # 安装 /usr/bin/windEar
```

零外部 crate，可直接 `cargo build --release --offline`。

## 配置

```sh
mkdir -p ~/.config/windEar
cp config/config.env.example ~/.config/windEar/config.env
cp config/replacements.tsv.example ~/.config/windEar/replacements.tsv
```

主要项：

| 键 | 默认 | 说明 |
|---|---|---|
| `WHISPER_HOST` / `WHISPER_PORT` | `127.0.0.1` / `8124` | whisper-server 地址 |
| `VOICE_LANGUAGE` | `zh` | 识别语言 |
| `VOICE_PROMPT` | 术语表 | 提升英文术语识别率 |
| `VAD_MODEL` | Silero 模型 | 只做闸门 |
| `RECORD_DEVICE` | `@DEFAULT_SOURCE@` | 麦克风 |
| `REPLACEMENTS_FILE` | `~/.config/windEar/replacements.tsv` | 固定替换表 |
| `CJK_SPACING` / `BEEP` | `1` / `1` | 排版与提示音 |

配置文件只有一份：`~/.config/windEar/config.env`。

## 使用

```sh
windEar daemon &      # 常驻（niri 自启）
windEar toggle        # 开始/结束
windEar status        # idle / recording / transcribing
windEar probe         # 问插件是否有输入上下文
windEar commit "文本"  # 调试：直接上屏
windEar test x.wav [--commit]   # 跳过录音，跑 VAD+ASR+后处理
```

niri：

```kdl
spawn-sh-at-startup "pgrep -x windEar >/dev/null || windEar daemon >> /var/log/windEar/windEar.log 2>&1"
Alt+Alt_R           repeat=false { spawn "windEar" "toggle"; }
```

## socket 协议

- `$XDG_RUNTIME_DIR/windEar/control.sock`：`TOGGLE` / `STATUS`
- `$XDG_RUNTIME_DIR/windEar/plugin.sock`：
  - `START` → 记录当前 fcitx 输入上下文，`OK` / `FAIL no-focus`
  - `COMMIT <text>` → `OK` / `FAIL not-armed` / `FAIL focus-changed` / `FAIL ...`
  - `DISARM` → 清除已记录的上下文
  - `PROBE` → `OK` / `FAIL no-input-context`
  - `PING` → `PONG`

开始录音前 daemon 会先发 `START`；如果插件没有可用输入上下文，直接拒绝录音并提示「当前没有可输入焦点」。`COMMIT` 必须先 `START`，否则返回 `FAIL not-armed`。

## 运行依赖

- `app-accessibility/whisper-cpp`
- `media-libs/libpulse`（`parec`、`pacat`）
- `x11-libs/libnotify`（`notify-send`）

## License

MIT
