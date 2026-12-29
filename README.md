# Luma Music (`luma-music`)

[![License: MITNC-1.0](https://img.shields.io/badge/License-MITNC--1.0-red.svg)](./LICENSE)

**Luma** 是一款面向 Windows 10/11（架构预留跨平台）的轻量级本地音乐播放器，内置 **EFX（Elastic FX Framework）弹性特效框架**，以 **“LLM 只当导演、本地 GPU 当画师”** 为核心原则，结合歌词语义与音频特征驱动画廊级克制动态视觉，同时将运行占用压到极致。

> 当前状态：**架构设计已升级至 v1.3（融合流式渐进渲染与强默认原语思想）**，M0 技术验证 Spike 已就绪并支持远程 Linux 交叉编译。

---

## 核心特性（规划）

- **极致轻量单文件**：纯 Rust 原生单进程（`winit` + `wgpu` + `symphonia` + `rubato` + `cosmic-text`），目标单 exe ≤ 12 MB、沉浸播放私有内存 45–85 MB、纯净模式销毁 GPU 设备（0 MB 显存，≤ 35 MB 内存）。
- **LLM 导演 + 受控原语舞台（参考 OpenAI Intelligent UI 原则）**：每个原语零参数即具备画廊级动态美感，LLM 仅流式输出差量 NDJSON 指令（`SceneScript v2.2`：符号时间锚点 + 策展色板编号 + 白名单表达式 + 舞台排版构图），首块 < 1s 渐进生效，由状态保持协调器（Reconciler）驱动本地 6 槽位线性 HDR（`Rgba16Float` + AgX/ACES）引擎渲染，支持离线规则导演零延迟接管。
- **精确音画同步与感官安全**：基于 `IAudioClock` 可闻时间对齐离线节拍网格与实时 FFT（含蓝牙延迟校准与无鼓点 `beat_confidence` 适配）；内置 GPU 端零 Readback 全局闪烁限制器（WCAG 2.3.1）与歌词动态对比度保护罩（≥ 4.5:1）。
- **统一 `DisplayList` 极简 UI**：沉浸模式、迷你桌面条、纯净模式与桌面歌词共享一套布局树与 `cosmic-text` 排版，按需切换 `wgpu` 与极简 CPU 光栅后端。
- **扎实本地播放基本功**：MP3 / FLAC / WAV / OGG / M4A(AAC-LC/ALAC) + CUE（自动识别 UTF-8/GBK/Big5）+ LRC/逐字 LRC 估算 + 采样栅栏无缝切歌（Gapless）+ ReplayGain/LUFS + WASAPI 共享/独占模式 + SMTC 系统媒体控制。

---

## 文档与脚本

- 总体设计与弹性框架方案（v1.2）：[动态LLM特效音乐播放器_设计方案.md](./动态LLM特效音乐播放器_设计方案.md)
- 远程 Linux 交叉编译 Windows `.exe` 环境初始化脚本：[scripts/setup-remote-rust.sh](./scripts/setup-remote-rust.sh)
- 本地保留源码、远程一键增量同步与编译脚本：[scripts/remote-build.ps1](./scripts/remote-build.ps1)（复制 [scripts/remote-build.local.example.psd1](./scripts/remote-build.local.example.psd1) 为 `scripts/remote-build.local.psd1` 填入你的远程编译机信息）

---

## 许可证

本项目采用 **MIT + NO CLAUDE License (`MITNC-1.0`)**，完整文本见 [LICENSE](./LICENSE)（SPDX 自定义标识：`LicenseRef-MITNC-1.0`；Rust `Cargo.toml` 使用 `license-file = "LICENSE"`）。

> 注：`MITNC-1.0` 属于 Source-Available 协议（非 OSI 认证的传统开源协议）。对于除协议第 2 条所列排除方以外的所有个人、研究团队与商业公司，均授予与 MIT 相同的免费使用、修改、分发与商用权限。
