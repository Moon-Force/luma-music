# Luma Music (`luma-music`)

[![License: MITNC-1.0](https://img.shields.io/badge/License-MITNC--1.0-red.svg)](./LICENSE)

**Luma** 是一款面向 Windows 10/11（核心逻辑跨平台解耦）的轻量级本地音乐播放器，内置 **EFX（Elastic FX Framework）弹性特效框架**，以 **“LLM 只当导演、本地 GPU 当画师”** 为核心原则，结合歌词语义与音频特征驱动画廊级克制动态视觉，同时将运行占用压到极致。

> 当前版本：**`v1.0.0-rc1`（M0–M4 全量功能已工程落地、远程交叉编译并通过实机与云端实调验证）**

---

## 实测交付指标（Windows x64 Release）

| 指标 | 设计目标 | `v1.0.0-rc1` 实测 |
|---|---|---|
| 单文件 Release `.exe`（静态 CRT，零外置 DLL） | ≤ 12 MB | **10.58 MB** |
| 纯净模式（`P` / `--pure`）私有内存 / 显存 | ≤ 35 MB / 0 MB | **30.4–31.8 MB / 0 MB VRAM** |
| 沉浸模式 6 槽位线性 HDR DX12 GPU 提交耗时 | 稳定流畅 | **0.44–1.40 ms** |
| 音频实时输出欠载（Audio Underruns） | 0 | **0** |
| `luma-core` + `luma-llm` 单元 / 黄金脏数据 / 红队安全测试 | 全通过 | **22/22 + 实调 `deepseek-flash` 流式通过** |
| `cargo xwin clippy`（`unwrap_used = "deny"`） | 0 错误 / 0 告警 | **0 错误 / 0 告警** |

---

## 核心特性

### 1. 音频播放与精准音画同步 (`src/audio.rs`, `crates/luma-core`)
- **独立解码 & DSP 线程 + 纯消费 RT 回调**：Symphonia 无锁解码（MP3 / FLAC / WAV / OGG / M4A AAC-LC / ALAC / PCM + CUE 分轨起止范围 + 外置 APE 插件回退）、5.1/7.1 ITU-R BS.775 下混、ReplayGain (Track/Album) + 离线近似 LUFS 兜底 + 软限幅、`rubato` 重采样、**Gapless Sample Fence** 采样栅栏无缝切歌。
- **WASAPI 共享与独占探测 + 蓝牙对拍校准**：支持 `cpal` 热插拔自动重建恢复、`wasapi` 独占模式探测与按音频设备持久化存储的音画延迟偏移（`[` / `]` + 10s Click 校准源）。
- **两段式离线分析 + 实时双轨 SignalBus**：2048 点 Hann FFT（Parseval 平方和 5 频带 + 32 对数频带 + 12 维 Chroma + Krumhansl 调性 + `beat_confidence` 无鼓点置信度 + 曲式自动分段），纯净模式或最小化时自动暂停实时 FFT（0% CPU）。

### 2. LLM 导演与 EFX 弹性舞台 (`crates/luma-core`, `crates/luma-llm`, `src/gfx.rs`, `src/stage.wgsl`)
- **参考 OpenAI Intelligent UI 架构**：强审美默认（Zero-Prop Aesthetic Defaults）、静态 Prompt 前缀缓存、`SceneScript v2.2` 流式 NDJSON 渐进编排、状态保持协调器（`SceneReconciler`）、24 套深浅 OKLab 策展色板（18 深色 + 6 浅宣纸色板）。
- **安全与成本护栏**：零 `eval` RPN/栈表达式沙盒 VM（长度/深度/指令数/NaN/除零全拦截）、Runtime Sanitizer、每日预算上限 + 3 次连续失败 5 分钟熔断器、`play_epoch` 1.5s 切歌防抖、三层持久化缓存（分析/多版本场景/专辑统一主题）。
- **云端 + 本地混合导演**：Windows 原生 Schannel (`native-tls`) 直连 OpenAI 兼容流式 API（默认适配 DeepSeek `deepseek-flash` 并自动传 `thinking: {"type": "disabled"}`），支持离线本地规则导演 0ms 零延迟接管，以及本地 `llama-server.exe` 用时拉起、用完即焚边车（GBNF `json_schema` 约束解码）。
- **6 槽位线性 HDR DX12 管线**：`Rgba16Float` 场景（`aurora_field` / `ink_bleed` / `prism_gradient` + `halo_ring` / `orbital_lines` / `silk_ribbon` / `starfield_depth` + GPU Compute 20,000 粒子 `curl/embers/rain`）→ 半分辨率 Bloom → **GPU 零 Readback 闪烁限制器 (WCAG 2.3.1)** → AgX Tone Mapping + 胶片颗粒抖动 → Slot 5 原生分辨率 UI/歌词直通叠加；支持 `primitives/stage.wgsl` 校验热加载。

### 3. 统一 `DisplayList` 画廊极简 UI 与 Windows 集成 (`src/ui/`, `src/win32.rs`)
- **一套 UI 双后端**：`cosmic-text`（`fontdb` 只读 memmap 系统字体，绝不调用 `load_system_fonts()`）与统一 `DisplayList` 同时服务沉浸模式（Slot 5 纹理）与纯净模式（销毁 DX12 设备 + Win32 GDI `StretchDIBits`，0 MB 显存）。
- **4 种智能舞台构图 + 完整本地能力**：`gallery_center` / `editorial_left` / `minimal_bottom` / `poetic_vertical`、动态 WCAG AA 歌词保护罩、巨幅 `lyric_echo` 意象字、双语 + 逐字涂抹歌词（UTF-8/GBK/Big5 自动识别 + 制作人员行清洗）、2.5s 自动隐藏控制栏、迷你桌面条、桌面歌词、中文 IME 一句话灵感输入、4 态场景反馈、虚拟滚动曲库抽屉、`notify` 文件夹实时监听、M3U8 导入导出、DPAPI 密钥加密、DWM 圆角/Mica、系统托盘、全局热键、崩溃 Minidump 与绿色便携模式（同目录建 `portable.flag` 或 `data/`）。

---

## 快速使用

### 命令行参数

```powershell
# 启动沉浸 HDR 舞台（拖入文件/文件夹或直接传路径）
.\dist\luma.exe "D:\Music\album.cue"

# 纯净极省模式启动（不创建 DX12 设备，0 MB 显存，~31 MB 内存）
.\dist\luma.exe --pure

# 通过 Windows DPAPI 加密保存云端 LLM API Key（写入本机密钥文件，无需明文）
.\dist\luma.exe --set-api-key "sk-..."

# 自动化冒烟测试（运行 N 秒后打印遥测并安全退出）
.\dist\luma.exe --smoke-test=4
```

### 常用快捷键

| 按键 | 功能 |
|---|---|
| `Space` / 媒体键 | 播放 / 暂停 |
| `←` / `→`（`Shift`+方向键） | 上一曲 / 下一曲（快退 / 快进 10 秒） |
| `↑` / `↓` | 音量 ±5% |
| `O` / `Shift+O` | 打开音频/CUE/M3U8 文件 / 打开音乐文件夹 |
| `P` | 切换**纯净模式**（彻底释放 GPU 显存） |
| `B` / `T` | 迷你桌面条 / 桌面歌词 |
| `L` / `S` | 曲库抽屉 / 设置抽屉 |
| `I` / `R` | 一句话灵感（中文 IME）/ 立即触发 AI 流式重编 |
| `[` / `]` | 当前音频设备音画延迟偏移 ±20ms |
| `1`–`4` | 快速预览策展色板（`4` 为浅色宣纸 `paper_sumi_light`） |
| `F3` / `F4` | 调试遥测 HUD / 录制离线 `.sigrec` 信号文件 |
| `Ctrl+Alt+Space/←/→` | 全局热键控制 |

---

## 工程结构与远程交叉编译

```text
├── Cargo.toml                  # Workspace 根配置 + Windows 原生二进制 (luma)
├── crates/
│   ├── luma-core/              # 跨平台无 GUI 纯核心（DSP/分析/歌词/CUE/曲库/色板/VM/SceneScript/治理/缓存）
│   └── luma-llm/               # 云端流式 NDJSON 导演 + 修复重试 + 专辑主题 + llama.cpp 边车 + 更新检查
├── src/                        # Windows 原生壳（DX12 6 槽位 HDR 舞台 / DisplayList UI / 音频引擎 / Win32 集成）
├── prototype/                  # M0 B 线 WebGL2 HDR + DeepSeek Flash 快速验证原型
├── scripts/                    # 远程 Linux 交叉编译初始化与一键同步构建脚本
└── 动态LLM特效音乐播放器_设计方案.md  # 总体设计与弹性框架方案（v1.3）
```

无需在本机 Windows 安装 Rust 工具链，可在远端 Linux 机器通过 `cargo-xwin` 交叉编译 Windows 原生单文件 `.exe`：

```powershell
# 1. 复制 scripts/remote-build.local.example.psd1 为 scripts/remote-build.local.psd1 并填写远端主机
# 2. 远程单元测试 / Windows MSVC Clippy 检查 / Release 编译并拉回 dist\luma.exe
.\scripts\remote-build.ps1 -Test
.\scripts\remote-build.ps1 -Check
.\scripts\remote-build.ps1 -Release
```

---

## 许可证

本项目采用 **MIT + NO CLAUDE License (`MITNC-1.0`)**，完整文本见 [LICENSE](./LICENSE)（SPDX 自定义标识：`LicenseRef-MITNC-1.0`；Rust `Cargo.toml` 使用 `license-file = "LICENSE"`）。

> 注：`MITNC-1.0` 属于 Source-Available 协议（非 OSI 认证的传统开源协议）。对于除协议第 2 条所列排除方以外的所有个人、研究团队与商业公司，均授予与 MIT 相同的免费使用、修改、分发与商用权限。
