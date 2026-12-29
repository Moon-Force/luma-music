# Luma Music (`luma-music`)

[![License: MITNC-1.0](https://img.shields.io/badge/License-MITNC--1.0-red.svg)](./LICENSE)

**Luma** 是一款面向 Windows 10/11（核心逻辑跨平台解耦）的轻量级本地音乐播放器，内置 **EFX（Elastic FX Framework）弹性特效框架**，以 **“LLM 只当导演、本地 GPU 当画师”** 为核心原则，结合歌词语义与音频特征驱动画廊级克制动态视觉，同时将运行占用压到极致。

> 当前版本：**`v1.0.0-rc1`（M0–M4 全量功能已工程落地、远程交叉编译并通过实机与云端实调验证）**

---

## 实测交付指标（Windows x64 Release）

| 指标 | 设计目标 | `v1.0.0-rc1` 实测 |
|---|---|---|
| 单文件 Release `.exe`（静态 CRT，零外置 DLL，含系统 WebView2 绑定 + DX12 兜底） | ≤ 13 MB | **12.46 MB** |
| 纯净模式（`P` / `--pure`）私有内存 / 显存 | ≤ 35 MB / 0 MB | **销毁 WebView2 · 0 MB VRAM** |
| 沉浸模式 WebView2 HTML/Canvas2D 沙盒舞台 + 音频桥接 | 稳定流畅 | **60–113 FPS · Rust 宿主机 ~61 MB** |
| 云端 DeepSeek Flash KV Prefix Cache 命中率 | 高复用 | **80%–94.5%**（新曲 87–90% · 同曲换灵感 93.9% · 修复 94.5%） |
| 音频实时输出欠载（Audio Underruns） | 0 | **0** |
| `luma-core` + `luma-llm` 单元 / 真实歌曲多意象 / 沙盒安全测试 | 全通过 | **31/31 + 4 首真实歌曲 100% 覆盖实调通过** |
| `cargo xwin clippy`（`unwrap_used = "deny"`） | 0 错误 / 0 告警 | **0 错误 / 0 告警** |

---

## 核心特性

### 1. 音频播放与精准音画同步 (`src/audio.rs`, `crates/luma-core`)
- **独立解码 & DSP 线程 + 纯消费 RT 回调**：Symphonia 无锁解码（MP3 / FLAC / WAV / OGG / M4A AAC-LC / ALAC / PCM + CUE 分轨起止范围 + 外置 APE 插件回退）、5.1/7.1 ITU-R BS.775 下混、ReplayGain (Track/Album) + 离线近似 LUFS 兜底 + 软限幅、`rubato` 重采样、**Gapless Sample Fence** 采样栅栏无缝切歌。
- **WASAPI 共享与独占探测 + 蓝牙对拍校准**：支持 `cpal` 热插拔自动重建恢复、`wasapi` 独占模式探测与按音频设备持久化存储的音画延迟偏移（`[` / `]` + 10s Click 校准源）。
- **两段式离线分析 + 实时双轨 SignalBus**：2048 点 Hann FFT（Parseval 平方和 5 频带 + 32 对数频带 + 12 维 Chroma + Krumhansl 调性 + `beat_confidence` 无鼓点置信度 + 曲式自动分段），纯净模式或最小化时自动暂停实时 FFT（0% CPU）。

### 2. OpenAI Intelligent UI 开放式 HTML/Canvas2D 沙盒视觉舞台 (`assets/web/stage.html`, `crates/luma-core/src/canvas.rs`, `src/webview_ui.rs`)
- **无限适配任意新场景（零代码重编译）**：在 Windows 系统自带 Edge WebView2（`wry 0.58`，单文件仅增 0.42 MB）内以孤立无同源 `<iframe sandbox="allow-scripts">` 托管双层画布舞台：
  - **底层 `LumaFX`（14 种电影级光学氛围）**：新海诚多景深渐变雨幕 (`rain_parallax`)、f/1.4 镜头柔焦散景 (`city_bokeh`)、96 段宋代天青水墨远山 (`mist_mountains`)、丝绸光带 (`silk_waves`)、体积耶稣光束 (`light_shafts`)、熔金余烬火花 (`ember_fire`)、无描边羽化散景爱心 (`bokeh_hearts`)、3D 翻滚双色花瓣 (`petals_3d`)、飘雪 (`snow_bokeh`)、漫天秋叶 (`leaves_drift`)、长尾流星与十字星芒 (`meteor_shower`)、水波浮光 (`water_shimmer`)、柔光光冕星月 (`celestial_orb`)、暖光天灯 (`lantern_glow`)。
  - **透明叠层开放式 `html_scene`（HTML/SVG/Canvas2D）**：遇到任何前所未有的新题材（如宋代宣纸荷塘锦鲤、深海发光水母与海底焦散、赛博雨夜高架东京电车、复古黑胶唱机），LLM 直接在 2–3 秒内编写受限 `render_js(ctx, w, h, audio, t, theme, fx)` 与声明式 SVG/CSS，经 Rust + 浏览器双重安全清洗与严格禁外网 CSP 沙盒实时渲染，异常自动熔断回退 `LumaFX`。
- **KV-Cache 极致友好与流式安全护栏**：静态 Prefix Cache 系统提示 + 按变更频率严格分层的动态 User Prompt（`FEEDBACK → ALBUM THEME → TRACK DATA/32桶能量/无冗余时间戳歌词 → USER INSPIRATION`）+ 多轮 `[system, user, assistant, user]` 低温 `0.1` 修复重试 + HTTP Keep-Alive 连接池，实测 DeepSeek Flash KV Cache 命中率达 **80%–94.5%**；支持专辑首曲零额外请求派生 `AlbumTheme` 与本地 `custom_mood` 隔离缓存。

### 3. 现代 HTML/CSS WebView2 沉浸前端 + 纯净模式双引擎 (`assets/web/`, `src/webview_ui.rs`, `src/win32.rs`)
- **沉浸模式（系统原生 WebView2，无需打包 Electron）**：融合 Apple Music 与椒盐音乐画廊排版，原生 `in oklab` 色彩混合与 `backdrop-filter` 毛玻璃、原生 `<dialog>` 创作/队列/设置抽屉、自适应深色画廊与浅色宣纸 `color-scheme`、超大黑胶/专辑封面投影、裸浮点击跳转双语歌词、原生中文 IME 自由创作与本曲 AI 歌词分镜点击跳转；若目标机缺失 WebView2 运行时则自动无缝回退至内置 DX12 + `egui 0.31` 舞台。
- **全格式真实歌词识别**：自动识别 **UTF-16 LE/BE / UTF-8 / GBK / Big5**，兼容标准 LRC、QQ/酷狗 `[mm:ss:xx]` 冒号百分秒、网易云 `±150ms` 偏差双语与单行 `原文 / 译文`、SRT 字幕、无时间戳内嵌纯文本歌词；支持同目录及 `lyrics/` 子目录去序号模糊匹配并遍历全部内嵌音频标签，自动隐藏制作人员/平台水印噪音行。
- **纯净模式（0 MB 显存）**：一键（`P` / `--pure`）彻底销毁 WebView2 与 DX12 设备并回退 `cosmic-text` memmap 字体 CPU 光栅直出（0 显存）；完整支持迷你桌面条、桌面歌词、`notify` 曲库监听、M3U8 导入导出、DPAPI 密钥加密、DWM 圆角、系统托盘、全局热键与便携模式。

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

# 直接用一句话让 AI 现场自由组合 SVG / 粒子舞台（支持内置合成器或任意本地音乐）
.\dist\luma.exe --prompt="一头发光蓝鲸缓缓游过璀璨星河与流星云海"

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

## 工程结构与零污染交叉编译（Docker 容器 / 远端 Linux）

```text
├── Cargo.toml                  # Workspace 根配置 + Windows 原生二进制 (luma)
├── crates/
│   ├── luma-core/              # 跨平台无 GUI 纯核心（DSP/分析/歌词/CUE/曲库/色板/VM/SceneScript/Canvas IR/治理/缓存）
│   └── luma-llm/               # 云端流式 NDJSON 导演 + 修复重试 + 专辑主题 + llama.cpp 边车 + 更新检查
├── src/                        # Windows 原生壳（DX12 6 槽位 HDR 舞台 / egui 0.31 + SVG 矢量舞台 / 音频引擎 / Win32 集成）
├── docker/                     # 本地零宿主机污染 Docker 交叉编译镜像定义 (Dockerfile.builder)
├── prototype/                  # M0 B 线 WebGL2 HDR + DeepSeek Flash 快速验证原型
├── scripts/                    # 本地 Docker 构建脚本 (docker-build.ps1) 与远端 Linux 交叉编译脚本 (remote-build.ps1)
└── 动态LLM特效音乐播放器_设计方案.md  # 总体设计与弹性框架方案（v1.3）
```

### 方式一：本地 Docker 零污染容器编译（推荐，无需在 Windows 安装 Rust / VS / LLVM）

所有工具链与编译缓存完全隔离在 Docker 镜像和命名卷中，不在本机目录生成 `target/` 垃圾：

```powershell
# 一键完成核心单元测试、Windows MSVC Clippy 检查与 Release 单文件构建（输出 dist\luma.exe）
.\scripts\docker-build.ps1 -Test -Check -Release

# 如需彻底回收磁盘空间，一键清空镜像与缓存卷（零宿主机残留）
.\scripts\docker-build.ps1 -Clean
```

### 方式二：远端 Linux 机器交叉编译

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
