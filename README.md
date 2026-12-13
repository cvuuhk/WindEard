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

## 模型

本项目和 ebuild 都**不包含模型文件**，需要自己下载并放到固定位置。

```sh
mkdir -p ~/.local/share/windEar/models
cd ~/.local/share/windEar/models

# ASR 模型（约 1.6 GB）
curl -L --fail -o ggml-large-v3-turbo.bin \
  https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo.bin

# Silero VAD 模型（约 865 KB）
curl -L --fail -o ggml-silero-v5.1.2.bin \
  https://huggingface.co/ggml-org/whisper-vad/resolve/main/ggml-silero-v5.1.2.bin
```

下载后建议对照 Hugging Face 页面校验 SHA256：

```sh
sha256sum ggml-large-v3-turbo.bin ggml-silero-v5.1.2.bin
```

说明：

- `windEar daemon` 目前固定使用
  `~/.local/share/windEar/models/ggml-large-v3-turbo.bin`，文件名不能改
- VAD 路径由 `VAD_MODEL` 配置，默认也是同一目录下的
  `ggml-silero-v5.1.2.bin`
- 缺少 ASR 模型时 daemon 无法启动
- 缺少 VAD 模型时静音闸门会被禁用，可能重新出现静音幻觉
- 模型只有放到用户目录后才会生效，`emerge` 不会下载它们

## 配置

```sh
mkdir -p ~/.config/windEar
cp config/config.env.example ~/.config/windEar/config.env
cp config/replacements.tsv.example ~/.config/windEar/replacements.tsv
```

主要项：

| 键 | 默认 | 说明 |
|---|---|---|
| `VAD_MODEL` | Silero 模型 | 只做闸门 |
| `VAD_SILENCE_MS` | `300` | 静音多久后切分语音段 |
| `RECORD_DEVICE` | `@DEFAULT_SOURCE@` | 麦克风 |
| `MAX_RECORD_SECS` | `180` | 单次录音最长 3 分钟 |
| `REPLACEMENTS_FILE` | `~/.config/windEar/replacements.tsv` | 固定替换表 |
| `CJK_SPACING` / `BEEP` | `1` / `1` | 排版与提示音 |
| `STREAMING` | `1` | 按停顿分段，边说边上屏 |
| `STREAM_CLOSE_DELAY_MS` | `400` | 语音段结束后多久提交 |
| `STREAM_COMMA_MIN_MS` | `1500` | 停顿短于此值不补标点，直接拼接 |
| `STREAM_PERIOD_PAUSE_MS` | `3000` | 停顿达到 3 秒补句号，否则补逗号 |
| `STICKY_RECORDING` | `1` | 录音中通知常驻，停止后关闭 |

配置文件只有一份：`~/.config/windEar/config.env`。

### 流式输出

默认 `STREAMING=1`：录音期间用 VAD 检测停顿，把已经结束的短语逐段识别并提交；停止录音时只处理最后剩下的尾巴。

- 段间标点由真实停顿决定：< `STREAM_COMMA_MIN_MS` 不补，≥ 它补逗号，≥ `STREAM_PERIOD_PAUSE_MS` 补句号；标点在下一段上屏时一起提交，停止录音时补最后一句
- 已提交的短语不会回退
- 录音期间焦点变化会停止流式输出，并丢弃尚未提交的尾巴
- 依赖 `VAD_MODEL`，缺失时自动退化为整段识别

## 使用

```sh
windEar daemon &      # 常驻，同时拉起/管理 whisper-server
windEar restart       # 重启 daemon（同时重启 whisper-server）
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

- `$XDG_RUNTIME_DIR/windEar/control.sock`：`TOGGLE` / `STATUS` / `QUIT`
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
