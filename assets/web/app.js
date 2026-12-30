(() => {
  'use strict';

  const $ = (id) => document.getElementById(id);
  const stageFrame = $('stage-frame');
  const root = document.documentElement;

  let state = null;
  let stageReady = false;
  let lastLyricKey = '';
  let lastQueueKey = '';
  let lastStoryboardKey = '';
  let lastCoverRev = -1;
  let lastSceneKey = '';
  let lastActiveLyricIdx = -2;
  let draggingSeek = false;
  let draggingVol = false;
  let toastTimer = null;

  function ipc(cmd, payload = {}) {
    if (window.ipc && typeof window.ipc.postMessage === 'function') {
      window.ipc.postMessage(JSON.stringify({ cmd, ...payload }));
    }
  }

  function postStage(msg) {
    if (stageFrame && stageFrame.contentWindow) {
      stageFrame.contentWindow.postMessage(msg, '*');
    }
  }

  window.addEventListener('message', (ev) => {
    if (ev.source !== stageFrame.contentWindow) return;
    if (ev.data && ev.data.type === 'stage_ready') {
      stageReady = true;
      if (state) syncStageScene(state, true);
    }
  });

  function fmtTime(ms) {
    const s = Math.max(0, Math.floor((ms || 0) / 1000));
    const m = Math.floor(s / 60);
    const r = s % 60;
    return `${String(m).padStart(2, '0')}:${String(r).padStart(2, '0')}`;
  }

  function rgbCss(rgb) {
    return `rgb(${rgb[0]}, ${rgb[1]}, ${rgb[2]})`;
  }

  function applyPalette(pal) {
    if (!pal) return;
    root.dataset.surface = pal.is_light ? 'light' : 'dark';
    root.style.setProperty('--bg0', rgbCss(pal.bg));
    root.style.setProperty('--bg1', rgbCss(pal.primary));
    root.style.setProperty('--primary', rgbCss(pal.primary));
    root.style.setProperty('--secondary', rgbCss(pal.secondary));
    root.style.setProperty('--accent', rgbCss(pal.accent));
  }

  function syncStageScene(st, force = false) {
    if (!stageReady) return;
    const key = st.visual_key || '';
    if (force || key !== lastSceneKey) {
      lastSceneKey = key;
      postStage({
        type: 'scene',
        bg_type: st.bg_type || 'aurora_field',
        visual: st.active_visual || null,
        palette: st.palette,
        reduce_motion: !!st.reduce_motion,
      });
    }
  }

  function renderLyrics(lines) {
    const scroll = $('lyrics-scroll');
    const hasLyrics = Array.isArray(lines) && lines.length > 0;
    root.dataset.layout = hasLyrics ? 'split' : 'center';
    const key = hasLyrics ? `${lines.length}:${lines[0].text}:${lines[lines.length - 1].time_ms}` : 'empty';
    if (key === lastLyricKey) return;
    lastLyricKey = key;
    lastActiveLyricIdx = -2;
    scroll.replaceChildren();
    if (!hasLyrics) return;

    const frag = document.createDocumentFragment();
    for (const line of lines) {
      const btn = document.createElement('button');
      btn.type = 'button';
      btn.className = 'lyric-line';
      btn.dataset.idx = String(line.idx);
      btn.setAttribute('role', 'listitem');
      const main = document.createElement('span');
      main.className = 'lyric-text';
      main.textContent = line.text;
      btn.appendChild(main);
      if (line.translation) {
        const tr = document.createElement('span');
        tr.className = 'lyric-tr';
        tr.textContent = line.translation;
        btn.appendChild(tr);
      }
      btn.addEventListener('click', () => ipc('seek', { ms: line.time_ms }));
      frag.appendChild(btn);
    }
    scroll.appendChild(frag);
  }

  function highlightLyric(activeIdx) {
    if (activeIdx === lastActiveLyricIdx) return;
    lastActiveLyricIdx = activeIdx;
    const items = $('lyrics-scroll').children;
    let activeEl = null;
    for (let i = 0; i < items.length; i++) {
      const el = items[i];
      const idx = Number(el.dataset.idx);
      const dist = activeIdx === null || activeIdx === undefined ? 99 : Math.abs(idx - activeIdx);
      el.classList.toggle('active', dist === 0);
      el.classList.toggle('near', dist === 1);
      if (dist === 0) activeEl = el;
    }
    if (activeEl) {
      activeEl.scrollIntoView({ behavior: 'smooth', block: 'center' });
    }
  }

  function renderStoryboard(st) {
    const sec = $('storyboard-section');
    const list = $('storyboard-list');
    const visuals = st.storyboard || [];
    const key = visuals.map((v) => `${v.from_line}-${v.to_line}-${v.title}-${v.has_html ? 1 : 0}`).join('|') + `@${st.visual_key}`;
    if (key === lastStoryboardKey) return;
    lastStoryboardKey = key;

    if (visuals.length === 0) {
      sec.hidden = true;
      return;
    }
    sec.hidden = false;
    list.replaceChildren();
    const frag = document.createDocumentFragment();
    for (const v of visuals) {
      const btn = document.createElement('button');
      btn.type = 'button';
      btn.className = 'sb-item' + (v.active ? ' active' : '');
      const t = document.createElement('span');
      t.className = 'sb-title';
      t.textContent = v.title || '动态场景';
      const m = document.createElement('span');
      m.className = 'sb-meta';
      const tag = v.has_html ? 'HTML/Canvas' : 'LumaFX';
      m.textContent = v.to_line >= 900 ? `全曲 · ${tag}` : `L${v.from_line + 1}–${v.to_line + 1} · ${tag}`;
      btn.append(t, m);
      btn.addEventListener('click', () => {
        if (v.seek_ms !== null && v.seek_ms !== undefined) {
          ipc('seek', { ms: v.seek_ms });
        }
        $('dlg-ai').close();
      });
      frag.appendChild(btn);
    }
    list.appendChild(frag);
  }

  function renderPalettes(st) {
    const grid = $('palette-grid');
    if (grid.childElementCount === 0 && Array.isArray(st.palettes)) {
      const frag = document.createDocumentFragment();
      st.palettes.forEach((p, idx) => {
        const btn = document.createElement('button');
        btn.type = 'button';
        btn.className = 'pal-swatch';
        btn.dataset.id = p.id;
        const dot = document.createElement('span');
        dot.className = 'pal-dot';
        dot.style.background = `linear-gradient(135deg, ${rgbCss(p.bg)}, ${rgbCss(p.accent)})`;
        const name = document.createElement('span');
        name.className = 'pal-name';
        name.textContent = p.name;
        btn.append(dot, name);
        btn.addEventListener('click', () => ipc('preview_palette', { index: idx }));
        frag.appendChild(btn);
      });
      grid.appendChild(frag);
    }
    for (const el of grid.children) {
      el.classList.toggle('active', el.dataset.id === st.palette.id);
    }
  }

  function renderQueue(st) {
    const list = $('queue-list');
    const q = st.queue || [];
    const filter = ($('queue-filter').value || '').trim().toLowerCase();
    const key = `${q.length}:${st.queue_idx}:${filter}:${q[0]?.title || ''}`;
    if (key === lastQueueKey) return;
    lastQueueKey = key;
    list.replaceChildren();
    const frag = document.createDocumentFragment();
    q.forEach((tr, idx) => {
      if (filter && !tr.title.toLowerCase().includes(filter) && !tr.artist.toLowerCase().includes(filter)) {
        return;
      }
      const btn = document.createElement('button');
      btn.type = 'button';
      btn.className = 'queue-item' + (idx === st.queue_idx ? ' active' : '');
      btn.setAttribute('role', 'listitem');
      const left = document.createElement('div');
      const title = document.createElement('div');
      title.className = 'q-title';
      title.textContent = tr.title;
      const artist = document.createElement('div');
      artist.className = 'q-artist';
      artist.textContent = tr.artist;
      left.append(title, artist);
      const dur = document.createElement('span');
      dur.className = 'q-dur';
      dur.textContent = fmtTime(tr.duration_ms);
      btn.append(left, dur);
      btn.addEventListener('click', () => {
        ipc('play_track', { index: idx });
        $('dlg-queue').close();
      });
      frag.appendChild(btn);
    });
    if (!frag.childNodes.length) {
      const empty = document.createElement('p');
      empty.className = 'field-label';
      empty.textContent = '队列为空，拖入音频文件或点击上方「打开文件」即可播放。';
      frag.appendChild(empty);
    }
    list.appendChild(frag);
  }

  function renderSettings(st) {
    const container = $('settings-list');
    const rows = [
      ['纯净极省模式 (P)', '销毁 WebView2，退回 0MB 显存 CPU 光栅', '进入纯净模式', 'toggle_pure'],
      ['迷你桌面条 (B)', '紧凑浮窗播放控制条', '切换迷你条', 'toggle_mini'],
      ['桌面歌词 (T)', '无边框穿透悬浮歌词', '切换桌面歌词', 'toggle_desktop_lyrics'],
      ['AI 导演模式', '云端流式 / 离线规则 / 本地边车 / 手动色板', st.director_mode, 'cycle_director'],
      ['隐私保护级别', '控制发往云端模型的歌词脱敏策略', st.privacy_mode, 'cycle_privacy'],
      ['深浅明暗偏好', '默认优先深色画廊或浅色宣纸', st.surface_pref === 'light' ? '浅色宣纸' : '深色画廊', 'toggle_surface'],
      ['减少动态效果', '柔化节拍脉冲与高频动画', st.reduce_motion ? '已开启' : '自动', 'toggle_reduce_motion'],
      ['ReplayGain 响度均衡', '按曲目 / 专辑平衡音量', st.replaygain, 'cycle_replaygain'],
      ['WASAPI 音频模式', '共享模式 / 独占探测', st.wasapi, 'cycle_wasapi'],
      ['歌词偏移校正', '微调歌词同步时间轴', `${st.lyric_offset_ms >= 0 ? '+' : ''}${st.lyric_offset_ms} ms`, 'lyric_offset_plus'],
      ['蓝牙音画延迟 ([ / ])', `当前设备：${st.device_name || 'Default'}`, `${st.av_offset_ms >= 0 ? '+' : ''}${st.av_offset_ms} ms`, 'av_offset_minus'],
      ['导出 M3U8 歌单', '将当前播放队列保存为标准歌单', '导出', 'export_m3u8'],
      ['AI 额度与 KV 缓存', `今日 ${st.today_tracks}/${st.daily_budget} 曲 · KV 命中率 ${st.kv_hit_pct.toFixed(0)}% (${st.total_cached_tok}/${st.total_prompt_tok} tok)`, '检查更新', 'check_updates'],
    ];
    container.replaceChildren();
    const frag = document.createDocumentFragment();
    for (const [k, sub, val, cmd] of rows) {
      const row = document.createElement('div');
      row.className = 'setting-row';
      const left = document.createElement('div');
      const title = document.createElement('div');
      title.className = 'setting-k';
      title.textContent = k;
      const desc = document.createElement('div');
      desc.className = 'setting-sub';
      desc.textContent = sub;
      left.append(title, desc);
      const btn = document.createElement('button');
      btn.type = 'button';
      btn.className = 'ghost-btn sm';
      btn.textContent = val;
      btn.addEventListener('click', () => ipc(cmd));
      row.append(left, btn);
      frag.appendChild(row);
    }
    container.appendChild(frag);
  }

  function showToast(msg) {
    const el = $('toast');
    if (!msg) {
      el.hidden = true;
      return;
    }
    el.textContent = msg;
    el.hidden = false;
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => { el.hidden = true; }, 3800);
  }

  // Called from Rust on discrete state changes (track, lyrics, scene, queue, settings)
  window.__lumaState = function (st) {
    state = st;
    applyPalette(st.palette);
    $('track-title').textContent = st.title || 'Luma Synth Demo';
    $('track-artist').textContent = st.artist || '本地音频引擎就绪';
    $('format-badge').textContent = st.format_badge || 'PCM';
    $('track-rationale').textContent = st.rationale || '';

    const badge = $('scene-badge');
    const hasHtml = !!(st.active_visual && (st.active_visual.elements || []).some((e) => e.kind === 'html_scene'));
    root.dataset.hasHtml = hasHtml ? 'true' : 'false';
    if (st.active_visual && st.active_visual.title) {
      const shLabel = st.active_visual.shader ? ` · GPU` : '';
      badge.textContent = hasHtml
        ? `✦ ${st.active_visual.title} · 精绘`
        : `✦ ${st.active_visual.title}${shLabel}`;
      badge.hidden = false;
    } else {
      badge.hidden = true;
    }

    if (st.cover_rev !== lastCoverRev) {
      lastCoverRev = st.cover_rev;
      const img = $('cover-img');
      const vinyl = $('vinyl-fallback');
      if (st.has_cover) {
        img.src = `/cover/${st.cover_rev}.png`;
        img.hidden = false;
        vinyl.hidden = true;
      } else {
        img.hidden = true;
        vinyl.hidden = false;
      }
    }

    $('icon-play').toggleAttribute('hidden', !st.paused);
    $('icon-pause').toggleAttribute('hidden', !!st.paused);
    $('vinyl-fallback').classList.toggle('paused', !!st.paused);

    if (!draggingVol) {
      $('volume-slider').value = String(Math.round((st.muted ? 0 : st.volume) * 100));
    }
    $('vol-waves').style.opacity = st.muted || st.volume <= 0.01 ? '0.2' : '1';
    $('time-dur').textContent = st.duration_ms > 0 ? fmtTime(st.duration_ms) : 'LIVE';

    renderLyrics(st.lyrics);
    renderStoryboard(st);
    renderPalettes(st);
    renderQueue(st);
    if ($('dlg-settings').open) renderSettings(st);
    if (st.toast) showToast(st.toast);

    $('hud').hidden = !st.show_hud;
    if (st.open_dialog === 'ai' && !$('dlg-ai').open) $('dlg-ai').showModal();
    if (st.open_dialog === 'queue' && !$('dlg-queue').open) $('dlg-queue').showModal();
    if (st.open_dialog === 'settings' && !$('dlg-settings').open) {
      renderSettings(st);
      $('dlg-settings').showModal();
    }

    syncStageScene(st, false);
  };

  // Called from Rust at ~30-60Hz with compact live audio + playback telemetry
  window.__lumaTick = function (tk) {
    if (tk.palette) applyPalette(tk.palette);
    const rawDur = tk.duration_ms || (state ? state.duration_ms : 0);
    const dur = Math.max(1, rawDur);
    if (!draggingSeek) {
      if (rawDur > 0) {
        $('seek-slider').value = String(Math.min(1000, Math.round((tk.position_ms / dur) * 1000)));
      } else {
        $('seek-slider').value = String(Math.round(((tk.time || 0) * 18) % 1000));
      }
    }
    $('time-cur').textContent = fmtTime(tk.position_ms);
    $('time-dur').textContent = rawDur > 0 ? fmtTime(rawDur) : 'LIVE';
    highlightLyric(tk.active_lyric_idx);

    const coverScale = 1 + (tk.beat_env || 0) * 0.018;
    const glowScale = 1 + (tk.bass || 0) * 0.14;
    root.style.setProperty('--cover-scale', coverScale.toFixed(4));
    root.style.setProperty('--beat-glow', glowScale.toFixed(4));

    const echoEl = $('echo-word');
    if (tk.echo_word) {
      echoEl.textContent = tk.echo_word;
      echoEl.classList.add('visible');
    } else {
      echoEl.classList.remove('visible');
    }

    if (!$('hud').hidden) {
      $('hud-line1').textContent = `F3 HUD · ${Math.round(tk.fps || 0)} FPS · Priv ${(tk.priv_mb || 0).toFixed(1)}MB · Underrun ${tk.underruns || 0} · WebView2 HTML Stage`;
      $('hud-line2').textContent = `Palette: ${tk.palette?.id || '-'} · KV Cache ${(tk.kv_hit_pct || 0).toFixed(0)}% (${tk.total_cached_tok || 0}/${tk.total_prompt_tok || 0} tok)`;
    }

    if (stageReady) {
      postStage({
        type: 'tick',
        t: tk.time || 0,
        palette: tk.palette,
        audio: {
          rms: tk.rms || 0,
          bass: tk.bass || 0,
          mid: tk.mid || 0,
          high: tk.high || 0,
          energy: tk.energy || 0,
          beat_env: tk.beat_env || 0,
          progress: Math.min(1, Math.max(0, tk.position_ms / dur)),
        },
      });
    }
  };

  // Wire UI buttons
  $('btn-play').addEventListener('click', () => ipc('toggle_play'));
  $('btn-prev').addEventListener('click', () => ipc('prev_track'));
  $('btn-next').addEventListener('click', () => ipc('next_track'));
  $('btn-mode').addEventListener('click', () => ipc('cycle_play_mode'));
  $('btn-open').addEventListener('click', () => ipc('open_files'));
  $('btn-mute').addEventListener('click', () => ipc('toggle_mute'));
  $('btn-pure').addEventListener('click', () => ipc('toggle_pure'));
  $('btn-min').addEventListener('click', () => ipc('win_min'));
  $('btn-max').addEventListener('click', () => ipc('win_max'));
  $('btn-close').addEventListener('click', () => ipc('win_close'));

  $('topbar-drag').addEventListener('mousedown', (e) => {
    if (e.button === 0 && e.detail === 1) ipc('drag_window');
  });
  $('topbar-drag').addEventListener('dblclick', () => ipc('win_max'));

  $('btn-ai').addEventListener('click', () => {
    if (state) renderStoryboard(state);
    $('dlg-ai').showModal();
    $('mood-input').focus();
  });
  $('btn-queue').addEventListener('click', () => {
    if (state) renderQueue(state);
    $('dlg-queue').showModal();
  });
  $('btn-settings').addEventListener('click', () => {
    if (state) renderSettings(state);
    $('dlg-settings').showModal();
  });

  document.querySelectorAll('[data-close]').forEach((btn) => {
    btn.addEventListener('click', () => {
      const dlg = $(btn.dataset.close);
      if (dlg && dlg.open) dlg.close();
    });
  });

  // Fallback for light-dismiss when closedby="any" is unavailable
  if (!('closedBy' in HTMLDialogElement.prototype)) {
    const outside = (e, dlg) => {
      const r = dlg.getBoundingClientRect();
      return e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom;
    };
    document.querySelectorAll('dialog[closedby="any"]').forEach((dlg) => {
      let downOut = false;
      dlg.addEventListener('pointerdown', (e) => { downOut = outside(e, dlg); });
      dlg.addEventListener('pointerup', (e) => { if (downOut && outside(e, dlg)) dlg.close(); });
    });
  }

  $('mood-form').addEventListener('submit', (e) => {
    e.preventDefault();
    const text = $('mood-input').value.trim();
    if (!text) return;
    ipc('submit_mood', { prompt: text });
    $('dlg-ai').close();
  });

  $('prompt-chips').addEventListener('click', (e) => {
    const chip = e.target.closest('[data-prompt]');
    if (!chip) return;
    const prompt = chip.dataset.prompt;
    $('mood-input').value = prompt;
    ipc('submit_mood', { prompt });
    $('dlg-ai').close();
  });

  $('btn-regen').addEventListener('click', () => {
    ipc('regenerate');
    $('dlg-ai').close();
  });

  document.querySelectorAll('[data-fb]').forEach((btn) => {
    btn.addEventListener('click', () => ipc('feedback', { kind: btn.dataset.fb }));
  });

  $('btn-q-files').addEventListener('click', () => ipc('open_files'));
  $('btn-q-folder').addEventListener('click', () => ipc('open_folder'));
  $('queue-filter').addEventListener('input', () => {
    if (state) renderQueue(state);
  });

  // Sliders
  const seekSlider = $('seek-slider');
  seekSlider.addEventListener('pointerdown', () => { draggingSeek = true; });
  seekSlider.addEventListener('input', () => {
    const dur = state ? state.duration_ms : 60000;
    $('time-cur').textContent = fmtTime((Number(seekSlider.value) / 1000) * dur);
  });
  seekSlider.addEventListener('change', () => {
    draggingSeek = false;
    const dur = state ? state.duration_ms : 60000;
    ipc('seek', { ms: Math.round((Number(seekSlider.value) / 1000) * dur) });
  });
  window.addEventListener('pointerup', () => {
    draggingSeek = false;
    draggingVol = false;
  });

  const volSlider = $('volume-slider');
  volSlider.addEventListener('pointerdown', () => { draggingVol = true; });
  volSlider.addEventListener('input', () => {
    ipc('set_volume', { volume: Number(volSlider.value) / 100 });
  });

  // Global keyboard shortcuts (automatically ignored while typing in inputs or Chinese IME)
  window.addEventListener('keydown', (e) => {
    if (e.isComposing) return;
    const tag = document.activeElement?.tagName;
    if (tag === 'INPUT' || tag === 'TEXTAREA') return;

    if (e.code === 'Space') { e.preventDefault(); ipc('toggle_play'); }
    else if (e.code === 'ArrowLeft') { e.preventDefault(); ipc(e.shiftKey ? 'seek_rel' : 'prev_track', { delta_ms: -10000 }); }
    else if (e.code === 'ArrowRight') { e.preventDefault(); ipc(e.shiftKey ? 'seek_rel' : 'next_track', { delta_ms: 10000 }); }
    else if (e.code === 'ArrowUp') { e.preventDefault(); ipc('volume_rel', { delta: 0.05 }); }
    else if (e.code === 'ArrowDown') { e.preventDefault(); ipc('volume_rel', { delta: -0.05 }); }
    else if (e.code === 'KeyP') ipc('toggle_pure');
    else if (e.code === 'KeyB') ipc('toggle_mini');
    else if (e.code === 'KeyT') ipc('toggle_desktop_lyrics');
    else if (e.code === 'KeyI') {
      e.preventDefault();
      if (state) renderStoryboard(state);
      $('dlg-ai').showModal();
      $('mood-input').focus();
    }
    else if (e.code === 'KeyL') {
      if (state) renderQueue(state);
      $('dlg-queue').showModal();
    }
    else if (e.code === 'KeyS') {
      if (state) renderSettings(state);
      $('dlg-settings').showModal();
    }
    else if (e.code === 'KeyR') ipc('regenerate');
    else if (e.code === 'KeyO') ipc(e.shiftKey ? 'open_folder' : 'open_files');
    else if (e.code === 'BracketLeft') ipc('av_offset_minus');
    else if (e.code === 'BracketRight') ipc('av_offset_plus');
    else if (e.code === 'F3') { e.preventDefault(); ipc('toggle_hud'); }
    else if (e.code === 'Digit1') ipc('preview_palette', { index: 0 });
    else if (e.code === 'Digit2') ipc('preview_palette', { index: 1 });
    else if (e.code === 'Digit3') ipc('preview_palette', { index: 2 });
    else if (e.code === 'Digit4') ipc('preview_palette', { index: 18 });
  });

  // Notify host Rust that WebView2 DOM is live
  ipc('ready');
})();
