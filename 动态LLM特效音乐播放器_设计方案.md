# 动态 LLM 特效本地音乐播放器 · 总体设计与弹性框架方案

> 版本：v1.3（融合流式渐进渲染、强默认原语与状态保持协调器思想，参考 OpenAI Intelligent UI 架构原则；修订记录见第 14 节）
> 代号建议：**Luma**（光 · 留白 · 律动）/ 内部框架名：**EFX（Elastic FX Framework，弹性特效框架）**
> 平台首发：Windows 10/11 x64（架构预留 macOS / Linux 移植层）
> 核心约束：歌词与音乐语义双驱动的动态特效、弹性可扩展框架、简洁高级的界面质感、极致运行占用。

---

## 1. 需求拆解与核心设计哲学

### 1.1 三个目标的内在张力与解法

| 表面矛盾 | 常规做法的坑 | 本方案的解法 |
| --- | --- | --- |
| LLM 生成 vs 运行占用最小 | 常驻本地大模型（多占 1–8GB 内存）；或引入 Electron/Node/Python 运行时（多占 300MB–1GB 内存） | **LLM 只当“导演”，不当“画师”**：LLM 异步产出声明式场景脚本（JSON，仅几 KB），本地 GPU 渲染器负责 60/120fps 实时画面；LLM 推理“用时加载、用完即焚” |
| 音乐/歌词契合 vs 实时性 | 逐帧调用 LLM（延迟 1–3s，永远慢半拍，费用爆炸） | **两段式全曲离线预分析 + 分析结果永久缓存 + 时间轴预生成 + 按“可闻时间”触发**：快速通道先出能量包络与节拍网格，结构/调性精分析后补；结果按音频指纹缓存，每首歌只算一次。连同带时间戳歌词发给 LLM 生成整曲“分镜脚本”，运行时以**音频设备真实播放位置**（扣除输出延迟）为时钟精确触发，而非解码时钟 |
| 弹性框架 vs 安全稳定 | 让 LLM 直接写代码/WGSL 动态编译（语法错误卡帧、着色器炸弹、安全风险）；或只给死板预设模板卡（稍换曲风就千篇一律） | **受控可组合原语 + 强审美默认 + 流式 NDJSON 协议 + 状态保持协调器**：参考 OpenAI Intelligent UI 的中间层甜点区思想——每个原语零参数即具备画廊级动态美感，LLM 仅输出有艺术意图的差量组合与符号锚点；首块流式到达（<1s）即渐进生效，协调器 diff 更新且保留用户与物理状态 |

### 1.2 “弹性”的五大设计支柱（EFX 框架核心）

1. **扩展弹性（Extensible）**：渲染原语、导演（Director）、LLM 供应商、音频解码器全部接口化、可插拔；场景由声明式 JSON 组合，不改引擎代码即可诞生新视觉。
2. **容错弹性（Resilient）**：LLM 超时、断网、返回脏 JSON、用户低配电脑、本地模型未安装——任何一环失效都自动沿降级链平滑回退，画面永不黑屏、音乐永不卡顿。
3. **资源弹性（Elastic Scaling）**：根据实时帧耗时、CPU/GPU 占用、电池供电状态、窗口是否可见，动态伸缩粒子数、后处理通道、渲染分辨率与帧率。
4. **运动弹性（Spring Dynamics）**：由 LLM 或节拍给出的参数不直接硬跳，但**按参数类型选择平滑策略**：氛围类（速度、色相、亮度基线）走“临界阻尼弹簧”，带来呼吸感；律动类（缩放脉冲、粒子爆发、光晕闪动）走“快起慢落包络”，保留鼓点冲击力——一律上弹簧会引入 50–150ms 滞后，反而丢掉节奏感。
5. **感官安全（Safe by Default）**（v1.1 新增）：舞台末端设有不可被场景脚本关闭的全局闪烁限制器，并跟随系统“减少动画”设置，见 6.3。

---

## 2. 技术选型：为了“占用最小”做的取舍

### 2.1 桌面外壳方案对比（真实量级参考，非实验室极限值）

| 方案 | 单文件/安装包体积 | 播放+特效时典型内存（私有工作集） | 界面质感上限 | 开发效率 | 结论 |
| --- | --- | --- | --- | --- | --- |
| **A. 纯 Rust 原生（winit + wgpu + 统一 DisplayList 极简 UI）** | **8–15 MB（绿色单 exe，免安装）** | **45–85 MB**（含 GPU 驱动常驻；纯净模式销毁 GPU 设备切 CPU DisplayList 后目标 25–40 MB，均以 M0 实测校准） | 高（全屏 HDR Shader + GPU 排版字形，可做出展厅级视觉；常规控件通过统一 DisplayList 自绘，IME/高 DPI/无障碍需额外投入，见 7.4） | 中 | **首选推荐**：最契合“占用最小 + 特效驱动” |
| B. Rust 核心 + Tauri 2（系统 WebView2） | 安装包 8–15 MB（依赖系统已有 WebView2） | 110–200 MB（WebView2 多进程 + 合成器开销） | 极高（HTML/CSS 排版与毛玻璃最顺手） | 高 | 备选：若把“界面开发速度”排在内存之前再选 |
| C. C++20（Win32 + D3D11/Direct2D + miniaudio） | 3–8 MB | 20–45 MB | 高 | 低（跨平台差、内存/线程安全靠人肉） | 极致极限备选，团队有资深 C++ 再考虑 |
| D. Electron / Python(PySide6) | 80–200 MB | 350 MB – 1.2 GB | 高 | 高 | **排除**，直接违背占用最小约束 |

> 说明：为何不选 Qt / Flutter Desktop？Qt 运行库 DLL 累计 30–60MB 且非全开源静态链接受限；Flutter Desktop 引擎自带 Skia+ICU 约 20–35MB 额外体积和固定开销。Rust + `wgpu` 编译为单个原生 exe，无运行库依赖，是最均衡的选择。

### 2.2 核心模块技术栈（Rust 生态精简清单）

所有依赖遵循 **`default-features = false` 按需开启** 的铁律（Rust 二进制臃肿 80% 来自默认 feature 拖家带口）。

| 子系统 | 选型 | 关键理由与瘦身手段 |
| --- | --- | --- |
| 音频解码 | `symphonia`（纯 Rust） | 只开 `mp3, flac, vorbis, aac, alac, isomp4, wav, pcm` 特性（补上 M4A 中常见的 ALAC）；不引入 FFmpeg（FFmpeg DLL 动辄 30–80MB）。注意 Symphonia 的 AAC 仅支持 LC，**不支持 HE-AAC 与 Opus**，需明确提示。APE 前移至 M4（CUE+APE 在中文无损收藏中极常见），WavPack 仍为可选插件 |
| 音频输出 | `cpal`（WASAPI 共享模式）+ `wasapi` crate / `windows-rs`（独占模式） | **cpal 不支持 WASAPI 独占模式**，独占（Bit-perfect）需自封装 `IAudioClient`；**回调线程严格只读 `rtrb` 搬运 PCM + 音量包络，零锁、零分配、零 I/O、零重采样**；播放时钟以 `IAudioClock::GetPosition` 为唯一真值源，并监听 `IMMNotificationClient` 处理拔耳机/切蓝牙热插拔 |
| 重采样与混缩 | `rubato` + 标准声道混缩 | 在**独立解码线程**完成（绝不放进音频 RT 回调）：5.1/7.1 环绕按 ITU-R BS.775 混缩至立体声，共享模式下将 44.1kHz 等非设备采样率重采样到设备混音率（多为 48kHz）；独占模式下旁路，直接切换设备采样率 |
| 无锁队列 | `rtrb` | 双路 SPSC 环形缓冲：① 解码线程 → 音频回调（主播放缓冲，含曲目边界采样戳）；② 解码线程 → 分析线程（实时 FFT 侧录）。音频 RT 回调保持纯消费端，绝不阻塞 |
| 音频分析 | `rustfft`（纯 Rust） | 2048 点 Hann 窗 FFT，跳步 512 采样（44.1kHz 下约 86 次/秒刷新）；可离线加速算全曲包络 |
| 标签与封面 | `lofty` + `image` | `lofty` 纯 Rust 读 ID3v2/MP4/Vorbis；`image` **只开 `jpeg`, `png` 两个 feature**（砍掉默认 15+ 解码格式，省数 MB 体积与编译时间），封面解码后立即缩到 256/512px |
| 编码兼容 | `encoding_rs` | 中文用户老歌 CUE / LRC 大量 GBK/Big5 编码，用它自动识别，乱码零容忍 |
| 渲染与双后端 UI | `wgpu`（仅开 `wgsl-in`）+ 极简 CPU `DisplayList` 光栅器（`softbuffer` / Win32 DIB） | DX12/Vulkan 后端；线性 `Rgba16Float` HDR 合成管线；关闭 SPIR-V 读入等无关 feature；**UI 与文字共用一套 `DisplayList`**：沉浸模式走 `wgpu`，纯净模式与桌面歌词不建/销毁 GPU 设备，由同一份 `DisplayList` 走极简 CPU 光栅化（见 4.5），避免双套 UI 维护地狱 |
| 文字渲染 | `glyphon` / `cosmic-text` | GPU 字形缓存，歌词高亮与逐字渐变极快。**严禁 `load_system_fonts()` 全量扫描系统字体**（会瞬时吃 50–100MB 内存），只手动加载 2–3 个指定字体文件；`fontdb` 开启 `memmap` 以内存映射方式加载（`msyh.ttc` 约 19MB，读进堆会直接计入私有内存）；配置 CJK 回退链：微软雅黑 → Yu Gothic（日文）→ Malgun Gothic（韩文）→ Segoe UI Symbol |
| 网络与后台任务 | `ureq`（`rustls`，关闭默认 feature）+ 2 个专职 Worker 线程 + `crossbeam-channel` + `serde` + `schemars` | 同一时刻最多只有 1 个活跃 LLM 请求，**不需要异步运行时**：去掉 tokio 可省 1–2MB 体积，也避开其 blocking 线程池（默认上限 512）；拆为 `LLM/Cache Worker` 与 `Library/IO Worker` 两条低成本通道，防止全量扫盘饿死当前歌的 LLM 请求；流式响应由 `ureq` 按行读取 SSE；本地 LLM 子进程用 `std::process` 管理；纯 Rust TLS 不引 OpenSSL DLL |
| 哈希与缓存 | `blake3` + `postcard`（紧凑二进制序列化） | 场景缓存键、索引文件序列化；**不用重型数据库**（曲库 <10 万首时用紧凑二进制索引 + 按需查询足够，省去 SQLite 固定页缓存开销）；索引写入一律“写临时文件 → flush → 原子 rename”，防止崩溃损坏；若后续需要全文搜索/多字段排序，再引入 `rusqlite`（bundled，`PRAGMA cache_size` ≤ 1MB） |
| Win32 系统集成 | `windows-rs`（按需 feature） | 调用系统自带 API：SMTC 系统媒体控制（音量面板封面/歌名/进度条联动）、全局热键、`RegisterHotKey`、DWM 窗口圆角/云母（Mica）材质（Mica 只在迷你条、设置抽屉等未被全屏画布覆盖的区域可见）——**全部零额外运行库开销** |
| 可选本地 LLM | 外部 `llama.cpp`（`llama-server.exe` 子进程边车） | **不静态链接 llama.cpp 进主程序**！主程序体积不受 1–5MB 推理库与后端 DLL 影响；需要本地模型时拉起子进程，通过 `json_schema`（内部转 GBNF 语法）约束解码保证输出必为合法 JSON，生成完立即关闭子进程释放内存 |
| 原生对话框 | `rfd`（仅 Windows 后端） | 文件/文件夹选择直接调用系统 `IFileDialog`，不自绘 |
| 崩溃诊断 | panic hook + `MiniDumpWriteDump`（经 `windows-rs`） | 本地写日志与 minidump，从不上传 |

### 2.3 编译期瘦身模板（`Cargo.toml`）

```toml
[profile.release]
opt-level = "s"          # 体积优先但不极端（"z" 会明显拖慢 FFT/解码热点）
lto = "fat"
codegen-units = 1
panic = "unwind"         # 保留 unwind：导演/沙箱层用 catch_unwind 隔离，任何解析异常都不能带崩音乐（体积约多 200–400KB）
strip = true

# Rust 的 opt-level 只能按 crate 覆盖，不存在“模块级”设置
[profile.release.package.rustfft]
opt-level = 3
[profile.release.package.rubato]
opt-level = 3
[profile.release.package.symphonia-bundle-flac]
opt-level = 3

[lints.clippy]
unwrap_used = "deny"     # 配合 unwind 隔离，从源头杜绝随手 unwrap
expect_used = "warn"

[dependencies]
image = { version = "0.25", default-features = false, features = ["jpeg", "png"] }
symphonia = { version = "0.5", default-features = false, features = ["mp3", "flac", "vorbis", "wav", "pcm", "aac", "alac", "isomp4"] }
ureq = { version = "3", default-features = false, features = ["rustls", "json"] }
rubato = "0.16"
```

> 版本号以落地时最新稳定版为准。开启 fat LTO 后，跨 crate 内联优化可能以最终产物的 opt-level 为准，按包覆盖的实际效果须用基准测试确认；若热点性能仍不足，直接对比全局 `opt-level = 3` 的体积与耗时再取舍。

> 不建议用 UPX 加壳压缩 exe：省下的 3–4MB 会换来杀毒软件误报率上升和启动时解压开销，得不偿失。

### 2.4 远程交叉编译工作流（本地留源码、远程 12 核构建）

为避免本地 Windows 安装 Rust/VS 编译工具链并占用磁盘与 CPU，开发期采用**本地存源码 + 远程 Linux 编译机交叉编译 Windows 原生 `.exe`** 的模式：

- **交叉工具链**：远程安装 `clang` / `lld` / `llvm` + Rust（按需走 `rsproxy.cn` 国内镜像）+ **`cargo-xwin`**，目标三元组 `x86_64-pc-windows-msvc`。产出原生 MSVC `.exe` 与 `.pdb` 符号，在项目 `.cargo/config.toml` 中加 `rustflags = ["-C", "target-feature=+crt-static"]` 实现免装 VC++ 运行库；如遇 SDK/Git 下载慢，可通过 `ssh -R 17897:127.0.0.1:7897` 临时借用本地代理。
- **增量同步不伤缓存**：本地 `tar` 打包纯源码（排除 `target/`、`.git/`、`dist/`、大音频与本地私有配置）传至远程临时目录，远程再由 `rsync -r --checksum --delete --exclude=target` 同步到远程工程目录。未改动文件保留原时间戳，Cargo 增量编译仅数秒，且 `target/` 永久留在远程 NVMe。
- **内存与测试分层**：远程编译机为中小内存（如 14–16GB RAM）时，日常迭代用 Debug 模式，Release 构建加 `-j 6` 防 `lto = "fat"` OOM；纯逻辑单元测试（SceneScript/VM/LRC/FFT）直接在远程 Linux 跑 `cargo test`，仅音频/GPU/UI 交互拉回本地 Windows `dist\luma.exe` 运行。
- **配套脚本**：远程一次性装环境脚本见 `scripts/setup-remote-rust.sh`，日常一键同步/检查/编译/拉回脚本见 `scripts/remote-build.ps1`（远程主机地址放于未入库的 `scripts/remote-build.local.psd1`，模板见 `scripts/remote-build.local.example.psd1`）。

---

## 3. 总体架构

采用**单进程 + 有限专用线程 + 无锁信号总线**架构，不拆多进程（多进程 IPC 本身就会增加几十 MB 常驻开销），唯一例外是可选的本地 LLM 临时子进程。

**线程预算（自有常驻线程 5–6 个；WASAPI、GPU 驱动、DWM 另会创建若干系统线程，进程总线程数目标 ≤ 20，以 M0 实测为准）**：
1. `UI/Main + Render Thread`：窗口消息循环、输入事件、UI 状态机与 wgpu/CPU DisplayList 渲染循环（初期合一更省内存；若帧率不稳再把渲染独立出来）。
2. `Audio RT Thread`：WASAPI 回调线程（MMCSS `Pro Audio` 注册，**严格只从 `rtrb` 拷贝 PCM + 淡入淡出音量包络**，零锁、零分配、零 I/O、零重采样）。
3. `Audio Decode & DSP Thread`（v1.2 显式拆分）：文件读取、Symphonia 解码、多声道混缩（5.1/7.1→2.0）、ReplayGain/LUFS 增益与软限幅、`rubato` 重采样、Gapless 曲目衔接与采样戳打点，向播放缓冲和分析缓冲双路推送 `f32` PCM。
4. `Analysis Thread`：实时 FFT（仅沉浸可见态运行）、全曲两段式离线预分析（低优先级，独立解码器实例，防抢占播放链路）。
5. `LLM & Cache Worker`（单线程）：专职云端 LLM 请求（`ureq`）、本地边车调度与场景/分析缓存读写；支持按 `play_epoch` 抢占过期任务，永不被扫盘阻塞。
6. `Library & Watch Worker`（按需/低优）：曲库目录扫描、封面缩略图生成、文件变更监听（`notify` 去抖），仅在扫库或开启目录监听时活跃。

### 3.1 分层视图

- **L0 平台与系统层**：窗口与 DirectComposition/Mica、SMTC、全局热键、系统电源状态监听、文件变更监听（`notify` 去抖）、**设备热插拔与休眠恢复状态机**（监听音频设备 `IMMNotificationClient` / `AUDCLNT_E_DEVICE_INVALIDATED` 与 GPU `SurfaceError::Lost` / TDR `DXGI_ERROR_DEVICE_REMOVED`，拔耳机/切蓝牙/休眠唤醒后保留播放进度无缝重建音频流，GPU 丢失后从场景快照重建舞台）。
- **L1 媒体核心层（Audio & Library Core）**：独立解码与 DSP 管线（解码、5.1/7.1 混缩、重采样、软限幅）、播放时钟（以 `IAudioClock` 为准，含输出延迟补偿）、播放队列（顺序/真随机预洗牌/单曲/循环）、**采样级无缝切歌（Gapless + Sample Fence）**（在播放环形缓冲打曲目边界采样戳，仅当 `IAudioClock` 真实跨过该采样点时才切换舞台、歌词与 SMTC，杜绝蓝牙/大缓冲下画面抢跑）、ReplayGain 音量归一（支持 Track/Album 双模式；无标签曲目回退使用分析缓存中的近似 LUFS 响度）、CUE 分轨解析、LRC/增强型逐字 LRC（含制作人员元信息清洗）/内嵌 SYLT 解析、封面缩略图缓存。
- **L2 信号总线（SignalBus）**：由两路信号源组成，渲染线程**每帧按“当前可闻时间” `t_audible` 取值**（不再固定 60Hz 推送，可适配 120/144Hz 屏幕）：
  - **离线轨（主）**：全曲预分析得到的节拍网格、onset、能量包络、段落边界等时间序列，按 `t_audible` 查表并线性插值，天然零延迟，与耳朵听到的声音严格对齐。
  - **实时轨（辅）**：解码侧 FFT 频谱细节，经 Seqlock 三缓冲原子读（零锁零分配）。由于解码比播放领先一个输出缓冲，用环形历史缓冲按延迟量回看对齐。
  - `t_audible = 设备播放位置(IAudioClock) − 设备附加延迟 + 用户音画偏移`。蓝牙耳机延迟可达 150–300ms，设置中提供 ±500ms 微调、“蓝牙模式”预设与 click 对拍校准工具，按输出设备 ID 记忆。
  - 信号内容：
  - 时域：RMS 响度、Peak、低频/中频/高频能量（Sub/Bass/Mid/High 4 段 + 32/64 频段对数谱）。
  - 律动：节拍脉冲 `beat_pulse`（0..1 指数衰减）、节拍包络 `beat_env`、BPM 估计值（75–155 BPM 先验抑制半速/倍速误判）、**节拍置信度 `beat_confidence`（0..1）**（古典/散板民谣/环境音乐等无稳定鼓点曲目 `< 0.4` 时自动衰减节拍触发并禁用 `beat_cut`，转为由连续能量、频谱通量 `flux` 与和声变化率驱动）、节拍相位 `beat_phase`（0..1）、onset 瞬态强度。
  - 音色：频谱质心 `centroid`（明暗度）、频谱平坦度（噪声感 vs 纯音感）、12 维色度向量 `chroma[12]` 与大小调倾向（大调明亮 / 小调忧郁的数学依据）。
  - 歌词时钟：当前行索引、行内进度 `line_progress`、逐字时间戳进度 `word_progress`（无逐字数据时由引擎估算，见第 8 节）、距下一行毫秒数、当前行纯文本长度/是否含翻译行。
  - 全曲预分析摘要（两段式：快速通道目标 ≤300ms 产出能量包络、节拍网格、置信度与近似集成响度 LUFS；精分析通道以 0.5s/节拍同步聚合帧构建 ≤500×500 自相似矩阵，联合歌词重复行聚类切出结构分段，并计算调性与 chroma；结果按 `track_id` 永久缓存）：Intro / Verse / Chorus / Bridge / Outro 能量分段边界、高潮时间点、动态范围曲线。
- **L3 弹性导演层（Director Plane，EFX 大脑）**：多种导演实现同一 `Director` 接口：
  - `LlmDirector`（云端 API，主力创意来源）
  - `LocalRuleDirector`（本地规则导演：基于音频特征 + 歌词情绪词典 + 曲风标签的程序化编排，**零网络、零额外模型，100% 离线可用**）
  - `LocalLlmDirector`（可选本地小模型边车，临时拉起/销毁）
  - `ManualDirector`（用户手动选定预设风格，锁定不自动变）
  - `HybridComposer`：把多个导演输出合并仲裁，并以弹簧插值平滑过渡。
- **L4 弹性舞台层（EFX Stage / 渲染执行器）**：解释 `SceneScript`，运行表达式绑定 VM、时间轴关键帧与歌词触发器，驱动原语层栈与 GPU 粒子模拟（Compute Shader 在显存内更新粒子，CPU 每帧只传 1 个 64–256B 的 Uniform 参数块，不往显卡搬粒子数组）。
- **L5 极简界面层（Shell UI）**：沉浸模式、迷你条与桌面歌词共享一套布局树与极简 `DisplayList`，底层按需切换 `wgpu` 与 CPU 光栅后端。

### 3.2 并发防抖、Seek 一致性与生命周期规则（v1.2 新增）

1. **防连切雪崩（`play_epoch` + Debounce）**：每次用户切歌递增全局 `play_epoch: u64`。本地规则导演 0ms 立即接管，缓存命中直接淡入；但**未命中缓存的云端 LLM 与精分析请求延迟 1.5s 触发**（确认用户未连续翻歌）。若在飞行中再次切歌，新任务抢占队列；已发出的旧请求返回后校验通过仍写入磁盘缓存（不浪费已付 Token），但因 `epoch` 不匹配绝不污染当前舞台。
2. **Seek（拖拽进度条）确定性语义**：
   - Timeline 必须支持按任意 `t_audible` **纯函数无状态求值**，禁止依赖增量状态机推进。
   - Seek 跨过区间内的历史 `cues` 一律丢弃不补放（防止从 0:10 拖到 2:30 瞬间炸出十几个爆发特效）。
   - Seek 瞬间清空 `rtrb` 旧 PCM、重置 `IAudioClock` 基准偏移，并将舞台平滑器切换为 150ms 快收敛模式，避免拖尾粘滞。
3. **跨曲 / 跨导演切换过渡**：两套 `SceneScript` 若原语槽位一致，仅靠平滑器参数渐变；若切换了原语（如 `ink_bleed` → `aurora_field`），采用**单缓冲 opacity 接力淡入淡出**（旧层 600ms 退至底色、新层接力升起），不分配双倍离屏特效纹理，显存零翻倍。

四层框架的信号流向与决策解耦结构为：**决策面（云端 LLM 导演 / 本地规则导演 / 场景磁盘缓存）→ 弹性控制面（Schema 白名单校验、Binding VM、弹性治理器）→ 舞台执行面（分策略平滑器、6 槽位 HDR 原语管线、GPU 闪烁限制器、DisplayList 歌词与 UI）**，底层由 **SignalBus 实时信号总线**（音频信号：BPM/置信度/频段能量/调性；歌词信号：行号/逐字进度）按“可闻时间”无锁取值，同时旁路供规则导演、治理器与舞台执行面读取。

---

## 4. EFX 弹性特效框架详细设计

### 4.1 核心铁律：LLM 输出“乐谱”，引擎演奏“交响乐”

把 LLM 类比成电影导演/作曲指挥：它不画每一帧，只规定——
- **美学基调（Theme）**：色板（背景色、主色、辅色、点缀色）、整体气质（静谧 / 迷幻 / 凌厉 / 温暖）、材质倾向（粒子、流光、几何、水墨、极光网格）。
- **分镜时间轴（Timeline）**：按歌曲段落（前奏/主歌/副歌/桥段/尾奏）切换或渐变参数预设，指定过渡曲线与节拍对齐方式。
- **歌词编排（Cues）**：在某句/某个词出现时触发特定视觉事件（例如唱到“雨”触发微雨粒子涟漪，唱到高音长音触发光线延展），或者为特定行指定排版动效。
- **参数映射（Bindings）**：声明画面参数如何跟随实时音频与歌词信号变化，例如 `"active_ratio": "0.2 + bass * 0.5 + beat_env * 0.3"`。
- **舞台排版（Stage Layout，v1.3 新增）**：除氛围 FX 外，LLM 还可从受控排版原语中选择歌词与信息卡的舞台构图（`gallery_center` / `editorial_left` / `minimal_bottom` / `poetic_vertical`），让整块画面成为“为这一首歌定制的智能音乐界面”，而不只是固定 UI 背后的屏保。

> **借鉴 OpenAI Intelligent UI 的四条架构原则（v1.3 新增）**：
> 1. **零参数即高级（Strong Aesthetic Defaults）**：每个内置原语都自带音乐联动默认参数——LLM 即使只写 `{"id": "bg", "type": "aurora_field"}` 不填任何 `params`，画面也已经随 `energy`/`rms`/`beat_env` 优雅呼吸。模型只需为**有艺术意图的差量**消耗 Token，既省下 40%–60% 输出 Token，又大幅降低单次生成的审美翻车率。
> 2. **流式渐进生效（Useful While Incomplete）**：不再苦等 4–7 秒整份大 JSON 生成完毕才生效。云端采用 **NDJSON 流式顺序输出**：先吐 `theme` + `base_layers`（约 120–180 tokens，**< 1.0 秒到达**即率先平滑切换色调与材质），随后按时间顺序流式吐出 `segment` 与 `cue`，边播前奏边补全副歌和全曲编排。
> 3. **状态保持协调器（State-Preserving Reconciler）**：当流式新指令陆续到达，或用户在流式过程中手动调了色板/亮度/暂停时，引擎协调器按 `layer.id` 做 Diff & Patch，**保留已有图层身份、粒子物理位置、弹簧动量与用户手动覆盖**，绝不重置或硬跳。
> 4. **熟悉语法优先（Familiar Syntax for Taste）**：坚持使用预训练模型最熟悉的 JSON/NDJSON 与 JS/GLSL 数学表达式子集，不造冷门 DSL，把 LLM 推理与后续 LoRA 微调的全部容量留给“音乐审美与编排判断”。

> **时间锚点原则（v1.1 新增）**：LLM **不输出任何毫秒数**，只引用本地分析已给出的符号锚点——段落 ID（`chorus#2`）、歌词行号（`line: 11`）、词（`word: "雨"`，可带出现序号）、相对拍偏移（`beat_offset: +1`）、过渡拍数（`beats: 4`）。引擎根据本地分析结果与当前歌词偏移，把锚点解析为具体时间。好处：① LLM 不必做算术（这是它的弱项）；② 用户调整歌词 offset 后所有 cue 自动跟随；③ 同一首歌的不同版本/剪辑之间，脚本更容易复用。

### 4.2 场景描述协议（SceneScript v2.2，强默认 + 流式 NDJSON）

持久化落盘仍为单份完整 JSON（约 1–4 KB，得益于强默认大幅瘦身）；**云端流式传输层使用按优先级排序的 NDJSON（每行一条独立 JSON 指令，由 `ureq` 按 SSE 逐行读取并喂给协调器实时生效）**：

```jsonl
{"op":"theme","version":2,"surface_mode":"dark","stage_layout":"editorial_left","mood":["nocturnal","melancholic"],"palette":{"id":"film_teal_amber_03","lightness_shift":-0.04,"temperature_shift":-0.10}}
{"op":"layers","base_layers":[{"id":"bg","type":"aurora_field"},{"id":"particles","type":"particle_drift","blend":"screen","init":{"force_mode":"curl"},"params":{"size":"1.5 + beat_env * 2.0"}}]}
{"op":"segment","segment":"intro","overrides":{"bg.speed":0.04},"transition":{"kind":"crossfade","beats":4}}
{"op":"segment","segment":"chorus#1","overrides":{"particles.swirl":"1.2 + bass * 2.5"},"transition":{"kind":"beat_cut","align":"downbeat"}}
{"op":"cue","anchor":{"line":11,"word":"雨","beat_offset":0},"action":"burst","layer":"particles","strength":0.8,"duration_beats":4}
{"op":"cue","anchor":{"line":11,"word":"雨","beat_offset":0},"action":"echo_word","text":"雨","strength":0.6,"duration_beats":6}
```

> 上例中 `aurora_field` **零参数即可直接渲染**（自带默认 `speed`/`turbulence`/`brightness` 音频绑定），`particles` 也只覆盖了 `force_mode` 与 `size` 两个差量字段；流式收到前两行（< 1s）时，协调器已立即点亮新画廊色调与粒子层，断流时已生效部分仍完整可用，绝不因末尾截断导致整首作废。落盘缓存时自动归并为标准单 JSON 文档（`theme` + `base_layers` + `timeline` + `cues`）。

**协议语义与闭集约束（v1.2 补齐）**：
- **图层唯一 `id` 与声明式 `overrides`**：`overrides` 与 `cues.layer` 引用 `base_layers[].id`（允许同类原语多实例无歧义）。每段 `timeline.overrides` 均视为相对于 `base_layers` 的**声明式覆盖**，离开该段自动插值回到 `base_layers` 基准值——这是 Seek 无状态求值的前提。
- **有限闭集 `CueAction` 与冷却保护**：只允许 6 种动作，并由引擎强制冷却时间（防止 LLM 连续堆叠导致频闪或杂乱）：
  - `burst`（粒子脉冲爆发，冷却 ≥ 2 拍）、`ripple`（涟漪/光环扩散，冷却 ≥ 2 拍）、`echo_word`（驱动 `lyric_echo` 浮现 1–4 字意象大字，取自原句核心词，冷却 ≥ 4 拍）、`palette_pulse`（点缀色短时提亮，冷却 ≥ 4 拍）、`camera_drift`（星尘/轨道慢速视差推拉，冷却 ≥ 8 拍）、`lyric_accent`（当前词/行排版强调，冷却 ≥ 1 拍）。
- **协议版本迁移**：持久化场景均带 `version` 字段；未来升级到 v3 时提供纯函数 `migrate_v2_to_v3()` 向上兼容已有缓存，绝不因引擎升级批量作废用户积累的曲库场景。

**参数三分类（v1.1 新增）**：每个原语参数在注册表里声明所属类别，Sanitizer 据此拒绝写错位置的参数：

| 类别 | 写在哪里 | 何时生效 | 能否用表达式 | 示例 |
| --- | --- | --- | --- | --- |
| 结构型 `init` | `init` | 原语创建时（切歌/切段落时重建），涉及 GPU 缓冲分配 | 否，只能常量 | `capacity`（粒子缓冲容量）、`force_mode` |
| 曲目型 `song` | `theme` / `overrides` 常量 | 整曲或整段不变 | 否 | 色板、字重、过渡类型 |
| 帧型 `frame` | `params` / `overrides` | 每帧求值写入 Uniform | 是 | `active_ratio`、`size`、`brightness` |

> 例如，粒子数量不能写成每帧变化的 `max_count` 表达式（会导致 GPU 缓冲反复重分配），而应固定 `init.capacity`，再用帧型参数 `active_ratio` 控制实际发射比例。帧型参数可以写数字，也可以写表达式字符串。

**色板以编号为主 & 深/浅画布极性匹配**：`palette.id` 引用内置的 24 组策展色板，每组色板明确标注 `surface_mode: "dark" | "light"`（如 18 组深色画廊 + 6 组浅色纸感），LLM 只能对明度、色温、点缀色饱和度做小幅偏移（各项钳制在 ±0.15 内）。当用户处于浅色纸感模式时，仅允许 `surface_mode: "light"` 兼容原语（如 `ink_bleed`、`prism_gradient`、`silk_ribbon` 减色墨迹模式），禁止发光型 `starfield_depth`/`bloom` 叠在白底上破坏观感。自由 HEX 只在“实验模式”开放，并强制在 OKLab 空间把 Chroma 压到审美区间（与第 12 节的风险应对一致）。

**安全与合法性护栏（Runtime Sanitizer）**：
- **按供应商能力分级约束**：`serde` 配置 `deny_unknown_fields`，由 `schemars` 生成 JSON Schema。供应商能力通过配置或启动探测确定：支持严格 `json_schema` 的接口直接传 Schema；只支持 `json_object` 的接口（目前不少国内模型属于这种情况，以各家最新文档为准）把精简版 Schema 写进 Prompt；本地 llama-server 用 `json_schema` → GBNF 做约束解码。**无论哪一级，引擎侧 Sanitizer 都是唯一可信的兜底。**
- 引擎收到 JSON 后执行二次白名单校验：未知 `type` 原语直接剔除；颜色格式正则校验；数值参数一律在 `[min, max]` 内钳制（Clamp）；`overrides` 的键必须匹配已声明 `layer.id` 与该原语的合法参数表；同类槽位超额原语（例如放了 2 个背景底色）自动保留首个并丢弃多余层；`init.capacity` 设硬上限（不超过当前质量档位上限）；`blend` 仅允许白名单混合模式（`normal`/`alpha`/`screen`/`add`/`multiply`）；`echo_word.text` 限 1–6 字符且必须出自对应歌词原文（禁止捏造无关文案或引用制作人员行）；表达式字符串逐条送 Binding VM 编译校验（JSON Schema 检查不到表达式内部）；锚点逐个解析，引用不存在的段落/行/词的 cue 直接剔除；`palette.id` 不在内置表中时，按 mood 回退到默认色板。
- 校验失败或超时的兜底：自动用一次轻量“修复重试”（把校验错误信息（含 VM 编译错误、无效锚点列表）回传给 LLM 让它只改错处，低温 0.1）；再失败则丢弃该字段或整份降级到本地规则导演。**任何情况下不 panic、不卡主线程。**

### 4.3 表达式绑定微型虚拟机（Binding VM）

**绝不引入 JS/Lua/Python 脚本引擎**（QuickJS 也要多吃数 MB 内存，V8 更是几十 MB 起步）。自研一个仅支持白名单变量与数学函数的栈式/RPN 微型解释器，代码量约 300–500 行，内存占用 <100 KB：

- 可用变量：`time`, `dt`, `rms`, `bass`, `low_mid`, `mid`, `high_mid`, `high`, `centroid`, `beat_pulse`, `beat_env`（快起慢落节拍包络）, `beat_confidence`（节拍置信度 0..1）, `beat_phase`, `bpm_norm`, `flux`（频谱通量，非鼓点乐曲主力信号）, `energy`, `key_major`（大调倾向 0..1）, `segment_progress`, `line_progress`, `word_progress`, `lyric_line_norm` 以及 `chroma[0..11]`。
- 可用函数与语法（严格取预训练模型最熟悉的 JS/GLSL 表达式子集）：`sin`, `cos`, `abs`, `min`, `max`, `clamp`, `mix`, `smoothstep`, `pow`, `pulse`（并兼容 `Math.sin` 等别名）以及三元条件运算符 `cond ? a : b`（如 `energy > 0.6 ? 1.2 : 0.4`）。
- 每个表达式解析一次成字节码常驻，每帧执行耗时 <0.02ms（百条绑定同时跑也远低于 0.1ms）。
- **资源与安全上限**：表达式源码 ≤ 256 字符、AST 深度 ≤ 16、字节码 ≤ 128 条；除零、`pow` 负底数、`NaN/Inf` 在求值后一律替换为该参数默认值并钳制，绝不把非有限数送进 GPU。
- 输出结果**按参数声明的平滑策略**进入平滑器（不再“一律弹簧”，以免吃掉节拍冲击感）：
  - 氛围类标量（速度、湍流、亮度基线等）：`spring` 模型（ζ≈0.85，刚度按参数敏感度配置），LLM 改参数或段落切换时丝滑过渡。
  - 律动类标量（缩放脉冲、粒子爆发、光晕闪动）：**快起慢落包络**（attack ≤ 10ms / release 120–400ms），与鼓点同步给出瞬时冲击，同时不硬跳。
  - 直通类（`beat_phase`、`line_progress` 等本身就连续的时钟量）：不做平滑。
  - 颜色参数：在 OKLab 色彩空间做插值（避免 RGB 插值中间发灰发脏，这是高级感配色的关键技术细节！）。

### 4.4 内置策展原语目录（Curated Primitives）

为保证“简洁高级”而非“土味炫光跑马灯”，架构支持原语注册扩展，**v1.0 首发内置 12 个手调策展原语**（M2 先落地 8 个核心原语覆盖全部渲染槽位，M4 补齐 12 个），每个原语声明所属槽位与支持的画布极性（`dark` / `light`）：

| 槽位 / 分类 | 原语 ID | 极性 | 视觉描述与适用音乐 |
| --- | --- | --- | --- |
| Slot 0 氛围底色（必选 1） | `aurora_field` | dark | 域扭曲 FBM 噪声极光流体，低频慢呼吸，适合氛围/流行/R&B |
| Slot 0 氛围底色（必选 1） | `ink_bleed` | dark / light | 水墨晕染与纸张微颗粒质感（程序化噪声模拟，无贴图），适合国风/民谣/钢琴 |
| Slot 0 氛围底色（必选 1） | `prism_gradient` | dark / light | 极简包豪斯式斜向柔光色带，大留白，最适合极简高级模式 |
| Slot 1 中景衬字（0–1） | `lyric_echo` | dark / light | 关键词超大字号极淡背景衬字（opacity 0.05–0.12，由 `echo_word` cue 触发），画册感 |
| Slot 2 律动主视觉（0–2） | `halo_ring` | dark / light | 非对称细线光环/轨道弧线，随频谱质心偏转、随节拍微脉冲（克制版频谱，拒绝粗柱条） |
| Slot 2 律动主视觉（0–2） | `orbital_lines` | dark / light | 3D 投影细线经纬球/丝带扭转，随中高频细腻波动，适合电子/后摇 |
| Slot 2 律动主视觉（0–2） | `particle_drift` | dark / light | GPU Compute 粒子流（curl noise 无散场驱动），支持涡旋、上升余烬、微雨下落三种力场模式；浅色模式切为墨点 |
| Slot 2 律动主视觉（0–2） | `starfield_depth` | dark | 纵深星尘/光点，节拍时产生缓慢推进的视差，副歌高潮自然开阔 |
| Slot 2 律动主视觉（0–2） | `silk_ribbon` | dark / light | 丝绸光带（沿 PCM 波形或低频包络微变形的光泽曲面），克制而高级 |
| Slot 3 场景后处理 | `bloom` | dark | 轻量双通道降采样 Bloom（仅作用于 HDR > 1.0 高亮区，**绝不作用于歌词/UI**） |
| Slot 4 定调与安全 | `film_grain_vignette` | dark / light | 极微弱胶片噪点 + 8-bit 误差抖动（消除暗部色带 banding）+ 柔和暗角 |
| Slot 5 前景文字 | `lyric_kinetic` | dark / light | 歌词动态排版：逐字模糊淡入、字距呼吸、逐字渐变涂抹（消费 `word_progress`），含背景对比度保护 |

> **为什么默认不让 LLM 直接写 WGSL？** WGSL 运行时编译（naga → DXIL）首次编译一个复杂着色器可能要 200ms–2s，且容易触发 GPU TDR 或编译错误。内置原语全部在**启动后后台按使用概率依次预编译并走驱动/wgpu PipelineCache**，切歌换效果只需切换 BindGroup 参数（<0.05ms），真正零卡顿。
>
> **原语热扩展包与共享 Token 逃生口（v1.3 新增）**：参考 Intelligent UI 的“组件库独立更新 + 共享样式逃生口”设计：① 支持从 `primitives/` 目录加载社区或官方扩展原语包（`manifest.toml` + `.wgsl` + 强审美默认参数），新增/精修视觉原语不必重新发布整个 `luma.exe`；② 二级菜单中默认关闭的“实验 WGSL 逃生口”自动注入 Luma 统一的色板 Design Tokens 与音频 Uniform，且输出仍强制流经 Slot 4 AgX Tone Mapping 与 GPU 闪烁限制器，保证画廊视觉融合与感官安全。

### 4.5 固定 6 槽位 HDR 渲染管线与统一 DisplayList（v1.2 新增）

为同时实现“展厅级画质”“文字永不糊/永不看不清”和“零双套 UI 维护成本”，舞台渲染采用固定的 **6 槽位 Render Graph + 线性 HDR 缓冲 + DisplayList 解耦**：

1. **线性 `Rgba16Float` HDR 场景合成（Slot 0 → Slot 3）**：
   - **Slot 0（背景底色，1/4–1/2 分辨率）**：低频噪声与渐变无高频细节，降分辨率渲染后双线性放大，核显省下 >50% 像素填充率。
   - **Slot 1（中景意象，1/2 分辨率）**：`lyric_echo` 衬字或柔焦封面投影。
   - **Slot 2（律动主视觉，1/2–1 分辨率）**：最多 2 个原语，按 `blend` 合成进同一张 `Rgba16Float` HDR 缓冲（1080p 仅占 ~16MB 显存）。在线性 HDR 空间内 Additive/Screen 叠加不会出现 sRGB 8-bit 常见的惨白过曝与浑浊中间灰。
   - **Slot 3（场景 Bloom，半分辨率）**：仅提取 HDR 亮度 > 1.0 的能量做轻量双通道模糊回叠。
2. **安全定调与 Tone Mapping（Slot 4，1.0 分辨率）**：
   - 先执行 **GPU 端零 Readback 闪烁限制器**（见 6.3），再以 **AgX / ACES 柔和 Tone Mapping** 压回显示色域，最后叠加微弱胶片颗粒与 8-bit 抖动，彻底消除暗部色阶断层（banding）。
3. **前景文字与可读性保护（Slot 5，始终 1.0 原生分辨率，不进 Bloom）**：
   - 歌词与控制栏区域下方叠加自适应柔和暗角/遮罩（Dynamic Scrim），依据该区域底层亮度微调遮罩透明度，确保任意动态光斑飘过时歌词对比度始终满足 **WCAG AA（≥ 4.5:1）**。
4. **统一 `DisplayList` 解耦 UI 与渲染后端（关键瘦身与减工设计）**：
   - UI 布局树与 `cosmic-text` 排版只写**一套代码**，每帧输出极简 `DisplayList`（仅含 4 种绘制指令：圆角矩形、位图/封面纹理、字形运行、裁剪框）。
   - **沉浸模式**：由 `wgpu` 后端把 `DisplayList` 作为 Slot 5 叠加在特效画布之上。
   - **纯净模式 & 桌面歌词**：彻底释放/不创建 `wgpu` GPU 设备，由同一个 ~200 行的 CPU 光栅后端（`softbuffer` 写入 Win32 DIBSection，桌面歌词走 `UpdateLayeredWindow` 预乘 Alpha）直接消费同一份 `DisplayList`！仅在歌词换行或鼠标交互时脏重绘（静态听歌每秒重绘 < 1 次，CPU < 0.2%，显存 = 0 MB），**同时彻底避开维护 Direct2D/DirectWrite 第二套 UI 引擎的工期陷阱，以及 wgpu 透明交换链的驱动兼容坑**。

---

## 5. LLM 决策链路与零等待时序设计

### 5.1 发送什么给 LLM？（小上下文、高信息密度）

**绝不传音频文件，也不传原始 PCM/大段 FFT 数组**。本地 Analysis 线程先把一首歌压缩成几百字节的“音乐指纹摘要”：

1. 歌曲元信息：歌名、歌手、专辑、年份、曲风标签（若有）、时长。
2. 歌词文本（带每行起始秒数，**经清洗器剥离制作人员元信息**）：例如 `[12.40] 窗外的雨停在第三条街`；自动标记并过滤开头的 `作词/作曲/编曲/混音/制作人/Vocal/Lyrics/Composed by` 等元信息行，**禁止其作为 `cues` 或 `echo_word` 锚点**。超长歌词截断或仅保留有效段落（普通流行歌 40–80 行约 600–1200 tokens）。**无歌词时**（纯音乐或未找到 LRC）标注 `lyrics: none`，Prompt 切换到“纯音频编排”模板，cues 改为锚定段落边界与能量峰值。
3. 音频统计摘要（本地算好）：
   - BPM 估计、**节拍置信度 `beat_confidence`**（低于 0.4 时显式提示 LLM 为自由节奏/非鼓点曲目，勿编排 `beat_cut`）、整体响度范围与近似 LUFS、频谱质心均值（偏暖/偏亮）、调性倾向（如 A minor）。
   - 结构分段表（基于 0.5s/节拍同步帧的轻量自相似矩阵 + 歌词重复行聚类切分）：例如 `intro 0-24s rms0.18 | verse#1 24-58s rms0.32 | chorus#1 58-96s rms0.68 | bridge 96-112s rms0.25 ...`。**段落 ID 与歌词行号就是 LLM 可引用的锚点表**，LLM 只能引用其中存在的 ID。
   - 全曲能量包络下采样（每秒 1 个点归一化为 0–9 整数串，如 `"233456788998776..."`，不到 300 字符即可让 LLM 看懂高潮在哪）。
4. 用户视觉偏好（可选）：喜欢的色温（暖/冷/跟随情绪）、粒子丰富度（克制/适中/绚烂）、是否启用歌词关键词意象触发。
5. 专辑主题（若已有）：同专辑已生成的 `AlbumTheme`（色板 ID、原语组合、气质词），要求本曲在其基础上做变奏，见 5.3。
6. 用户历史反馈摘要（可选）：最近若干条“喜欢/不喜欢/太闪/太素”记录压缩成 2–3 条偏好提示，见 7.3。

> **Prompt Prefix Caching 与默认思考模式关闭（v1.3 实测验证）**：
> - 系统提示词（角色规则 + 12 原语参数表 + 策展色板目录 + SceneScript v2.2 协议 + 固定 few-shot 示例）必须作为**100% 静态前缀**置顶，严禁混入动态字段。M0 B 线接入 DeepSeek `deepseek-flash` 实测稳定命中 **1280–1536 cached tokens**。
> - **关键坑位（实测发现）**：`deepseek-flash` 等新一代快速模型默认开启隐藏思考链（`reasoning_content`），会先把数百至上千 Token 耗在思考阶段导致首包视觉延迟飙升至 5–50s 甚至截断无输出。`LlmProvider` 必须显式透传关闭参数（如 `"thinking": {"type": "disabled"}`），实测关闭后 TTFB 降至 **367–1080 ms**、首包 `theme` 视觉生效降至 **756–1542 ms**、整首 NDJSON 流式完成 **3.0–3.8 s**，Sanitizer 通过率 ~100%。

> 歌词、元数据与用户灵感文本一律用定界符包裹，作为“数据”而非“指令”嵌入 Prompt。即使歌词中含有注入文本，输出仍须通过 Sanitizer，最坏情况只是一份难看但安全的场景。

单次请求预估：**动态输入约 600–1200 tokens + 静态可缓存前缀约 1500–2200 tokens，输出约 600–1000 tokens**。用 DeepSeek / 通义千问 / GLM / OpenAI 等任一 OpenAI 兼容接口的经济档模型（具体型号不写死在设计里，做成配置项，由内置评测集择优，见 M0 B 线），单次耗时通常 2–5 秒，命中前缀缓存后单曲成本约数厘人民币（且只算一次，之后永久走本地缓存）。

### 5.2 切歌后的“零黑窗”时间线

```
t = 0 ms       切歌（play_epoch += 1）。立即播放音频；舞台以「单缓冲 opacity 接力淡出 + 专辑封面主色」
               过渡；同时本地 LocalRuleDirector 在 5ms 内生成保底场景立即接管
t ≈ 5~30 ms    计算 track_id（CUE 按曲目起止区间抽样，普通文件跳过标签区抽样），同时查分析与场景缓存：
               场景命中 → 交叉淡入 LLM 场景，全流程结束（0 网络、0 Token）
               分析命中 → 舞台立即切为离线轨驱动；等待 1.5s 防抖确认未快速翻歌后发 LLM 请求
t = 30 ms      分析未命中 → Analysis 线程启动「快速通道」：独立解码器顺序解码，
               降采样到 11.025kHz 单声道，算能量包络、节拍网格、节拍置信度与近似 LUFS
               （目标 ≤300ms，受 CPU 与编码格式影响，以 M0 实测为准）
t ≤ 300 ms     快速通道完成 → 舞台切换为离线轨驱动（节拍与可闻声音精确对齐，无鼓点曲目自动转流式驱动）
t = 1.5 s      防抖窗口通过（play_epoch 未变化）→ 启动「精分析通道」（≤500 帧自相似矩阵 + 歌词聚类分段 + 调性）
               → 写入分析缓存 → 发起流式 SSE 请求（NDJSON 顺序下发）
t ≈ 2.2~3.0 s  流式第 1–2 行（theme + base_layers，仅 ~150 tokens）率先到达 → Sanitizer 逐行放行
               → **State-Preserving Reconciler 立即渐进切换画廊色调、舞台排版与主原语**（无需等全曲生成完！）
3.0 ~ 5.5 s    后续 `segment` 与 `cue` 行陆续流式到达 → Reconciler 按 layer.id 无感热补丁注入，
               保留已有粒子物理位置、弹簧动量及用户中途手动微调，流毕归并写入本地场景缓存
               （若用户中途已切歌，后台消费完或丢弃，已完整结果写缓存但不污染当前舞台）
```

### 5.3 缓存与预生成策略（把成本与延迟压到零）

- **内容标识 `track_id`（兼容 CUE 整轨）**：`blake3(音频数据包抽样 + 有效区间时长 + 采样率 + 声道数)`。
  - 借助 `symphonia` 定位真实音频数据包边界，**跳过 ID3v2 / ID3v1 / APEv2 / FLAC Padding / MP4 `moov` / MP3 Xing 头**，只对纯音频数据区均匀抽样（如 16 段 × 64KB）求哈希——改标签、换封面、改名、移文件夹均不影响命中。
  - **CUE 虚拟分轨专项处理**：整轨 CUE+FLAC 中 12 首歌共享同一物理文件，抽样必须严格限定在该轨对应的 `[cue_start_byte, cue_end_byte]` 数据区间并混入 `[cue_start_ms, cue_end_ms]`，避免整张专辑撞出同一个 `track_id`。
- **三层缓存分离**：
  1. 分析缓存 `analysis/<track_id>.bin`：节拍网格、置信度、能量包络、段落、调性、近似 LUFS。与 LLM 无关，永久有效，只在分析算法版本 `analyzer_version` 变化时失效。
  2. 场景缓存 `scenes/<track_id>/<lyrics_hash>/`：同一键下**可以并存多个版本**，每个版本的元数据记录 `prompt_version / model_id / 偏好版本 / 生成时间 / 用户评分`。换模型或升级 Prompt **不会自动作废旧场景**，默认继续用评分最高或最新的版本；用户“重新生成”时可选择覆盖或另存。
  3. 专辑主题缓存 `albums/<album_key>.json`：见下方“专辑级视觉统一”。
- **数据目录与便携模式统一规划（v1.2 新增）**：
  - 若 exe 同级存在 `portable.flag` 或 `data/` 目录，则所有路径以 `./data/` 为根（U 盘便携模式）；否则标准安装根路径为 `%LOCALAPPDATA%/Luma/`。
  - 目录结构：`config.toml`（配置） / `secrets.dpapi`（DPAPI 加密 API Key） / `library.idx`（原子 rename 写入的紧凑曲库索引） / `ledger.json`（Token 账本与每日预算） / `feedback.log`（本地反馈记录） / `cache/{analysis,scenes,albums,covers}/`（默认总 LRU 上限 **50MB**，可配置可一键清空） / `logs/`（崩溃日志与 minidump）。
- **成本护栏、限流与熔断（v1.2 新增）**：
  - **Token 账本与预算上限（Budget Cap）**：本地统计每次请求的输入/缓存命中/输出 Token 与估算开销，支持设置每日/每月上限（如默认单日 ≤ 100 首新曲生成，防止误操作批量跑库刷爆额度）；超限自动切回本地规则导演并温和提示。
  - **限流退避与熔断器（Circuit Breaker）**：收到 HTTP 429 时严格遵循 `Retry-After` 头并做指数退避；云端接口连续失败（超时/5xx/鉴权失败）达 3 次后熔断 5 分钟，期间直接走本地规则导演，避免每切一首歌都白等超时。
- **闲时预生成（Prefetch）**：用户处于 Wi-Fi/不计费网络且电脑空闲时，后台按播放队列“下一首 → 下下首”顺序提前 1 首静默生成缓存（可开关，默认开但限速并发=1，避免突发网络占用）。
- **专辑级视觉统一（v1.1 新增）**：播放某张专辑的第一首曲目时，先用一次小请求生成 `AlbumTheme`（色板 ID、主原语组合、气质词、字体风格，约 300 token）；之后同专辑曲目在 Prompt 中带上它，只生成“变奏”（段落编排、cues、参数微调）。这样同一张专辑观感统一，像一套完整的舞美；单曲输出 Token 预计再降 30–40%。`album_key = 规范化(专辑艺术家 + 专辑名 + 年份)`；合辑（Various Artists）不启用。

### 5.4 本地 LLM 边车的“用时加载、用完即焚”

如果用户有隐私顾虑想纯本地跑 LLM：
- 推荐模型：1.5–4B 级指令模型的 Q4_K_M GGUF（如 Qwen 系列小尺寸版本，约 1–2.5GB 磁盘），具体型号由内置评测集（见 M0 B 线）择优，不写死。
- **内存冲突消解**：不在播放器里常驻模型！播放时本地规则导演 + 已缓存场景完全够看；只有当播到**未缓存的新歌**且用户开启“本地 LLM 导演”时：
  1. 后台拉起 `llama-server.exe`（CPU 推理即可，无需独显常驻显存；线程数限制 2–4 防止抢音频）。
  2. 3–10 秒内生成场景 JSON：请求带上 `json_schema`（llama-server 内部转为 GBNF 语法）做**约束解码**，保证输出一定是语法合法的 JSON；并使用为小模型裁剪的 **SceneScript-Lite** 子集——只允许从预设场景模板中选择、调 ≤ 12 个数值参数、选色板编号，不让 1–4B 模型手写表达式（小模型写表达式出错率高），表达式由模板自带。
  3. 拿到 JSON 写入缓存后，**立即优雅关闭子进程**，内存归还系统。
  4. 若用户开启“闲时批量预生成曲库场景”，可设一个夜间/充电时批处理模式，集中把歌单跑完再退出模型——这样日常听歌 99% 时间内存里根本没有 LLM。
  5. **演进选项（专属微调 LoRA）**：积累数千首高质量云端导演场景与盲评高分样本后，可用消费级 8GB 显存 GPU 对 1.5B–3B 基座模型做低秩微调（LoRA），合并导出为专属 Q4_K_M GGUF 导演模型，在保持同样轻量级本地资源占用的前提下，将离线编排审美与锚点准确率逼近云端大模型。

---

## 6. 弹性调度与降级体系（Elastic Control Plane）

### 6.1 四级资源自治档位（Resource Governor）

每 0.5 秒统计一次渲染帧耗时滑动平均（EMA）、CPU 占用与系统电源状态，自动升降档（用户也可手动锁定档位）：

| 档位 | 触发条件（示例） | 粒子数上限 | 渲染分辨率比例 | 后处理 Bloom/噪点 | 帧率策略 | 典型 GPU/功耗 |
| --- | --- | --- | --- | --- | --- | --- |
| L3 极致 Ultra | 帧耗时稳定 <8ms 且插电 | 20,000 | 1.0 | 全开高质量 | 跟随刷新率（最高 120/144） | 独显/强核显 |
| L2 均衡 Balanced（默认） | 默认起始档 | 8,000 | 1.0（背景层 1/2） | 半分辨率 Bloom | 上限 60fps；场景运动量低时自适应降到 30fps | 核显流畅 |
| L1 省电 Saver | 帧耗时 >20ms 持续 3 秒，或用电池供电 | 2,500 | 0.75 | 关闭 Bloom | 上限 30fps | 低功耗轻薄本 |
| L0 静谧 Ambient | 歌词/音乐平静期 + L1 仍吃力，或窗口遮挡 | 500 | 0.5 | 仅基础混合 | 上限 15–24fps | 极低 GPU |

**特殊状态硬优化（最能省内存/CPU 的地方）**：
- **最小化或完全遮挡**：直接暂停渲染循环（跳过 `render()` 与 `Present`），音频播放照常，此时 GPU 占用降到 **0%**，CPU 占用降到 **<1%**；若开启“最小化释放图形缓存”，还可延迟释放大尺寸离屏纹理。
- **暂停播放（Paused）**：音乐暂停 10 秒后进入“呼吸待机”——只保留极缓慢的极光底噪流动，帧率降到 10fps；若 5 分钟无任何交互则完全静态画面（仅按需重绘）。
- **纯净模式（纯听歌不看特效）**：一键关闭特效画布，只留专辑封面 + 歌词。为了真正达到 ≤35MB 的目标，纯净模式会**销毁 wgpu Device/Surface 及全部 GPU 资源**（DX12 驱动常驻本身就可能占几十 MB）并**暂停实时 FFT 分析**，直接切换为 **4.5 节的统一 CPU `DisplayList` 光栅后端**（复用同一套 UI 布局与 `cosmic-text` 排版，无须维护第二套 Direct2D UI）；退出纯净模式时重建 GPU 设备（约 100–300ms，用淡入掩盖）。

### 6.2 供应商与内容降级链

```
首选链路：  场景磁盘缓存命中 ──→ 立即播放精确场景
未命中：    本地规则导演（0ms 立即接管）
              ├─ 用户允许云端 LLM ─→ 异步请求云端 API（2~5s 后平滑淡入）
              │      └─ 失败/超时(8s)/JSON校验不过 ─→ 继续使用本地规则导演（并换随机种子变化）
              └─ 用户开启本地 LLM ─→ 临时拉起 llama-server 边车
                     └─ 超时/显存内存不足/未配置路径 ─→ 回退云端或本地规则导演
```

本地规则导演本身也要做得足够好：用 12 维色度 + 频谱质心 + 歌词简易情感词库（喜/怒/哀/静/爱/夜/海/星/雨等意象映射到色板与原语权重）做确定性映射，让它离线状态下也能给出“这首悲伤钢琴曲是深蓝慢水墨，这首摇滚是暗红强几何脉冲”的合理匹配，保证**没有 LLM 这个软件也完整好用**。

### 6.3 感官安全：GPU 端零 Readback 闪烁限制器（v1.2 优化）

`beat_cut`、`burst` 和 Bloom 脉冲叠加后，在快歌里很容易变成频闪，对光敏性癫痫人群有风险，也违背“克制高级”的定位。在舞台合成的 Slot 4 加入**不可被场景脚本关闭**的限制器，且**完全在 GPU 端闭环执行，避免每帧 CPU Readback 阻塞渲染管线**：
- 轻量 Compute Shader 对当前帧做 1/16 降采样规约，计算平均相对亮度与大面积高亮占比，写入一块 GPU Storage Buffer（保存最近 1 秒帧亮度历史环形表）。
- 末端合成 Shader 读取该 Storage Buffer：参照 WCAG 2.3.1，单帧相对亮度跳变超阈值（如 10%）且面积 > 25% 记为一次闪烁事件；若过去 1 秒内计数已达 **3 次**，自动在 Shader 内对本帧施加**亮度变化率钳制（Slew-rate Limiter）**，平滑压低突增亮度，直到窗口内计数回落。
- 大面积饱和红色通道变化采用更严格的独立阈值。
- 仅在开启 F3 调试 HUD 或自动化回归测试时，才用 2 帧异步 Staging Buffer 无阻塞回读统计计数。
- 设置中提供“减少动态效果”开关，默认跟随 Windows“动画效果”系统设置（`SPI_GETCLIENTAREAANIMATION`）；开启后禁用 `beat_cut` 与 burst，只保留缓慢的氛围流动。
- 用户反馈“太闪”时，同步下调闪烁阈值与律动类参数增益（见 7.3）。

---

## 7. “简洁高级”界面与交互设计规范

### 7.1 设计哲学：画廊留白（Gallery Minimalism）

视觉参考： Teenage Engineering 的精密克制、Apple Music 的呼吸排版、Linear 的细线条层级、无印良品式的留白。**特效是空间的氛围，不是 UI 的装饰贴纸。**

**设计 Token（Design Tokens）**：
- **色彩**：界面本身严格中性——浅色纸感模式（`#F7F7F5` 米白纸感，仅启用 `surface_mode: "light"` 水墨/包豪斯兼容原语）/ 深色画廊模式（默认，`#0D0E11`，非纯黑死黑）。所有彩色只允许来自两处：**专辑封面主色**（OKLab 空间 K-Means 提取，自动过滤过暗/过亮/过灰与极端荧光像素后映射至审美区间）与**当前 LLM 色板**，且 UI 强调色仅用于进度条细线、播放键微光、歌词当前句重点色，占比不超过屏幕面积 5%。
- **字体排印（Typography）**：
  - 中西文默认直接用 Windows 系统自带字体（`Microsoft YaHei UI` + `Segoe UI Variable`，配日/韩回退链，0 字体文件打包成本；可选提供 `Inter` 等精简子集化字体包扩展下载，不假设系统已预装）。
  - 字号层级严格控制在 5 级以内：11px 辅助信息（歌手/专辑/格式标签）/ 13px 正文 / 20px 迷你标题 / 36–48px 沉浸歌词 / 64px+ 背景意象衬字。
  - 歌词当前行 100% 不透明度，相邻行 45%，再远 20%，视线聚焦自然形成纵深。
- **线条与圆角**：分割线 1px 且透明度 ≤12%；图标统一自绘 SVG 几何线性图标（1.5px 线宽，包内只有十几枚路径，总计 <15KB）；圆角统一 8px（卡片）与全圆角（播放键），不混用。

### 7.2 双形态窗口

1. **沉浸模式（Now Playing，默认主窗口）**：
   - 全屏 GPU 画布即背景（毛玻璃感全部在 Shader 里做，**不用 CSS backdrop-filter**，内存和 GPU 带宽开销天差地别）。
   - 左侧或居中偏下排布歌词（竖排 3–5 行可见，焦点行居中），右侧/角落极低存在感放置专辑小卡（180px）与曲目信息。
   - 控制栏（播放/暂停、上下曲、进度细线、音量、模式切换）**鼠标静止 2.5 秒后自动隐藏至 0 透明度**，鼠标移动或按任意键 120ms 内淡入。窗口边框采用 Windows DWM 原生圆角与深色标题栏沉浸式融合（`DWMWA_USE_IMMERSIVE_DARK_MODE`）。
2. **迷你桌面条（Mini Bar）**：
   - 约 360×68px 无边框置顶小条：左封面微缩图、中间两行滚动/省略文字 + 底部 2px 节拍微光进度线、右侧悬停才浮现的播放键。
   - 开启“桌面歌词”选项时，桌面悬浮歌词直接复用 **4.5 节的统一 CPU `DisplayList` + `UpdateLayeredWindow`**（天然支持每像素预乘 Alpha 透明与鼠标穿透 `WS_EX_TRANSPARENT`，完全独立于 wgpu 透明交换链的驱动兼容性，显存占用为 0）。
3. **快捷交互**：拖入文件/文件夹即播；右键菜单“为此曲重新生成特效”（带当前心情提示输入框，例如用户对 LLM 写一句“想要雨夜霓虹的感觉”作为自定义提示注入，满足个性化再创作！）；全局热键（Ctrl+Alt+Space 播放暂停等）与 Windows SMTC 完整支持。

### 7.3 场景反馈闭环（v1.1 新增）

“高级感”不能只靠开发者主观判断，需要用户信号持续校准：
- 沉浸模式控制栏提供极低存在感的四个反馈：**喜欢 / 不喜欢 / 太闪 / 太素**（另配快捷键）。
- 反馈写入本地 `feedback.log`（track_id、场景版本、档位、时间），从不上传。
- 生成新场景时，把近期反馈压缩成 2–3 条偏好提示注入 Prompt，并挑 1–2 份“喜欢”的场景脚本作为 few-shot 示例。
- 场景多版本缓存中，优先使用用户评分最高的版本。

### 7.4 自绘 UI 的范围控制与隐性成本（v1.1 新增）

自绘 UI 省内存，但下面这些能力必须显式规划，否则会严重拖慢进度：
- **中文输入法（IME）**：“一句话灵感”输入框依赖 winit IME 事件（预编辑串、候选框定位），需单独实现并在微软拼音、搜狗等输入法上测试。
- **原生能力优先**：文件/文件夹选择用 `rfd` 调系统对话框；设置项变多时，可考虑原生 Win32 对话框而不是自绘。
- **高 DPI**：声明 Per-Monitor DPI Aware v2，跨屏拖动时重建字形缓存。
- **无障碍**：至少为播放控制暴露 UI Automation（可借助 `accesskit`），保证读屏软件可用。

---

## 8. 本地音乐核心功能清单（不做残废播放器）

为了让软件真正日常可用，音乐本体基本功必须扎实（这些功能内存开销极小）：
- **格式支持**：MP3 / FLAC / WAV / OGG Vorbis / AAC-LC 与 ALAC（M4A）首发支持（纯 Rust Symphonia 覆盖）。**已知缺口**：Symphonia 不支持 HE-AAC（SBR/PS）与 Opus，遇到时明确提示“格式暂不支持”，不静默失败；Opus 可后续接解码插件。CUE 整轨分轨（UTF-8/GBK/Big5 编码自动识别，与同名 `.flac/.wav/.ape` 配对）。**APE 前移至 M4**（CUE+APE 是中文无损收藏的高频组合，二期才支持会劝退核心用户），WavPack 仍为可选插件。
- **歌词匹配**：优先级 `同目录同名 .lrc` > `内嵌标签(USLT/SYLT)` > `LRC 库在线下载`（可选开关，默认关闭保持纯本地隐私）。内置 **LRC 清洗器**自动标记开头的作词/作曲/编曲/混音等制作人员元信息行（仍可弱化显示，但不参与情绪词典与 `cues`/`echo_word` 锚点）。支持 `[offset:]` 偏移校准（±50ms 步进微调）、双语歌词（原文 + 翻译行交错显示开关）、增强型逐字 LRC（`<mm:ss.xx>` 标签驱动逐字渐变填充与 `word_progress` 特效绑定）。
- **无逐字时间戳时的估算（v1.1 新增，v1.2 补边界）**：绝大多数本地 LRC 只有行级时间，不处理的话 `word_progress` 相关特效大多数时候用不上。引擎按“行起止时间 + 字符权重”（汉字/假名计 1，英文按音节近似，标点计 0）线性分配时间，并对单行有效唱段施加**单字最大时长上限**（防最后一句撞上 30 秒间奏把进度条拉得很长），再用离线 onset 序列做吸附：字的起点吸附到最近的人声频段 onset，偏差超过 120ms 则放弃吸附。估算结果标记为 `estimated`，相关特效强度自动打 7 折，掩盖误差。
- **无歌词曲目**：纯音乐或找不到歌词时，歌词层隐藏，导演走“纯音频编排”模板，cues 锚定段落边界与能量峰值。
- **曲库与歌单**：文件夹树 + 扁平文件列表双视图（很多本地发烧友只认文件夹，别强推 iTunes 式专辑库）；支持 M3U8 导入导出；播放队列支持拖拽插入“下一首播放”；真随机洗牌（预生成 Fisher-Yates 队列避免连续重复同一首）。
- **音质与稳定细节**：WASAPI 共享 / 独占模式切换（独占绕开系统混音器，自动切换采样率 44.1k/48k/96k，不支持的超高采样率自动安全降采样）；5.1/7.1 多声道自动按 ITU-R BS.775 混缩至立体声；**采样级无缝切歌（Gapless + Sample Fence）**（播放缓冲打采样戳，确保音画同步在真实可闻边界切歌）；ReplayGain 支持 Track / Album 双模式，无标签曲目自动回退至分析缓存中的近似集成响度（LUFS）+ 防爆音软限幅；音量淡入淡出（切歌/暂停 50–80ms 淡变防爆音 click）；拔耳机/切换蓝牙/系统休眠唤醒自动无感重建音频流并保持进度。

---

## 9. 隐私与安全边界

- 无账号、无广告、无埋点遥测、无后台驻留更新器。
- 默认纯本地运行，唯一联网请求是用户主动开启的 LLM API 调用与可选歌词搜索。
- **三级歌词隐私模式**（设置中可选）：
  1. 完整上下文（歌名+歌手+歌词发给用户自己配置的 API 端点）——效果最好。
  2. 脱敏模式（本地先把歌词转成情绪/意象标签如 `night, rain, farewell, minor_key`，只发标签不发原句歌词）——隐私与效果折中。
  3. 纯离线模式（绝不发任何网络请求，仅用本地规则导演或本地 LLM 边车）。
- 歌词、元数据与用户灵感文本以定界符包裹后作为数据嵌入 Prompt；即使发生提示注入，输出仍须通过 Sanitizer，不具备执行任何代码或访问文件的能力。
- API Key 使用 Windows DPAPI（`CryptProtectData`，系统自带零成本）按当前用户加密存储，不明文落盘。

---

## 10. 性能与占用预算表（验收硬指标）

测试基准机建议定为**主流核显轻薄本**（如 i5-1350P / R7 7840HS 核显，16GB 内存，Windows 11），这是最容易暴露占用问题的真实环境：

| 指标 | 目标值（沉浸模式） | 目标值（纯净模式 / 最小化） | 测量方式 |
| --- | --- | --- | --- |
| 分发体积（单 exe） | ≤ 12 MB | 同左 | 文件属性 / 7z 压缩后体积记录 |
| 常驻私有工作集内存（Private Working Set） | ≤ 85 MB（典型 45–70 MB，含 GPU 驱动常驻，M0 实测后校准） | ≤ 35 MB（纯净模式已销毁 GPU 设备） | Process Explorer 查看 Private Working Set（别只看任务管理器默认列的共享内存） |
| 显存占用（VRAM Dedicated） | ≤ 120 MB（1080p 窗口，含单张 `Rgba16Float` HDR 缓冲） | **0 MB**（纯净模式已销毁 GPU 设备，最小化可释放离屏缓冲） | 任务管理器 → 详细信息 → 添加“专用 GPU 内存”列 |
| 音频播放 CPU 占用（解码 FLAC） | ≤ 1.5% 单核 | 同左 | Performance Monitor `Process % Processor Time` |
| FFT 与特征提取 CPU 占用 | ≤ 2% 单核 | **0%**（纯净模式与最小化直接暂停实时 FFT） | 同上 |
| 渲染 CPU 帧提交耗时 | 平均 ≤ 1.5 ms/帧 | ≈ 0 ms | 内置 `Instant::now()` 计时 HUD（调试快捷键 F3 显示） |
| 冷启动到可播放时间 | ≤ 350 ms | — | 热缓存启动，不扫全量曲库阻塞启动 |
| 音画同步误差 | 节拍视觉事件与可闻鼓点偏差 ≤ ±20 ms（有线耳机/内置扬声器） | — | 等间隔 click 测试曲 + 高速摄像或光电传感器对拍 |
| 闪烁限制 | 任意 1 秒窗口内大面积闪烁 ≤ 3 次 | — | 渲染帧亮度日志离线统计 |
| 进程总线程数 | ≤ 20（自有 5–6 个 + 驱动/系统线程） | 同左 | Process Explorer 的 Threads 页 |
| 音频 underrun | 12 小时连续播放 0 次；拔插耳机/休眠唤醒 1s 内自动恢复 | 同左 | 音频回调内原子计数器 + F3 HUD + 热插拔回归脚本 |
| 歌词可读性 | 任意动态特效叠加下对比度 ≥ 4.5:1（WCAG AA） | 同左 | 离屏回归采样歌词区背景亮度与字色计算 |
| 磁盘缓存增长 | 默认上限 50 MB（LRU 自动淘汰） | — | 缓存目录大小审计 |

---

## 11. 分阶段实施路线图（M0–M4）

建议按“先把不占内存的听歌体验立住，再叠特效，最后接 LLM”的顺序推进，每一步都有能跑的成品和可量化验收线：

### M0 · 技术验证 Spike + 价值验证原型（约 1.5–2 周，两条线并行）
- 目标：① 验证最小技术栈能否达标；② **尽早验证核心价值假设——“LLM 导演的画面明显优于本地规则导演”**。v1.0 要到 M3 才验证这一点，如果假设不成立，前面几周的投入方向就错了。
- **A 线 · 技术 Spike**：`winit` 开窗 + `wgpu`（`Rgba16Float` HDR + AgX Tone Mapping）画全屏 Shader + **独立 Decode 线程**（`symphonia` + `rubato` 44.1k→48k 重采样）经 `rtrb` 喂给纯消费型 `cpal` Audio RT 回调 + `rustfft` 驱动颜色与粒子；用 `IAudioClock` 推算可闻时间驱动节拍闪动。专项验证：① wgpu DX12 在 Intel/AMD/NVIDIA 上的常驻内存与销毁重建耗时；② 统一 CPU `DisplayList` + `UpdateLayeredWindow` 桌面歌词与纯净模式零显存表现；③ `IMMNotificationClient` 拔耳机/切蓝牙自动恢复与蓝牙延迟上报值可信度。
- **B 线 · 价值原型**：用 Python 或网页（WebGL/WebGPU）快速做一个 SceneScript 解释渲染器 + 3–4 个原语，离线跑 20 首覆盖民谣/电子/古典（散板无鼓点）/摇滚/国风/纯音乐的**评测集**：同一首歌分别由规则导演与 LLM 导演生成，盲评打分。同时验证静态前缀 Prompt Caching 命中率、迭代锚点协议与色板表，并在评测集上比较候选模型的 JSON 合法率、锚点有效率与评分，选出默认模型。
- **验收（A 线）**：播放 96kHz FLAC 无爆音且音频回调零分配（`assert_no_alloc` 通过）；Private Working Set <70MB（记录各 GPU 厂商实测值，据此校准第 10 节预算）；纯净模式销毁 GPU 设备后显存归零；单 exe 体积 <10MB；节拍闪动与 click 测试音对拍误差 ≤ ±20ms；拔插耳机自动恢复播放无崩溃。
- **验收（B 线）**：盲评中 LLM 导演胜率 ≥ 65%，否则调整产品重心（如强化规则导演与手动风格库，LLM 降为可选增强）；Prompt v1 与 SceneScript v2.1 协议冻结。
- 若 wgpu 占用超预期，评估退回原生 D3D11（`windows-rs` 调 `D3DCompile`，用系统自带 `d3dcompiler_47.dll`，连 naga 编译器都不用打包，二进制可再省 3–4MB）。

### M1 · 纯粹好用的极简播放器 MVP（约 3 周）
- 内容：独立 `Audio Decode & DSP Thread`（含 5.1/7.1 混缩、重采样、`rtrb` 主缓冲）、播放队列（顺序/洗牌/单曲）、播放时钟/音画偏移设置、音频设备热插拔与休眠恢复、进度拖拽 seek、音量、MP3/FLAC/WAV/OGG/M4A(AAC-LC/ALAC) 解码、封面缩略图缓存、LRC/逐字 LRC（含制作人员元信息清洗）解析与同步滚动、歌词偏移微调、CUE 分轨（含 GBK）、文件夹拖放、M3U8 导入导出、SMTC 系统媒体控制、全局热键、**统一 `DisplayList` 极简 UI**（沉浸/迷你/纯净/桌面歌词四态共享布局，纯净与桌面歌词走 CPU 光栅）、DWM 圆角深色融合、字体手动加载（memmap + CJK 回退链）、IME 文本输入、`rfd` 原生文件对话框、崩溃日志与 minidump。
- **验收**：纯净模式常驻内存 ≤35MB；10 万文件目录索引不卡 UI（后台分页流式读取）；LRC 双语与偏移正确；冷启动 <350ms。

### M2 · EFX 弹性特效框架内核（离线先行，约 3 周）
- 内容：SignalBus 离线/实时双轨总线（含节拍检测、75–155 BPM 先验、`beat_confidence`、`flux`、频谱质心、12 维 chroma）；两段式全曲预分析器（含近似 LUFS、≤500 帧 SSM 结构分段、CUE 区间安全 `track_id` 与分析缓存）；SceneScript v2.1 的 serde/schemars 模型、版本迁移框架与 Sanitizer 钳制器；Binding VM（RPN 字节码与安全护栏）；参数三分类与分策略平滑器；OKLab 颜色混合与封面主色提取；**6 槽位线性 `Rgba16Float` HDR 渲染管线 + AgX/ACES Tone Mapping + 动态 Scrim 对比度保护**；首发 8 个核心原语覆盖全部槽位（aurora/ink/prism/halo/particle/lyric_echo/lyric_kinetic/bloom+grain）；Seek 无状态 Timeline 求值与 6 种 `CueAction` 冷却触发器；`LocalRuleDirector` 离线规则导演；资源治理器四档位、单缓冲跨曲接力过渡与最小化停渲染；**GPU 端零 Readback 闪烁限制器**；逐字时间估算（含间奏截断）；F3 调试 HUD；SignalBus 录制/回放工具。
- **验收**：不接任何 LLM、断网状态下，切换不同曲风（民谣/电子/古典无鼓点/摇滚）画面风格与律动明显不同且高级；狂拖进度条 Seek 无 cue 爆炸、无跳变；L0–L3 档位切换生效；在 M0 评测集上，规则导演的盲评均分不低于 B 线原型的同类结果；全曲闪烁与歌词对比度统计达标。

### M3 · LLM 导演接入与缓存闭环（约 2 周）
- 内容：`LlmProvider` trait 与 OpenAI 兼容适配器（独立 `LLM & Cache Worker`，永不被扫库阻塞）；音乐指纹摘要格式化器（消费 M2 分析缓存）；**静态前缀 Prompt Caching 模板**与 few-shot 示例；`play_epoch` 1.5s 防抖与异步预生成流水线（本地导演立即接管 → 结果平滑接管）；Blake3 三层缓存 LRU 与闲时下一首预取；**Token 账本、预算上限、429 退避与连续失败熔断器**；三级隐私模式；“为此曲重新生成（支持用户输入一句话灵感）”；失败自动修复重试与降级；供应商能力分级（json_schema / json_object / Prompt 内嵌 Schema）；符号锚点解析器（含 `echo_word` 校验）；专辑主题 AlbumTheme；场景多版本缓存与反馈闭环。
- **验收**：断网/错 Key/API 超时/429 限流/连续狂切 20 首歌场景下无黑屏、无卡死、无多余 Token 浪费；同一首歌（含整轨 CUE 分轨与改标签后）第二次播放 0 网络请求立即命中场景；静态前缀命中云端 Prefix Cache；单曲 LLM 平均动态 Token 成本符合预算。

### M4 · 极致打磨与本地模型扩展（约 3 周）
- 内容：补齐剩余 4 个原语（达成 12 原语完整目录）与浅色纸感 `surface_mode: "light"` 全套调色精修；GPU TDR / `SurfaceError::Lost` 恢复验证；可选 `llama.cpp` 边车本地 LLM（临时拉起/用完销毁，GBNF 约束解码 + SceneScript-Lite，预留 LoRA 微调模型加载入口）；APE 解码插件；可选夜间曲库批量预生成向导；WASAPI 独占模式（自封装 IAudioClient）；ReplayGain Track/Album + 近似 LUFS 兜底与采样栅栏无缝切歌（Gapless Sample Fence）收尾；系统托盘常驻开关；便携模式（`portable.flag` / `data/` 统一根目录）。
- **验收**：全指标对照第 10 节预算表通过；连续播放 12 小时内存无泄漏（RSS 增长 <5MB）、无音频 underrun。

> **工期说明**：v1.1 合计约 13–14 周（单人全职）。比 v1.0 的 9 周更符合自绘 UI、音频、GPU、LLM 四条线同时推进的实际情况；多人并行时可拆分 A/B 线与 UI/引擎。

### 贯穿全程 · 测试、诊断与发布（v1.1 新增）

- **模糊测试**：`cargo-fuzz` 覆盖 SceneScript 反序列化 + Sanitizer、Binding VM 编译与求值、LRC/CUE 解析器（含畸形编码），纳入 CI 夜间任务。
- **确定性回放**：SignalBus 可录制为 `.sigrec`（离线轨 + 实时轨 + 歌词时钟），配合固定随机种子离屏渲染关键帧，用感知哈希做视觉回归对比。
- **黄金测试与自动化红队测试（v1.3 增强）**：用一组“脏 JSON / 截断 NDJSON”样本测试 Sanitizer 与 Reconciler；并引入自动化对抗红队测试套件（含提示注入恶意歌词、伪造 `echo_word` 刷屏、试图通过高频 `burst` 绕过闪烁限制的载荷），验证任何恶意或失控 LLM 输出都无法破坏安全护栏。
- **静态约束**：`clippy::unwrap_used = deny`；在调试构建中用 `assert_no_alloc` 检测音频回调路径上的堆分配。
- **诊断**：panic hook 写本地日志 + minidump（不上传）；F3 HUD 显示 underrun 计数、可闻时间偏差、闪烁限制器触发次数。
- **发布**：exe 做代码签名（否则 SmartScreen 会拦截“未知发布者”，绿色单 exe 尤其如此）；不常驻更新器，但提供“检查更新”按钮（仅在用户点击时请求一次版本清单）。

---

## 12. 主要风险与应对预案

| 风险 | 影响 | 应对 |
| --- | --- | --- |
| LLM 返回的配色丑、俗艳（高饱和红配绿、紫配黄） | 破坏“简洁高级”核心卖点 | **色板不由 LLM 完全自由发挥**：Prompt 只让 LLM 给 3 个情绪关键词与色温倾向，引擎内置 24 组大师级低饱和色板（莫兰迪、胶片电影色调、孟菲斯低纯度版），LLM 选色板编号 + 微调明度/色温偏移；实验模式下才允许自由 HEX，并强制在 OKLab 空间拉低 Chroma 至审美区间（已落实为 SceneScript v2.1 的 `palette.id` 机制，见 4.2） |
| 全曲离线预分析抢 CPU 导致切歌瞬间爆音 | 音质受损（播放器大忌） | 分析线程设 `THREAD_PRIORITY_BELOW_NORMAL`；音频回调走 MMCSS 高优先级；分析读取独立解码器实例（绝不在实时播放解码器里 seek 偷读）；**不用 `sleep(2ms)` 做细粒度限速**——Windows 默认计时精度约 15.6ms，每 20ms PCM 睡一次会让 4 分钟歌曲的分析膨胀到数分钟；改为按大块（如每 2–3 秒 PCM）处理后 `yield`，配合低线程优先级交给调度器；分析结果按 track_id 永久缓存，每首歌只分析一次 |
| wgpu 首次启动 Pipeline 编译造成切歌卡顿 | 首次触发新原语时掉帧 | 原语固定 12 个 → **启动后在后台按使用概率依次预编译全部原语 Pipeline**（单个复杂着色器首编可能达数百 ms，配合驱动着色器缓存与 wgpu PipelineCache，二次启动近乎瞬时；默认场景所需原语优先编译），之后切任何 LLM 编排都只是参数组合，零编译 |
| 字体全量加载吃内存 | RSS 暴涨 50–100MB | 手动从 `C:\Windows\Fonts\msyh.ttc` / `segoeui.ttf` 加载指定文件进 `fontdb`，绝不调用 `load_system_fonts()`；以 `memmap` 方式加载，避免 19MB 的 ttc 计入私有内存 |
| 用户把“动态生成特效”理解为“每一秒画面都不一样、AI 实时画视频” | 预期偏差 | 在首屏引导与文档中说明产品定位：**AI 实时导演的灯光舞美系统（舞台灯光/材质/排版随音乐歌词实时呼吸）**，而非文生视频播放器——后者本地算力与内存根本不在一个数量级。若未来想加 AI 视频片段，也应作为“外部预生成视频纹理层”挂载，不进核心内存预算 |
| 自绘 UI 排版细节费时 | 开发进度拖延 | 克制 UI 范围：只做“沉浸歌词 + 播放控制 + 极简列表”三个界面，列表用虚拟滚动（只渲染可见 30 行），不做复杂多标签页设置中心，设置用一个窄侧边抽屉解决；另见 7.4 的 IME/DPI/无障碍清单 |
| 蓝牙耳机/外置 DAC 输出延迟大且设备上报不准 | 画面节拍明显抢拍，“契合感”崩塌 | 播放时钟以 `IAudioClock` 为准 + 音画偏移微调与“蓝牙模式”预设；提供 10 秒 click 校准小工具（用户按键对拍，自动算偏移），按输出设备 ID 记忆 |
| “LLM 导演更好看”的核心假设不成立 | 产品差异化失效 | M0 B 线用评测集盲评先行验证；不成立则重心转向高质量规则导演 + 手动风格库，LLM 降为可选增强 |
| 快歌中节拍特效形成频闪 | 光敏风险、观感廉价 | 6.3 全局闪烁限制器（不可被脚本关闭）+ 跟随系统“动画效果”设置 |
| 多数歌曲没有逐字时间甚至没有歌词 | 歌词驱动特效覆盖率低 | 第 8 节逐字估算 + 无歌词纯音频编排模板 |
| 云端供应商不支持严格结构化输出 | 脱粒 JSON 比例高 | 能力分级 + Sanitizer 兜底 + 修复重试；评测集持续跟踪各模型合法率 |
| 拔插耳机/切蓝牙/休眠唤醒/GPU TDR 重置 | 播放突然无声、卡死或黑屏 | L0 设备恢复状态机：监听 `IMMNotificationClient` 与 `SurfaceError::Lost`，保留当前进度无缝重建音频流与 GPU 舞台 |
| 用户连切十首歌或拖拽进度条（Seek） | 狂烧 API Token、后台排队堵死、跳过区间内十几个 cue 同时炸开 | `play_epoch` + 1.5s 防抖 + Token 预算上限 + 熔断器；Timeline 纯函数无状态求值，Seek 丢弃历史 cue 并 150ms 快收敛 |
| 高亮特效飘到歌词背后或浅色模式叠发光原语 | 歌词看不清、白底画面惨白杂乱 | 6 槽位 HDR 管线（Slot 5 歌词不进 Bloom + 动态 Scrim 对比度 ≥ 4.5:1）；色板与原语区分 `dark`/`light` 极性 |
| 古典钢琴/散板民谣被强行打拍子，或整轨 CUE 撞缓存键 | 舒缓乐曲乱闪、整张专辑 12 首歌共用一个场景 | 引入 `beat_confidence < 0.4` 自动切连续流式驱动；CUE 分轨按起止区间抽样计算 `track_id` |
| 维护 wgpu + Direct2D 两套 UI 导致工期失控 | 纯净模式与沉浸模式样式分裂、开发量翻倍 | 4.5 节统一 `DisplayList` 抽象：一套 UI 与 `cosmic-text` 排版，仅底层 200 行分别对接 `wgpu` 与 CPU `softbuffer`/DIB |

---

## 13. 一句话总结架构决策

> **用 Rust 原生单进程（5–6 个自有常驻线程，解码与音频 RT 严格分离）把播放器本体压到 35–70MB 内存、纯净模式零显存、单个 10MB 左右免安装 exe；用统一 `DisplayList` 让沉浸、迷你、纯净与桌面歌词共享一套极简 UI；让 LLM 借静态前缀缓存产出受白名单与符号锚点约束的 JSON“舞美总谱”，由 6 槽位线性 HDR 原语引擎结合离线节拍/置信度、实时 FFT 与逐字歌词时钟去演绎；以 `IAudioClock` 可闻时钟对齐音画，并通过分策略平滑、四级资源治理、GPU 零回读闪烁限制器与预算熔断，保证任何机器、任何曲风、任何网络下都稳定、顺滑、高级、安全。**

---

## 14. 修订记录

### v1.3（2026-12-29，融合 OpenAI Intelligent UI 架构思想）

| 类别 | 修订内容 | 涉及章节 |
| --- | --- | --- |
| 强默认与省 Token | 引入“零参数即高级（Zero-Prop Aesthetic Defaults）”，每个原语自带音乐联动默认绑定，LLM 只需输出差量覆盖，单曲输出 Token 再省 40%–60% | 1.1、4.1、4.2 |
| 流式渐进与协调器 | SceneScript v2.2 采用优先级排序的 **NDJSON 流式传输**（`theme`+`layers` 首包 <1s 即生效，断流仍保留已生效部分）；引入 **State-Preserving Reconciler** 按 `layer.id` 做 Diff & Patch，流式增量更新时保留粒子动量与用户手动微调 | 1.1、4.1、4.2、5.2 |
| 智能舞台排版 | 新增 `stage_layout` 受控排版原语（`gallery_center` / `editorial_left` / `minimal_bottom` / `poetic_vertical`），让 LLM 统筹氛围 FX 与歌词舞台构图 | 4.1、4.2 |
| 熟悉语法与扩展性 | Binding VM 补齐三元条件 `?:` 与 `Math.*` 别名贴合预训练熟悉度；新增 `primitives/` 原语包热加载机制与自动注入 Design Tokens/安全管线的实验 WGSL 逃生口；补充自动化对抗红队测试 | 4.3、4.4、11 |

### v1.2（2026-12-29，工程落地深化）

| 类别 | 修订内容 | 涉及章节 |
| --- | --- | --- |
| 音频管线修复 | 显式拆分 `Audio Decode & DSP Thread`（解码、5.1/7.1 混缩、ReplayGain/LUFS、`rubato` 重采样、双路 `rtrb` 推流），将 `Audio RT Thread` 彻底解放为纯消费零分配回调；补齐 Gapless Sample Fence 与拔耳机/切蓝牙/休眠恢复状态机 | 2.2、3、3.1、8、10、12 |
| 并发与 Seek | 拆分 `LLM & Cache Worker` 与 `Library & Watch Worker` 防扫盘饿死 LLM；新增 `play_epoch` + 1.5s 防抖；明确 Timeline 纯函数无状态 Seek、历史 cue 丢弃与单缓冲跨曲接力过渡 | 2.2、3、3.2、5.2、12 |
| 渲染管线与 UI 统一 | 定义固定 6 槽位线性 `Rgba16Float` HDR Render Graph（AgX/ACES Tone Mapping + Slot 5 歌词不进 Bloom + 动态 Scrim 对比度 ≥ 4.5:1）；用**统一 `DisplayList`**（一套 UI + `cosmic-text`，底层切换 `wgpu` 与 CPU `softbuffer`/`UpdateLayeredWindow`）取代双套 Direct2D UI 与 wgpu 透明交换链；明确深/浅画布极性兼容 | 2.1、2.2、4.4、4.5、6.1、7.1、7.2、11 |
| GPU 零回读安全 | 闪烁限制器升级为纯 GPU 端 Compute 规约 + Storage Buffer 历史环 + 合成端 Slew-rate Limiter，消除每帧 CPU Readback 管线停顿 | 6.3 |
| 协议 v2.1 与 MIR | 补齐图层 `id`/`blend`/`opacity`、6 种有限闭集 `CueAction` 与冷却、`echo_word` 闭环及协议版本迁移函数；引入 `beat_confidence` + `flux` 适配无鼓点古典/散板曲目、75–155 BPM 先验、≤500 帧 SSM；修复 CUE 虚拟轨 `track_id` 撞键问题；LRC 清洗制作人员行 + 间奏单字时长上限；无 ReplayGain 时用近似 LUFS 兜底 | 3.1、4.2、4.3、5.1、5.3、8 |
| LLM 经济与演进 | Prompt 严格拆分 100% 静态前缀以命中 Prefix Cache；新增 Token 账本、预算上限、429 退避与连续失败熔断器；统一标准安装与便携 `data/` 目录结构；补充本地 1.5B–3B LoRA 专属导演微调演进路径 | 5.1、5.3、5.4、11 |
| 远程交叉编译 | 新增 2.4 远程 Ubuntu 12 核 `cargo-xwin` 交叉编译工作流（`rsproxy.cn` 镜像 + `rsync --checksum` 增量同步 + `-j 6` 内存约束）及配套脚本 `scripts/setup-remote-rust.sh`、`scripts/remote-build.ps1` | 2.4 |
| 一致性清理 | 修正 1.2 标题与条目数不符、7.1 残留非自带字体 `Inter`、10 节纯净模式 FFT 占 0%、统一 12 原语口径（M2 落 8 个 / M4 补齐）、消除 M2/M3 分析器重复描述 | 1.2、4.4、7.1、10、11 |

### v1.1（2026-12-29，评审修订）

| 类别 | 修订内容 | 涉及章节 |
| --- | --- | --- |
| 音画同步 | 引入“可闻时间”`t_audible`（IAudioClock − 设备延迟 + 用户偏移）；SignalBus 改为离线轨主、实时轨辅，每帧取值，适配高刷屏；蓝牙校准 | 1.1、3.1、10、12 |
| 音频栈纠错 | cpal 不支持独占模式 → 独占改用 `wasapi`/`windows-rs`；新增 `rubato` 重采样；补 ALAC，注明 HE-AAC/Opus 缺口；APE 前移至 M4 | 2.2、8、11 |
| 分析流程 | 两段式分析（快速通道 + 精分析），分析结果按 track_id 永久缓存；去掉会因 Windows 计时精度膨胀的 `sleep(2ms)` 限速 | 3.1、5.2、12 |
| 协议 v2 | LLM 只输出符号锚点不写毫秒；色板改 `palette.id` + 偏移；参数三分类（init/song/frame），`max_count` 改为 `init.capacity` + `active_ratio`；修正示例中未定义的 `chroma_norm` | 4.1、4.2、4.3 |
| 平滑策略 | 氛围类弹簧 / 律动类快起慢落包络 / 时钟类直通；VM 增加长度、深度、NaN/Inf 护栏 | 1.2、4.3 |
| LLM 约束 | 供应商能力分级（json_schema / json_object / Prompt 内嵌）；本地模型 GBNF 约束解码 + SceneScript-Lite；模型型号改为配置 + 评测择优；提示注入定界 | 4.2、5.1、5.4、9 |
| 缓存 | track_id 跳过标签区；分析/场景/专辑三层缓存；场景多版本并存，换模型不自动作废 | 5.3 |
| 新功能 | 专辑级视觉统一 AlbumTheme；场景反馈闭环；逐字时间估算与无歌词编排；全局闪烁限制器 | 5.3、6.3、7.3、8 |
| 工程健壮性 | `panic = "unwind"` + catch_unwind 隔离 + `unwrap_used = deny`；opt-level 改 `"s"` 并按 crate 覆盖；去掉 tokio/reqwest 改 `ureq`；索引原子写入；字体 memmap + CJK 回退链；minidump | 2.2、2.3、3 |
| 占用与性能 | 纯净模式销毁 GPU 设备改用 Direct2D；低频背景层低分辨率渲染；L2 自适应 30fps；预算表新增音画同步/闪烁/线程数/underrun 指标 | 4.4、6.1、10 |
| UI | IME、高 DPI、无障碍、原生对话框；Mica 适用范围；桌面歌词透明窗口列入 M0 验证 | 2.2、7.2、7.4 |
| 路线图 | M0 增加 B 线价值原型与评测集盲评；各阶段工期修正为合计约 13–14 周；新增测试、诊断与发布（代码签名、手动检查更新） | 11、12 |

### v1.0（2026-12-29）

- 初始规划稿。

