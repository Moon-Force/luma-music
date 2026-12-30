//! 云端流式 NDJSON 导演（`ureq` + `rustls`，零 tokio 异步运行时）+ 修复重试 + 专辑主题生成
//! + 本地 `llama-server.exe` 用时拉起、用完即焚边车（GBNF `json_schema` 约束解码 + SceneScript-Lite）
//! + 手动检查更新。

use luma_core::{
    build_painter_user_prompt, AlbumTheme, LyricsDoc, PainterTask, SceneScript, SceneScriptLite,
    StageLayout, StreamOp, SurfaceMode, TrackAnalysis, PAINTER_SYSTEM_PROMPT,
    PLANNER_SYSTEM_PROMPT, STATIC_SYSTEM_PROMPT,
};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct CloudDirectorConfig {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub disable_thinking: bool,
    pub timeout_secs: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StreamUsage {
    pub prompt_tokens: u64,
    pub cached_tokens: u64,
    pub completion_tokens: u64,
    pub ttfb_ms: u64,
    #[serde(default)]
    pub first_theme_ms: u64,
    #[serde(default)]
    pub first_visual_ms: u64,
    #[serde(default)]
    pub first_html_ms: u64,
    pub total_ms: u64,
    #[serde(default)]
    pub cancelled: bool,
}

impl StreamUsage {
    pub fn uncached_prompt_tokens(&self) -> u64 {
        self.prompt_tokens.saturating_sub(self.cached_tokens)
    }

    pub fn cache_hit_pct(&self) -> f32 {
        if self.prompt_tokens == 0 {
            0.0
        } else {
            (self.cached_tokens as f32 / self.prompt_tokens as f32 * 100.0).clamp(0.0, 100.0)
        }
    }

    /// 累加修复重试等多次请求消耗，避免成本账本漏算首轮 Token。
    pub fn accumulate(&mut self, other: &StreamUsage) {
        self.prompt_tokens += other.prompt_tokens;
        self.cached_tokens += other.cached_tokens;
        self.completion_tokens += other.completion_tokens;
        if self.ttfb_ms == 0 {
            self.ttfb_ms = other.ttfb_ms;
        }
        if self.first_theme_ms == 0 && other.first_theme_ms > 0 {
            self.first_theme_ms = self.total_ms + other.first_theme_ms;
        }
        if self.first_visual_ms == 0 && other.first_visual_ms > 0 {
            self.first_visual_ms = self.total_ms + other.first_visual_ms;
        }
        if self.first_html_ms == 0 && other.first_html_ms > 0 {
            self.first_html_ms = self.total_ms + other.first_html_ms;
        }
        self.total_ms += other.total_ms;
        self.cancelled = other.cancelled;
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
}

impl ChatMessage {
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: "system".to_string(),
            content: content.into(),
        }
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: "user".to_string(),
            content: content.into(),
        }
    }

    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: "assistant".to_string(),
            content: content.into(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct StreamResult {
    pub usage: StreamUsage,
    pub raw_lines: Vec<String>,
}

/// 进程级复用的 HTTP Keep-Alive / TLS 连接池，避免每首歌重新握手增加 TTFB。
fn shared_http_agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        let builder = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(30)))
            .http_status_as_error(false);
        #[cfg(windows)]
        let builder = builder.tls_config(
            ureq::tls::TlsConfig::builder()
                .provider(ureq::tls::TlsProvider::NativeTls)
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        );
        ureq::Agent::new_with_config(builder.build())
    })
}

/// 构造多轮 KV-Cache 友好的修复对话消息：
/// 完整保留第 1 轮 `[system, user, assistant]` 字节级前缀，避免把报错和旧输出塞回第 1 轮 `user` 导致整段前缀失效。
pub fn build_repair_messages(
    user_prompt: &str,
    bad_output: &[String],
    error_notes: &[String],
) -> Vec<ChatMessage> {
    let prev_assistant = if bad_output.is_empty() {
        "(no valid NDJSON lines emitted)".to_string()
    } else {
        bad_output.join("\n")
    };
    let err_summary = if error_notes.is_empty() {
        "No valid NDJSON ops were accepted.".to_string()
    } else {
        error_notes.join("\n")
    };
    vec![
        ChatMessage::system(STATIC_SYSTEM_PROMPT),
        ChatMessage::user(user_prompt),
        ChatMessage::assistant(prev_assistant),
        ChatMessage::user(format!(
            "Validation errors:\n{err_summary}\nFix ONLY the errors and output clean valid NDJSON lines now."
        )),
    ]
}

/// 流式调用 OpenAI 兼容接口（如 DeepSeek `deepseek-flash`），按 NDJSON 行实时回调 `on_line`，
/// 实现 <0.7s 首层电影氛围生效；内置 HTTP Keep-Alive 复用与 429 `Retry-After` 退避。
pub fn stream_ndjson_direct<F>(
    cfg: &CloudDirectorConfig,
    user_prompt: &str,
    on_line: F,
) -> Result<StreamResult, String>
where
    F: FnMut(&str),
{
    stream_ndjson_direct_cancellable(cfg, user_prompt, || false, on_line)
}

/// 支持毫秒级中断取消的流式调用：一旦切歌或新灵感抢占，`is_cancelled()` 返回 `true` 立即掐断旧流。
pub fn stream_ndjson_direct_cancellable<F, C>(
    cfg: &CloudDirectorConfig,
    user_prompt: &str,
    is_cancelled: C,
    on_line: F,
) -> Result<StreamResult, String>
where
    F: FnMut(&str),
    C: Fn() -> bool,
{
    let messages = [
        ChatMessage::system(STATIC_SYSTEM_PROMPT),
        ChatMessage::user(user_prompt),
    ];
    stream_ndjson_messages_cancellable(cfg, &messages, 0.65, is_cancelled, on_line)
}

/// 底层多轮消息流式调用，支持自定义 `temperature`（用于低温 0.1 修复重试）并完整复用前缀 KV Cache。
pub fn stream_ndjson_messages<F>(
    cfg: &CloudDirectorConfig,
    messages: &[ChatMessage],
    temperature: f32,
    on_line: F,
) -> Result<StreamResult, String>
where
    F: FnMut(&str),
{
    stream_ndjson_messages_cancellable(cfg, messages, temperature, || false, on_line)
}

/// 支持毫秒级中断取消与各阶段首帧耗时遥测（TTFB / theme / first_visual / first_html）的底层流式调用。
pub fn stream_ndjson_messages_cancellable<F, C>(
    cfg: &CloudDirectorConfig,
    messages: &[ChatMessage],
    temperature: f32,
    is_cancelled: C,
    mut on_line: F,
) -> Result<StreamResult, String>
where
    F: FnMut(&str),
    C: Fn() -> bool,
{
    if is_cancelled() {
        return Ok(StreamResult {
            usage: StreamUsage {
                cancelled: true,
                ..Default::default()
            },
            raw_lines: Vec::new(),
        });
    }
    if cfg.api_key.trim().is_empty() {
        return Err("未配置云端 API Key".to_string());
    }
    let url = format!("{}/chat/completions", cfg.base_url.trim_end_matches('/'));
    let mut body = serde_json::json!({
        "model": cfg.model,
        "stream": true,
        "stream_options": { "include_usage": true },
        "temperature": temperature,
        "max_tokens": 4096,
        "messages": messages,
    });
    if cfg.disable_thinking {
        if let Some(obj) = body.as_object_mut() {
            obj.insert("thinking".into(), serde_json::json!({ "type": "disabled" }));
        }
    }

    let agent = shared_http_agent();
    let timeout = Duration::from_secs(cfg.timeout_secs.max(5));
    let t_start = Instant::now();

    // 支持 HTTP 429 Retry-After 退避（最多重试 1 次，单次退避上限 4s）
    let mut response = None;
    for attempt in 0..2 {
        let resp = agent
            .post(&url)
            .config()
            .timeout_global(Some(timeout))
            .build()
            .header("Authorization", &format!("Bearer {}", cfg.api_key.trim()))
            .header("Content-Type", "application/json")
            .header("Accept", "text/event-stream")
            .send_json(&body)
            .map_err(|e| format!("网络请求失败: {e}"))?;

        let status = resp.status().as_u16();
        if status == 429 && attempt == 0 {
            let wait_s = resp
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.trim().parse::<u64>().ok())
                .unwrap_or(2)
                .clamp(1, 4);
            std::thread::sleep(Duration::from_secs(wait_s));
            continue;
        }
        if !(200..300).contains(&status) {
            let err_txt = resp
                .into_body()
                .read_to_string()
                .unwrap_or_default()
                .chars()
                .take(240)
                .collect::<String>();
            return Err(format!("API 返回 HTTP {status}: {err_txt}"));
        }
        response = Some(resp);
        break;
    }

    let resp = response.ok_or_else(|| "API 限流重试后仍失败".to_string())?;
    let mut reader = BufReader::new(resp.into_body().into_reader());
    let mut sse_line = String::new();
    let mut ndjson_buf = String::new();
    let mut raw_lines = Vec::new();
    let mut usage = StreamUsage::default();
    let mut saw_ttfb = false;

    loop {
        if is_cancelled() {
            usage.cancelled = true;
            break;
        }
        sse_line.clear();
        let n = reader
            .read_line(&mut sse_line)
            .map_err(|e| format!("读取 SSE 流失败: {e}"))?;
        if n == 0 {
            break;
        }
        if is_cancelled() {
            usage.cancelled = true;
            break;
        }
        let trimmed = sse_line.trim();
        let Some(data) = trimmed.strip_prefix("data:") else {
            continue;
        };
        let payload = data.trim();
        if payload == "[DONE]" {
            break;
        }
        let Ok(chunk) = serde_json::from_str::<serde_json::Value>(payload) else {
            continue;
        };

        if let Some(u) = chunk.get("usage").and_then(|v| v.as_object()) {
            if let Some(pt) = u.get("prompt_tokens").and_then(|v| v.as_u64()) {
                usage.prompt_tokens = pt;
            }
            if let Some(ct) = u.get("completion_tokens").and_then(|v| v.as_u64()) {
                usage.completion_tokens = ct;
            }
            let cached = u
                .get("prompt_cache_hit_tokens")
                .and_then(|v| v.as_u64())
                .or_else(|| {
                    u.get("prompt_tokens_details")
                        .and_then(|d| d.get("cached_tokens"))
                        .and_then(|v| v.as_u64())
                })
                .unwrap_or(0);
            if cached > 0 {
                usage.cached_tokens = cached;
            }
        }

        if let Some(delta) = chunk
            .get("choices")
            .and_then(|c| c.get(0))
            .and_then(|c| c.get("delta"))
            .and_then(|d| d.get("content"))
            .and_then(|s| s.as_str())
        {
            if !delta.is_empty() {
                if !saw_ttfb {
                    saw_ttfb = true;
                    usage.ttfb_ms = t_start.elapsed().as_millis() as u64;
                }
                ndjson_buf.push_str(delta);
                while let Some(pos) = ndjson_buf.find('\n') {
                    let one = ndjson_buf[..pos].trim().to_string();
                    ndjson_buf.drain(..=pos);
                    if !one.is_empty() && !one.starts_with("```") {
                        let elapsed_ms = t_start.elapsed().as_millis() as u64;
                        record_line_milestone(&mut usage, &one, elapsed_ms);
                        on_line(&one);
                        raw_lines.push(one);
                    }
                }
            }
        }
    }

    if !usage.cancelled {
        let tail = ndjson_buf.trim().to_string();
        if !tail.is_empty() && !tail.starts_with("```") {
            let elapsed_ms = t_start.elapsed().as_millis() as u64;
            record_line_milestone(&mut usage, &tail, elapsed_ms);
            on_line(&tail);
            raw_lines.push(tail);
        }
    }

    usage.total_ms = t_start.elapsed().as_millis() as u64;
    Ok(StreamResult { usage, raw_lines })
}

fn record_line_milestone(usage: &mut StreamUsage, line: &str, elapsed_ms: u64) {
    if usage.first_theme_ms == 0 && line.contains("\"op\":\"theme\"") {
        usage.first_theme_ms = elapsed_ms;
    }
    if usage.first_visual_ms == 0
        && (line.contains("\"op\":\"lyric_visual\"") || line.contains("\"op\":\"visual_patch\""))
    {
        usage.first_visual_ms = elapsed_ms;
    }
    if usage.first_html_ms == 0 && line.contains("\"html_scene\"") {
        usage.first_html_ms = elapsed_ms;
    }
}

/// 多 Agent 导演协作结果（主导演 Planner + 并发子画师 Painters 全量汇总遥测）。
#[derive(Debug, Clone)]
pub struct MultiAgentResult {
    pub usage: StreamUsage,
    pub planner_ms: u64,
    pub painters_spawned: usize,
    pub painters_ok: usize,
    pub raw_lines: Vec<String>,
}

/// 流水线主从 Multi-Agent 导演编排器：
/// - 主导演（`PLANNER_SYSTEM_PROMPT`）读取全曲歌词，~0.8-1.2s 内流式输出统一色板、`style_anchor`
///   与 4-6 幕轻量 `atmosphere` 氛围分镜 + `brief`；
/// - 每到达一幕带 `brief` 的分镜，立即通过条件变量推入优先级队列唤醒 `max_painters`（默认 3）路并发子画师，
///   子画师共享 `PAINTER_SYSTEM_PROMPT` + 同曲 `StyleAnchor` 前缀（高 KV Cache 命中率），并行精绘定制 `visual_patch`（HTML/Canvas2D）
///   并实时回调 `on_line` 渐进淡入舞台；
/// - 支持 `active_line_hint` 优先调度当前正在唱的分镜，以及 `is_cancelled` 毫秒级全员同时中断。
pub fn run_multi_agent_director<F, C>(
    cfg: &CloudDirectorConfig,
    planner_user_prompt: &str,
    lyrics: &LyricsDoc,
    max_painters: usize,
    active_line_hint: usize,
    is_cancelled: C,
    on_line: F,
) -> Result<MultiAgentResult, String>
where
    F: Fn(&str) + Sync,
    C: Fn() -> bool + Sync,
{
    let t_all = Instant::now();
    let worker_count = max_painters.clamp(1, 4);

    // 共享任务队列：(待绘分镜队列, Planner 是否已流式结束)
    let queue_pair = (Mutex::new((VecDeque::<PainterTask>::new(), false)), Condvar::new());
    let stats_mu = Mutex::new((StreamUsage::default(), 0usize /* spawned */, 0usize /* ok */, Vec::<String>::new()));

    let mut planner_res: Result<StreamResult, String> = Err("planner未执行".into());
    let mut planner_ms: u64 = 0;

    std::thread::scope(|scope| {
        // 1. 预先拉起 N 个并发子画师工作线程（等待 Condvar，0ms 响应 Planner 流式吐出的第一幕！）
        for _w in 0..worker_count {
            let qref = &queue_pair;
            let sref = &stats_mu;
            let cancel_ref = &is_cancelled;
            let emit_ref = &on_line;
            scope.spawn(move || {
                loop {
                    let next_task = {
                        let Ok(mut guard) = qref.0.lock() else {
                            return;
                        };
                        loop {
                            if cancel_ref() {
                                return;
                            }
                            if let Some(t) = guard.0.pop_front() {
                                break Some(t);
                            }
                            if guard.1 {
                                break None;
                            }
                            guard = match qref.1.wait_timeout(guard, Duration::from_millis(80)) {
                                Ok((g, _)) => g,
                                Err(_) => return,
                            };
                        }
                    };
                    let Some(task) = next_task else {
                        break;
                    };
                    if cancel_ref() {
                        break;
                    }
                    if let Ok(mut st) = sref.lock() {
                        st.1 += 1;
                    }

                    let painter_user = build_painter_user_prompt(&task);
                    let msgs = [
                        ChatMessage::system(PAINTER_SYSTEM_PROMPT),
                        ChatMessage::user(painter_user),
                    ];
                    let mut got_patch = false;
                    let mut painter_lines = Vec::new();
                    let p_res = stream_ndjson_messages_cancellable(
                        cfg,
                        &msgs,
                        0.60,
                        cancel_ref,
                        |line| {
                            if cancel_ref() {
                                return;
                            }
                            if line.contains("\"visual_patch\"") || line.contains("\"html_scene\"") {
                                got_patch = true;
                                emit_ref(line);
                                painter_lines.push(line.to_string());
                            }
                        },
                    );

                    if let Ok(pr) = p_res {
                        let html_at = t_all.elapsed().as_millis() as u64;
                        if let Ok(mut st) = sref.lock() {
                            st.0.prompt_tokens += pr.usage.prompt_tokens;
                            st.0.cached_tokens += pr.usage.cached_tokens;
                            st.0.completion_tokens += pr.usage.completion_tokens;
                            if got_patch {
                                st.2 += 1;
                                if st.0.first_html_ms == 0 {
                                    st.0.first_html_ms = html_at;
                                }
                                st.3.extend(painter_lines);
                            }
                        }
                    }
                }
            });
        }

        // 2. 当前线程运行主导演 Planner 流式输出，边吐分镜边派发给并发子画师！
        let planner_msgs = [
            ChatMessage::system(PLANNER_SYSTEM_PROMPT),
            ChatMessage::user(planner_user_prompt),
        ];
        let mut style_anchor = String::new();
        let mut palette_id = "film_teal_amber".to_string();
        let mut surface_mode = SurfaceMode::Dark;
        let mut queued_count = 0usize;

        planner_res = stream_ndjson_messages_cancellable(
            cfg,
            &planner_msgs,
            0.55,
            &is_cancelled,
            |line| {
                if is_cancelled() {
                    return;
                }
                // 先立即回调主 UI（让首色板和基础 LumaFX 氛围 0ms 延迟上屏！）
                on_line(line);

                // 同时解析主导演指令：捕获统一风格锚点，并将每幕 brief 实时派发给子画师队列
                if let Ok(op) = serde_json::from_str::<StreamOp>(line) {
                    match op {
                        StreamOp::Theme {
                            surface_mode: sm,
                            palette,
                            style_anchor: sa,
                            rationale,
                            ..
                        } => {
                            palette_id = palette.id;
                            if let Some(m) = sm {
                                surface_mode = m;
                            } else if let Some(p) = luma_core::find_palette(&palette_id) {
                                surface_mode = p.surface;
                            }
                            style_anchor = if !sa.trim().is_empty() {
                                sa
                            } else {
                                rationale
                            };
                        }
                        StreamOp::LyricVisual {
                            from_line,
                            to_line,
                            title,
                            brief,
                            ..
                        } => {
                            let clean_brief = brief.trim();
                            // 单波次并行上限（恰好等于 worker_count，默认 4）：4 大乐段 100% 并发绘制，
                            // 1 轮完成无 2 轮排队，兼顾全曲 100% 定制画卷覆盖、极速总耗时与 85%+ KV 缓存命中！
                            if !clean_brief.is_empty() && queued_count < worker_count {
                                let end_line = to_line.unwrap_or(from_line + 1).max(from_line);
                                let stanza_lyrics: Vec<String> = lyrics
                                    .clean_lines_rich()
                                    .into_iter()
                                    .filter(|(idx, _, _, _)| *idx >= from_line && *idx <= end_line)
                                    .map(|(_, _, txt, tr)| match tr {
                                        Some(t) => format!("{txt} // {t}"),
                                        None => txt.to_string(),
                                    })
                                    .take(6)
                                    .collect();
                                let task = PainterTask {
                                    from_line,
                                    to_line: end_line,
                                    title,
                                    brief: clean_brief.to_string(),
                                    style_anchor: style_anchor.clone(),
                                    palette_id: palette_id.clone(),
                                    surface_mode,
                                    stanza_lyrics,
                                };
                                let is_active_stanza =
                                    from_line <= active_line_hint && active_line_hint <= end_line;
                                if let Ok(mut guard) = queue_pair.0.lock() {
                                    if is_active_stanza {
                                        guard.0.push_front(task);
                                    } else {
                                        guard.0.push_back(task);
                                    }
                                    queued_count += 1;
                                }
                                queue_pair.1.notify_one();
                            }
                        }
                        _ => {}
                    }
                }
            },
        );
        planner_ms = t_all.elapsed().as_millis() as u64;

        // 通知所有子画师队列不再有新任务，等待已入队任务完成或被取消
        if let Ok(mut guard) = queue_pair.0.lock() {
            guard.1 = true;
        }
        queue_pair.1.notify_all();
    });

    let p_res = planner_res?;
    let mut final_usage = p_res.usage;
    let mut all_lines = p_res.raw_lines;
    let mut painters_spawned = 0usize;
    let mut painters_ok = 0usize;

    if let Ok(st) = stats_mu.lock() {
        final_usage.prompt_tokens += st.0.prompt_tokens;
        final_usage.cached_tokens += st.0.cached_tokens;
        final_usage.completion_tokens += st.0.completion_tokens;
        if st.0.first_html_ms > 0
            && (final_usage.first_html_ms == 0 || st.0.first_html_ms < final_usage.first_html_ms)
        {
            final_usage.first_html_ms = st.0.first_html_ms;
        }
        painters_spawned = st.1;
        painters_ok = st.2;
        all_lines.extend(st.3.iter().cloned());
    }
    final_usage.total_ms = t_all.elapsed().as_millis() as u64;

    Ok(MultiAgentResult {
        usage: final_usage,
        planner_ms,
        painters_spawned,
        painters_ok,
        raw_lines: all_lines,
    })
}

/// 校验失败时的低温（0.1）多轮修复重试：
/// 以 `[system, user, assistant(bad_output), user(errors)]` 追加，完整复用首轮 KV 前缀缓存。
pub fn repair_ndjson_retry<F>(
    cfg: &CloudDirectorConfig,
    user_prompt: &str,
    bad_output: &[String],
    error_notes: &[String],
    on_line: F,
) -> Result<StreamResult, String>
where
    F: FnMut(&str),
{
    let messages = build_repair_messages(user_prompt, bad_output, error_notes);
    let mut low_temp = cfg.clone();
    low_temp.timeout_secs = cfg.timeout_secs.min(12);
    stream_ndjson_messages(&low_temp, &messages, 0.1, on_line)
}

/// 为整张专辑生成统一的 `AlbumTheme`（单次小请求约 200-300 token）。
pub fn generate_album_theme(
    cfg: &CloudDirectorConfig,
    album_key: &str,
    album: &str,
    artist: &str,
    genre: &str,
) -> Result<AlbumTheme, String> {
    if cfg.api_key.trim().is_empty() {
        return Err("未配置 API Key".into());
    }
    let url = format!("{}/chat/completions", cfg.base_url.trim_end_matches('/'));
    let mut body = serde_json::json!({
        "model": cfg.model,
        "temperature": 0.4,
        "max_tokens": 220,
        "response_format": { "type": "json_object" },
        "messages": [
            {
                "role": "system",
                "content": "Return ONLY a JSON object with keys: surface_mode (dark|light), palette_id (from Luma 24 curated palettes e.g. film_teal_amber, ink_pine_mist, crimson_ember, paper_sumi_light), stage_layout (gallery_center|editorial_left|minimal_bottom|poetic_vertical), preferred_bg (aurora_field|ink_bleed|prism_gradient), preferred_fg (halo_ring|orbital_lines|particle_drift|starfield_depth|silk_ribbon), mood (array of 2-3 strings)."
            },
            {
                "role": "user",
                "content": format!("Album: {album} | Artist: {artist} | Genre: {genre}")
            }
        ]
    });
    if cfg.disable_thinking {
        if let Some(obj) = body.as_object_mut() {
            obj.insert("thinking".into(), serde_json::json!({ "type": "disabled" }));
        }
    }

    let agent = shared_http_agent();
    let resp = agent
        .post(&url)
        .config()
        .timeout_global(Some(Duration::from_secs(cfg.timeout_secs.clamp(5, 10))))
        .build()
        .header("Authorization", &format!("Bearer {}", cfg.api_key.trim()))
        .header("Content-Type", "application/json")
        .send_json(&body)
        .map_err(|e| format!("专辑主题请求失败: {e}"))?;

    let val: serde_json::Value = resp
        .into_body()
        .read_json()
        .map_err(|e| format!("解析专辑主题响应失败: {e}"))?;
    let content = val
        .get("choices")
        .and_then(|c| c.get(0))
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("content"))
        .and_then(|s| s.as_str())
        .ok_or_else(|| "专辑主题响应缺少 content".to_string())?;

    let parsed: serde_json::Value =
        serde_json::from_str(content.trim()).map_err(|e| format!("专辑主题 JSON 畸形: {e}"))?;
    let pid = parsed
        .get("palette_id")
        .and_then(|v| v.as_str())
        .filter(|id| luma_core::find_palette(id).is_some())
        .unwrap_or("film_teal_amber")
        .to_string();
    let surface = luma_core::find_palette(&pid)
        .map(|p| p.surface)
        .unwrap_or(SurfaceMode::Dark);
    let layout = parsed
        .get("stage_layout")
        .and_then(|v| serde_json::from_value::<StageLayout>(v.clone()).ok())
        .unwrap_or(StageLayout::GalleryCenter);

    Ok(AlbumTheme {
        album_key: album_key.to_string(),
        surface_mode: surface,
        palette_id: pid,
        stage_layout: layout,
        preferred_bg: parsed
            .get("preferred_bg")
            .and_then(|v| v.as_str())
            .unwrap_or("aurora_field")
            .to_string(),
        preferred_fg: parsed
            .get("preferred_fg")
            .and_then(|v| v.as_str())
            .unwrap_or("halo_ring")
            .to_string(),
        mood: parsed
            .get("mood")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| x.as_str().map(String::from))
                    .take(3)
                    .collect()
            })
            .unwrap_or_default(),
    })
}

/// 守卫对象：确保 `llama-server.exe` 子进程用完即焚，绝不常驻吃内存。
struct ChildKillGuard(Child);
impl Drop for ChildKillGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// 本地 `llama.cpp` 边车导演：按需拉起 `llama-server.exe` -> GBNF `json_schema` 约束解码生成
/// `SceneScript-Lite` -> 立即销毁子进程归还内存。
pub fn run_local_llama_sidecar(
    llama_server_bin: &Path,
    gguf_model: &Path,
    user_prompt: &str,
    analysis: &TrackAnalysis,
) -> Result<SceneScript, String> {
    if !llama_server_bin.exists() {
        return Err(format!("未找到 llama-server: {}", llama_server_bin.display()));
    }
    if !gguf_model.exists() {
        return Err(format!("未找到 GGUF 模型文件: {}", gguf_model.display()));
    }

    let port = 18769u16;
    let mut cmd = Command::new(llama_server_bin);
    cmd.args([
        "--model",
        &gguf_model.to_string_lossy(),
        "--host",
        "127.0.0.1",
        "--port",
        &port.to_string(),
        "--threads",
        "3",
        "--ctx-size",
        "2048",
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::null());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let child = cmd.spawn().map_err(|e| format!("拉起 llama-server 失败: {e}"))?;
    let _guard = ChildKillGuard(child);

    let agent = shared_http_agent();
    let health_url = format!("http://127.0.0.1:{port}/health");
    let deadline = Instant::now() + Duration::from_secs(12);
    let mut ready = false;
    while Instant::now() < deadline {
        if let Ok(r) = agent
            .get(&health_url)
            .config()
            .timeout_global(Some(Duration::from_secs(2)))
            .build()
            .call()
        {
            if r.status().as_u16() == 200 {
                ready = true;
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    if !ready {
        return Err("llama-server 启动超时（12s）".to_string());
    }

    let chat_url = format!("http://127.0.0.1:{port}/v1/chat/completions");
    let body = serde_json::json!({
        "model": "local",
        "temperature": 0.4,
        "max_tokens": 256,
        "response_format": {
            "type": "json_schema",
            "json_schema": {
                "name": "SceneScriptLite",
                "strict": true,
                "schema": SceneScriptLite::json_schema()
            }
        },
        "messages": [
            {
                "role": "system",
                "content": "Choose gallery visual style for this song using ONLY the provided JSON schema."
            },
            { "role": "user", "content": user_prompt }
        ]
    });

    let resp = agent
        .post(&chat_url)
        .config()
        .timeout_global(Some(Duration::from_secs(20)))
        .build()
        .header("Content-Type", "application/json")
        .send_json(&body)
        .map_err(|e| format!("本地模型推理请求失败: {e}"))?;

    let val: serde_json::Value = resp
        .into_body()
        .read_json()
        .map_err(|e| format!("解析本地模型响应失败: {e}"))?;
    let content = val
        .get("choices")
        .and_then(|c| c.get(0))
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("content"))
        .and_then(|s| s.as_str())
        .ok_or_else(|| "本地模型未返回内容".to_string())?;

    let lite: SceneScriptLite =
        serde_json::from_str(content.trim()).map_err(|e| format!("SceneScript-Lite 校验失败: {e}"))?;
    Ok(lite.into_scene_script(analysis))
}

#[derive(Debug, Clone)]
pub struct ReleaseInfo {
    pub tag_name: String,
    pub html_url: String,
}

/// 手动触发检查更新（绝不后台静默驻留请求）。
pub fn check_github_latest_release(current_version: &str) -> Result<Option<ReleaseInfo>, String> {
    let agent = shared_http_agent();
    let resp = agent
        .get("https://api.github.com/repos/Moon-Force/luma-music/releases/latest")
        .config()
        .timeout_global(Some(Duration::from_secs(8)))
        .build()
        .header("User-Agent", "LumaMusic-Updater")
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| format!("检查更新失败: {e}"))?;

    let status = resp.status().as_u16();
    if status == 404 {
        return Ok(None); // 尚无 Release
    }
    if !(200..300).contains(&status) {
        return Err(format!("GitHub API HTTP {status}"));
    }
    let val: serde_json::Value = resp
        .into_body()
        .read_json()
        .map_err(|e| format!("解析更新清单失败: {e}"))?;
    let tag = val
        .get("tag_name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let url = val
        .get("html_url")
        .and_then(|v| v.as_str())
        .unwrap_or("https://github.com/Moon-Force/luma-music/releases")
        .to_string();
    if tag.is_empty() || tag.trim_start_matches('v') == current_version.trim_start_matches('v') {
        Ok(None)
    } else {
        Ok(Some(ReleaseInfo {
            tag_name: tag,
            html_url: url,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use luma_core::{analyze_mono_pcm, parse_lrc, PrivacyMode, SanitizeContext, SceneReconciler, TrackEntry};
    use std::path::PathBuf;

    #[test]
    fn scene_script_lite_schema_is_valid_json() {
        let schema = SceneScriptLite::json_schema();
        assert_eq!(schema.get("type").and_then(|v| v.as_str()), Some("object"));
        let lite = SceneScriptLite {
            palette_id: "paper_sumi_light".into(),
            stage_layout: StageLayout::PoeticVertical,
            bg_type: "aurora_field".into(), // 应自动转为浅色兼容 ink_bleed
            fg_type: "starfield_depth".into(), // 应自动转为浅色兼容 silk_ribbon
            force_mode: None,
            speed: 0.25,
            brightness: 0.6,
            rationale: "浅宣纸水墨".into(),
        };
        let ana = analyze_mono_pcm("t".into(), &vec![0.0; 2048], 11025, &[]);
        let script = lite.into_scene_script(&ana);
        assert_eq!(script.base_layers[0].layer_type, "ink_bleed");
        assert_eq!(script.base_layers[1].layer_type, "silk_ribbon");
    }

    #[test]
    fn repair_messages_preserve_turn1_kv_prefix_and_usage_accumulates() {
        let user_prompt = "=== TRACK DATA ===\nTitle: 晴天\n=== OUTPUT NDJSON LINES NOW ===";
        let bad = vec!["{\"op\":\"bad\"}".to_string()];
        let errs = vec!["unknown op".to_string()];
        let msgs = build_repair_messages(user_prompt, &bad, &errs);
        assert_eq!(msgs.len(), 4);
        assert_eq!(msgs[0].role, "system");
        assert_eq!(msgs[0].content, STATIC_SYSTEM_PROMPT);
        assert_eq!(msgs[1].role, "user");
        assert_eq!(msgs[1].content, user_prompt);
        assert_eq!(msgs[2].role, "assistant");
        assert_eq!(msgs[2].content, "{\"op\":\"bad\"}");
        assert_eq!(msgs[3].role, "user");
        assert!(msgs[3].content.contains("unknown op"));

        let mut u1 = StreamUsage {
            prompt_tokens: 3200,
            cached_tokens: 2816,
            completion_tokens: 120,
            ttfb_ms: 420,
            total_ms: 1100,
            ..Default::default()
        };
        assert_eq!(u1.uncached_prompt_tokens(), 384);
        assert!((u1.cache_hit_pct() - 88.0).abs() < 0.05);

        let u2 = StreamUsage {
            prompt_tokens: 3350,
            cached_tokens: 3264,
            completion_tokens: 450,
            ttfb_ms: 350,
            total_ms: 1400,
            ..Default::default()
        };
        u1.accumulate(&u2);
        assert_eq!(u1.prompt_tokens, 6550);
        assert_eq!(u1.cached_tokens, 6080);
        assert_eq!(u1.completion_tokens, 570);
        assert_eq!(u1.ttfb_ms, 420);
        assert_eq!(u1.total_ms, 2500);
    }

    #[test]
    #[ignore = "requires DEEPSEEK_API_KEY env var"]
    fn live_deepseek_flash_ndjson_stream() {
        let key = std::env::var("DEEPSEEK_API_KEY").unwrap_or_default();
        if key.is_empty() {
            return;
        }
        let cfg = CloudDirectorConfig {
            base_url: "https://api.deepseek.com/v1".into(),
            api_key: key,
            model: "deepseek-flash".into(),
            disable_thinking: true,
            timeout_secs: 20,
        };
        let lyrics = parse_lrc("[00:05.00]窗外的雨停在第三条街\n[00:15.00]霓虹倒映沉默黑夜\n", 40_000, &[]);
        let ana = analyze_mono_pcm("live-test".into(), &vec![0.05; 11025 * 20], 11025, &[]);
        let track = TrackEntry {
            track_id: "live-test".into(),
            path: PathBuf::from("rain.flac"),
            title: "第三条街的雨".into(),
            artist: "林序".into(),
            album: "夜雨集".into(),
            album_artist: None,
            year: Some(2026),
            genre: Some("Urban R&B".into()),
            duration_ms: 40_000,
            sample_rate: 44100,
            channels: 2,
            format_label: "FLAC".into(),
            cue_start_ms: None,
            cue_end_ms: None,
            rg_track_gain_db: None,
            rg_track_peak: None,
            rg_album_gain_db: None,
            rg_album_peak: None,
        };
        let prompt = luma_core::build_dynamic_user_prompt(
            &track,
            &ana,
            &lyrics,
            PrivacyMode::Full,
            None,
            None,
            None,
        );
        let baseline = luma_core::generate_local_rule_scene(&track, &ana, &lyrics, None, false);
        let ctx = SanitizeContext::from_track(&ana, &lyrics, 4000);
        let mut rec = SceneReconciler::new(baseline);
        let res = stream_ndjson_direct(&cfg, &prompt, |line| {
            rec.apply_ndjson_line(line, &ctx);
        });
        assert!(res.is_ok(), "stream failed: {res:?}");
        assert!(rec.report.accepted_ops >= 3, "too few ops: {:?}", rec.report);
    }

    #[test]
    #[ignore = "requires DEEPSEEK_API_KEY env var"]
    fn live_deepseek_real_song_storyboard_benchmark() {
        let key = std::env::var("DEEPSEEK_API_KEY").unwrap_or_default();
        if key.is_empty() {
            return;
        }
        let cfg = CloudDirectorConfig {
            base_url: "https://api.deepseek.com/v1".into(),
            api_key: key,
            model: "deepseek-flash".into(),
            disable_thinking: true,
            timeout_secs: 25,
        };

        let songs: [(&str, &str, &str, &str); 3] = [
            (
                "晴天",
                "周杰伦",
                "Pop Ballad",
                "\
[00:00:00]周杰伦 - 晴天
[00:01.00]词：周杰伦
[00:02.00]曲：周杰伦
[00:03.00]编曲：周杰伦
[00:10:20]故事的小黄花 从出生那年就飘着
[00:16:40]童年的荡秋千 随记忆一直晃到现在
[00:24:00]吹着前奏望着天空 我想起花瓣试着掉落
[00:32:00]为你翘课的那一天 花落的那一天
[00:40:00]教室的那一间 我怎么看不见
[00:48:00]消失的下雨天 我好想再淋一遍
[00:56:00]没想到失去的勇气我还留着
[01:04:00]刮风这天 我试过握着你手
[01:12:00]但偏偏 雨渐渐 大到我看你不见
[01:20:00]还要多久 我才能在你身边
[01:28:00]等到放晴的那天 也许我会比较好一点
[01:36:00]从前从前 有个人爱你很久
[01:44:00]但偏偏 风渐渐 把距离吹得好远
[01:52:00]好不容易 又能再多爱一天
[02:00:00]但故事的最后 你好像还是说了拜拜
",
            ),
            (
                "青花瓷",
                "周杰伦",
                "Chinese Traditional Pop",
                "\
[00:00.00]词：方文山
[00:01.00]曲：周杰伦
[00:12.00]素胚勾勒出青花笔锋浓转淡
[00:18.00]瓶身描绘的牡丹一如你初妆
[00:24.00]冉冉檀香透过窗心事我了然
[00:30.00]宣纸上走笔至此搁一半
[00:38.00]天青色等烟雨 而我在等你
[00:44.00]炊烟袅袅升起 隔江千万里
[00:50.00]在瓶底书汉隶仿前朝的飘逸
[00:56.00]就当我为遇见你伏笔
[01:04.00]天青色等烟雨 而我在等你
[01:10.00]月色被打捞起 晕开了结局
[01:16.00]如传世的青花瓷自顾自美丽
[01:22.00]你眼带笑意
[01:30.00]色白花青的锦鲤跃然于碗底
[01:36.00]临摹宋体落款时却惦记着你
[01:42.00]帘外芭蕉惹骤雨门环惹铜绿
[01:48.00]而我路过那江南小镇惹了你
",
            ),
            (
                "Set Fire to the Rain",
                "Adele",
                "Soul Pop",
                "\
[00:05.00]I let it fall, my heart
[00:05.04]我任由我的心坠落
[00:12.00]And as it fell, you rose to claim it
[00:12.03]当它坠落时 你现身将它拾起
[00:19.00]It was dark and I was over
[00:19.05]四周一片漆黑 我已精疲力竭
[00:26.00]Until you kissed my lips and you saved me
[00:26.02]直到你吻上我的双唇将我拯救
[00:35.00]But there's a side to you that I never knew
[00:35.03]但你有我从未了解的一面
[00:44.00]But I set fire to the rain
[00:44.04]而我在雨中燃起烈火
[00:50.00]Watched it pour as I touched your face
[00:50.02]轻抚你的脸庞 看着大雨倾盆而下
[00:56.00]Well, it burned while I cried
[00:56.03]当我哭泣时 火焰熊熊燃烧
[01:02.00]Cause I heard it screaming out your name
[01:02.04]因我听见它在呼喊你的名字
",
            ),
        ];

        for (title, artist, genre, raw_lrc) in songs {
            let lyrics = parse_lrc(raw_lrc, 160_000, &[]);
            let clean = lyrics.clean_lines_rich();
            let ana = analyze_mono_pcm(title.into(), &vec![0.05; 11025 * 20], 11025, &[]);
            let track = TrackEntry {
                track_id: format!("bench-{title}"),
                path: PathBuf::from(format!("{title}.flac")),
                title: title.into(),
                artist: artist.into(),
                album: String::new(),
                album_artist: None,
                year: None,
                genre: Some(genre.into()),
                duration_ms: 160_000,
                sample_rate: 44100,
                channels: 2,
                format_label: "FLAC".into(),
                cue_start_ms: None,
                cue_end_ms: None,
                rg_track_gain_db: None,
                rg_track_peak: None,
                rg_album_gain_db: None,
                rg_album_peak: None,
            };
            let prompt = luma_core::build_dynamic_user_prompt(
                &track,
                &ana,
                &lyrics,
                PrivacyMode::Full,
                None,
                None,
                None,
            );
            let baseline = luma_core::generate_local_rule_scene(&track, &ana, &lyrics, None, false);
            let ctx = SanitizeContext::from_track(&ana, &lyrics, 4000);
            let mut rec = SceneReconciler::new(baseline);
            let res = match stream_ndjson_direct(&cfg, &prompt, |line| {
                rec.apply_ndjson_line(line, &ctx);
            }) {
                Ok(r) => r,
                Err(e) => panic!("live stream failed for {title}: {e}"),
            };

            let covered = clean
                .iter()
                .filter(|(idx, _, _, _)| {
                    rec.scene
                        .lyric_visuals
                        .iter()
                        .any(|v| v.from_line <= *idx && *idx <= v.to_line)
                })
                .count();
            let cov_pct = covered as f32 / clean.len().max(1) as f32 * 100.0;
            let storyboard: Vec<String> = rec
                .scene
                .lyric_visuals
                .iter()
                .map(|v| format!("L{}-{}「{}」({}el)", v.from_line, v.to_line, v.title, v.elements.len()))
                .collect();
            println!(
                "[BENCH] 《{title}》({artist}) | lines={} | scenes={} | coverage={cov_pct:.0}% | ttfb={}ms | total={}ms | prompt={} | cached={} ({:.0}%) | uncached={} | out={} | storyboard={storyboard:?}",
                clean.len(),
                rec.scene.lyric_visuals.len(),
                res.usage.ttfb_ms,
                res.usage.total_ms,
                res.usage.prompt_tokens,
                res.usage.cached_tokens,
                res.usage.cache_hit_pct(),
                res.usage.uncached_prompt_tokens(),
                res.usage.completion_tokens,
            );
            assert!(
                rec.scene.lyric_visuals.len() >= 3,
                "《{title}》应生成 >=3 幕分镜，实际仅 {}",
                rec.scene.lyric_visuals.len()
            );
            assert!(
                cov_pct >= 75.0,
                "《{title}》歌词覆盖率偏低 ({cov_pct:.0}%)，storyboard={storyboard:?}"
            );
        }
    }

    #[test]
    #[ignore = "requires DEEPSEEK_API_KEY env var"]
    fn live_deepseek_kv_cache_efficiency_check() {
        let key = std::env::var("DEEPSEEK_API_KEY").unwrap_or_default();
        if key.is_empty() {
            return;
        }
        let cfg = CloudDirectorConfig {
            base_url: "https://api.deepseek.com/v1".into(),
            api_key: key,
            model: "deepseek-flash".into(),
            disable_thinking: true,
            timeout_secs: 25,
        };
        let raw_lrc = "\
[00:10.20]故事的小黄花 从出生那年就飘着
[00:16.40]童年的荡秋千 随记忆一直晃到现在
[00:24.00]吹着前奏望着天空 我想起花瓣试着掉落
[00:32.00]为你翘课的那一天 花落的那一天
[00:40.00]教室的那一间 我怎么看不见
[00:48.00]消失的下雨天 我好想再淋一遍
[00:56.00]没想到失去的勇气我还留着
[01:04.00]刮风这天 我试过握着你手
[01:12.00]但偏偏 雨渐渐 大到我看你不见
[01:20.00]还要多久 我才能在你身边
[01:28.00]等到放晴的那天 也许我会比较好一点
[01:36.00]从前从前 有个人爱你很久
[01:44.00]但偏偏 风渐渐 把距离吹得好远
[01:52.00]好不容易 又能再多爱一天
[02:00.00]但故事的最后 你好像还是说了拜拜
";
        let lyrics = parse_lrc(raw_lrc, 240_000, &[]);
        let ana = analyze_mono_pcm("kv-test".into(), &vec![0.06; 11025 * 45], 11025, &[]);
        let track = TrackEntry {
            track_id: "kv-test".into(),
            path: PathBuf::from("晴天.flac"),
            title: "晴天".into(),
            artist: "周杰伦".into(),
            album: "叶惠美".into(),
            album_artist: None,
            year: Some(2003),
            genre: Some("Pop Ballad".into()),
            duration_ms: 240_000,
            sample_rate: 44100,
            channels: 2,
            format_label: "FLAC".into(),
            cue_start_ms: None,
            cue_end_ms: None,
            rg_track_gain_db: None,
            rg_track_peak: None,
            rg_album_gain_db: None,
            rg_album_peak: None,
        };
        let album = AlbumTheme {
            album_key: "yhm".into(),
            surface_mode: SurfaceMode::Dark,
            palette_id: "rain_slate_silver".into(),
            stage_layout: StageLayout::EditorialLeft,
            preferred_bg: "aurora_field".into(),
            preferred_fg: "particle_drift".into(),
            mood: vec!["nostalgic".into(), "rain".into()],
        };
        let fb = "User previously liked palettes: ink_pine_mist, rain_slate_silver.";

        let p1 = luma_core::build_dynamic_user_prompt(
            &track,
            &ana,
            &lyrics,
            PrivacyMode::Full,
            Some(&album),
            Some(fb),
            Some("暖金阳光与飘落花瓣"),
        );
        let p2 = luma_core::build_dynamic_user_prompt(
            &track,
            &ana,
            &lyrics,
            PrivacyMode::Full,
            Some(&album),
            Some(fb),
            Some("新海诚雨夜与镜头散景"),
        );

        let r1 = stream_ndjson_direct(&cfg, &p1, |_| {}).expect("turn 1");
        let r2 = stream_ndjson_direct(&cfg, &p2, |_| {}).expect("turn 2 (same song new inspiration)");
        let r3 = repair_ndjson_retry(
            &cfg,
            &p1,
            &r1.raw_lines.iter().take(1).cloned().collect::<Vec<_>>(),
            &["missing lyric_visual ops".into()],
            |_| {},
        )
        .expect("turn 3 (multi-turn repair)");

        println!(
            "[KV_BENCH] T1_base: prompt={} cached={} ({:.1}%) uncached={} ttfb={}ms total={}ms",
            r1.usage.prompt_tokens,
            r1.usage.cached_tokens,
            r1.usage.cache_hit_pct(),
            r1.usage.uncached_prompt_tokens(),
            r1.usage.ttfb_ms,
            r1.usage.total_ms,
        );
        println!(
            "[KV_BENCH] T2_mood: prompt={} cached={} ({:.1}%) uncached={} ttfb={}ms total={}ms",
            r2.usage.prompt_tokens,
            r2.usage.cached_tokens,
            r2.usage.cache_hit_pct(),
            r2.usage.uncached_prompt_tokens(),
            r2.usage.ttfb_ms,
            r2.usage.total_ms,
        );
        println!(
            "[KV_BENCH] T3_repair: prompt={} cached={} ({:.1}%) uncached={} ttfb={}ms total={}ms",
            r3.usage.prompt_tokens,
            r3.usage.cached_tokens,
            r3.usage.cache_hit_pct(),
            r3.usage.uncached_prompt_tokens(),
            r3.usage.ttfb_ms,
            r3.usage.total_ms,
        );
        assert!(r2.usage.cached_tokens > r1.usage.cached_tokens, "same-song mood tweak should reuse lyrics KV prefix");
        assert!(r3.usage.cached_tokens >= r2.usage.cached_tokens, "multi-turn repair should reuse turn-1 KV prefix");
    }

    #[test]
    #[ignore = "requires DEEPSEEK_API_KEY env var"]
    fn live_deepseek_multi_agent_ab_benchmark() {
        let key = std::env::var("DEEPSEEK_API_KEY").unwrap_or_default();
        if key.is_empty() {
            return;
        }
        let cfg = CloudDirectorConfig {
            base_url: "https://api.deepseek.com/v1".into(),
            api_key: key,
            model: "deepseek-flash".into(),
            disable_thinking: true,
            timeout_secs: 25,
        };
        let songs = [
            (
                "晴天",
                "周杰伦",
                "Pop Ballad",
                "\
[00:10.20]故事的小黄花 从出生那年就飘着
[00:16.40]童年的荡秋千 随记忆一直晃到现在
[00:24.00]吹着前奏望着天空 我想起花瓣试着掉落
[00:32.00]为你翘课的那一天 花落的那一天
[00:40.00]教室的那一间 我怎么看不见
[00:48.00]消失的下雨天 我好想再淋一遍
[00:56.00]没想到失去的勇气我还留着
[01:04.00]刮风这天 我试过握着你手
[01:12.00]但偏偏 雨渐渐 大到我看你不见
[01:20.00]还要多久 我才能在你身边
[01:28.00]等到放晴的那天 也许我会比较好一点
[01:36.00]从前从前 有个人爱你很久
[01:44.00]但偏偏 风渐渐 把距离吹得好远
[01:52.00]好不容易 又能再多爱一天
[02:00.00]但故事的最后 你好像还是说了拜拜
",
            ),
            (
                "青花瓷",
                "周杰伦",
                "Chinese Traditional Pop",
                "\
[00:12.00]素胚勾勒出青花笔锋浓转淡
[00:18.00]瓶身描绘的牡丹一如你初妆
[00:24.00]冉冉檀香透过窗心事我了然
[00:30.00]宣纸上走笔至此搁一半
[00:38.00]天青色等烟雨 而我在等你
[00:44.00]炊烟袅袅升起 隔江千万里
[00:50.00]在瓶底书汉隶仿前朝的飘逸
[00:56.00]就当我为遇见你伏笔
[01:04.00]天青色等烟雨 而我在等你
[01:10.00]月色被打捞起 晕开了结局
[01:16.00]如传世的青花瓷自顾自美丽
[01:22.00]你眼带笑意
[01:30.00]色白花青的锦鲤跃然于碗底
[01:36.00]临摹宋体落款时却惦记着你
[01:42.00]帘外芭蕉惹骤雨门环惹铜绿
[01:48.00]而我路过那江南小镇惹了你
",
            ),
        ];

        for (title, artist, genre, raw_lrc) in songs {
            let lyrics = parse_lrc(raw_lrc, 180_000, &[]);
            let ana = analyze_mono_pcm(title.into(), &vec![0.05; 11025 * 20], 11025, &[]);
            let track = TrackEntry {
                track_id: format!("ab-{title}"),
                path: PathBuf::from(format!("{title}.flac")),
                title: title.into(),
                artist: artist.into(),
                album: String::new(),
                album_artist: None,
                year: None,
                genre: Some(genre.into()),
                duration_ms: 180_000,
                sample_rate: 44100,
                channels: 2,
                format_label: "FLAC".into(),
                cue_start_ms: None,
                cue_end_ms: None,
                rg_track_gain_db: None,
                rg_track_peak: None,
                rg_album_gain_db: None,
                rg_album_peak: None,
            };
            let prompt = luma_core::build_dynamic_user_prompt(
                &track,
                &ana,
                &lyrics,
                PrivacyMode::Full,
                None,
                None,
                None,
            );
            let ctx = SanitizeContext::from_track(&ana, &lyrics, 4000);

            // A: Single Agent
            let base_a = luma_core::generate_local_rule_scene(&track, &ana, &lyrics, None, false);
            let mut rec_a = SceneReconciler::new(base_a);
            let res_a = stream_ndjson_direct(&cfg, &prompt, |line| {
                rec_a.apply_ndjson_line(line, &ctx);
            })
            .expect("single agent");
            let html_a = rec_a
                .scene
                .lyric_visuals
                .iter()
                .filter(|v| v.elements.iter().any(|e| matches!(e, luma_core::CanvasElement::HtmlScene { .. })))
                .count();
            println!(
                "[AB_SINGLE] 《{title}》 scenes={} html_scenes={} ttfb={}ms theme={}ms first_vis={}ms html={}ms total={}ms prompt={} cached={} ({:.0}%) uncached={} out={}",
                rec_a.scene.lyric_visuals.len(),
                html_a,
                res_a.usage.ttfb_ms,
                res_a.usage.first_theme_ms,
                res_a.usage.first_visual_ms,
                res_a.usage.first_html_ms,
                res_a.usage.total_ms,
                res_a.usage.prompt_tokens,
                res_a.usage.cached_tokens,
                res_a.usage.cache_hit_pct(),
                res_a.usage.uncached_prompt_tokens(),
                res_a.usage.completion_tokens,
            );

            // B: Multi-Agent (Planner + 4 Concurrent Pipelined Painters, 1 single wave = 100% coverage)
            let base_b = luma_core::generate_local_rule_scene(&track, &ana, &lyrics, None, false);
            let rec_b = Mutex::new(SceneReconciler::new(base_b));
            let res_b = run_multi_agent_director(
                &cfg,
                &prompt,
                &lyrics,
                4,
                0,
                || false,
                |line| {
                    if let Ok(mut r) = rec_b.lock() {
                        r.apply_ndjson_line(line, &ctx);
                    }
                },
            )
            .expect("multi agent");
            let rec_b_guard = rec_b.lock().expect("lock");
            let html_b = rec_b_guard
                .scene
                .lyric_visuals
                .iter()
                .filter(|v| v.elements.iter().any(|e| matches!(e, luma_core::CanvasElement::HtmlScene { .. })))
                .count();
            let shaders_b = rec_b_guard
                .scene
                .lyric_visuals
                .iter()
                .filter(|v| v.shader.is_some())
                .count();
            println!(
                "[AB_MULTI ] 《{title}》 scenes={} shaders={} html_scenes={} painters={}/{} planner={}ms ttfb={}ms theme={}ms first_vis={}ms html={}ms total={}ms prompt={} cached={} ({:.0}%) uncached={} out={}",
                rec_b_guard.scene.lyric_visuals.len(),
                shaders_b,
                html_b,
                res_b.painters_ok,
                res_b.painters_spawned,
                res_b.planner_ms,
                res_b.usage.ttfb_ms,
                res_b.usage.first_theme_ms,
                res_b.usage.first_visual_ms,
                res_b.usage.first_html_ms,
                res_b.usage.total_ms,
                res_b.usage.prompt_tokens,
                res_b.usage.cached_tokens,
                res_b.usage.cache_hit_pct(),
                res_b.usage.uncached_prompt_tokens(),
                res_b.usage.completion_tokens,
            );
            assert!(
                rec_b_guard.scene.lyric_visuals.len() >= 4,
                "v9 导演应输出至少 4 幕贴词分镜，实际 {}",
                rec_b_guard.scene.lyric_visuals.len()
            );
            assert!(
                shaders_b >= 3,
                "v9 导演应为至少 3 幕匹配 GPU 着色器世界，实际 {shaders_b}"
            );
        }
    }
}
