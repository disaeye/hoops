import { decodeHps1PlusRawBundle, decodeSoaZstdArchive, DecodeError } from './codec.js';
import { CourtRenderer, PHASE_NAMES } from './renderer.js';
import { sampleReplay } from './replay-state.js';
import { PlaybackEffects, passEventsByTick, scoreEventsByTick } from './playback-fx.js';

const $ = (id) => document.getElementById(id);

const VERDICT_LABELS = {
  a_better: 'A 更自然',
  b_better: 'B 更自然',
  no_diff: '没有差异',
  both_issues: '两个都有问题',
};

const TEAM_NAMES_ZH = {
  boston_five_out: '波士顿五外',
  bay_motion_split: '湾区传切',
  mile_high_hub: '丹佛高位',
  twin_towers_grit: '铁血双塔',
};

const EMPTY_SIDECARS = new Map();
const ZSTD_CDN_URLS = [
  'https://cdn.jsdelivr.net/npm/fzstd@0.1.1/esm/index.js',
  'https://esm.sh/fzstd@0.1.1',
];

let cachedZstdDecompress = null;

const rendererA = new CourtRenderer($('court-a'));
const rendererB = new CourtRenderer($('court-b'));
const fxA = new PlaybackEffects();
const fxB = new PlaybackEffects();

for (const r of [rendererA, rendererB]) {
  r.showDebug = false;
  r.layers = { cone: false, screen: false, matchup: false, trail: true, gravity: false, pass: false };
}

const state = {
  mode: 'local', // 'local' | 'server'
  auth: null,
  serverAvailable: false,
  serverSims: [],
  localFiles: [null, null],
  loadedRaw: [null, null], // [source1, source2] full decoded streams (for re-randomizing without reloading)
  blindA: null,
  blindB: null,
  roundId: 0,
  tickWindow: { start_tick: null, end_tick: null },
  playhead: 0,
  maxLen: 0,
  paused: true,
  speed: 1,
  loop: true,
  lastDrawnA: -1,
  lastDrawnB: -1,
  lastRafMs: 0,
  lastExportPayload: null,
};

function setNotice(text, error = false) {
  const el = $('bt-notice');
  el.textContent = text;
  el.classList.toggle('error', error);
  el.hidden = !text;
}

function teamName(id) {
  return Object.hasOwn(TEAM_NAMES_ZH, id) ? TEAM_NAMES_ZH[id] : (id || '未知球队');
}

function formatClock(ds) {
  return `${String(Math.floor(ds / 600)).padStart(2, '0')}:${String(Math.floor(ds / 10) % 60).padStart(2, '0')}.${ds % 10}`;
}

function parseOptionalInt(id) {
  const raw = $(id).value.trim();
  if (!raw) return null;
  const n = Number(raw);
  if (!Number.isInteger(n) || n < 0) {
    throw new Error(`帧号参数无效：${raw}（需为非负整数）`);
  }
  return n;
}

function inferRuleId(header, meta) {
  if (meta?.rule_id) return meta.rule_id;
  if (header?.court_length_mm && header.court_length_mm < 28500) return 'fiba';
  return 'nba';
}

async function ensureZstdDecompressor() {
  if (cachedZstdDecompress) return cachedZstdDecompress;
  if (typeof globalThis.fzstd?.decompress === 'function') {
    cachedZstdDecompress = (payload) => globalThis.fzstd.decompress(payload);
    return cachedZstdDecompress;
  }
  let lastError = null;
  for (const url of ZSTD_CDN_URLS) {
    try {
      const mod = await import(url);
      const fn = mod?.decompress ?? mod?.default?.decompress;
      if (typeof fn === 'function') {
        cachedZstdDecompress = (payload) => fn(payload);
        return cachedZstdDecompress;
      }
    } catch (err) {
      lastError = err;
    }
  }
  throw new Error(
    `本地 .hframes.zst 使用了 Zstandard 压缩，但浏览器未能加载 fzstd 解压模块（${lastError?.message ?? '网络不可用'}）。请联网重试、使用未压缩帧流，或改用服务器对局列表。`,
  );
}

function isHsadMagic(bytes) {
  return bytes.length >= 4
    && bytes[0] === 0x48
    && bytes[1] === 0x53
    && bytes[2] === 0x41
    && bytes[3] === 0x44;
}

async function decodeLocalArchiveFile(file) {
  const bytes = new Uint8Array(await file.arrayBuffer());
  let decoded;
  if (isHsadMagic(bytes)) {
    try {
      decoded = decodeSoaZstdArchive(bytes, cachedZstdDecompress ? { decompressZstd: cachedZstdDecompress } : {});
    } catch (err) {
      if ((err instanceof DecodeError || err?.name === 'DecodeError') && err.code === 'ZstdUnavailable') {
        const decompressZstd = await ensureZstdDecompressor();
        decoded = decodeSoaZstdArchive(bytes, { decompressZstd });
      } else {
        throw err;
      }
    }
  } else {
    decoded = decodeHps1PlusRawBundle(bytes);
  }
  if (!decoded.frames?.length) {
    throw new Error(`文件 ${file.name} 不包含有效帧数据`);
  }
  return {
    label: file.name,
    sourceType: 'local_file',
    meta: {
      filename: file.name,
      size_bytes: file.size,
      home_team_id: decoded.header?.home_team_id ?? '',
      away_team_id: decoded.header?.away_team_id ?? '',
    },
    header: decoded.header,
    frames: decoded.frames,
    events: decoded.events ?? [],
  };
}

async function apiFetch(path, { body, method, auth = state.auth } = {}) {
  const headers = new Headers();
  if (auth?.token) headers.set('Authorization', `Bearer ${auth.token}`);
  if (body) headers.set('Content-Type', 'application/json');
  const res = await fetch(path, {
    headers,
    method: method ?? (body ? 'POST' : 'GET'),
    body: body ? JSON.stringify(body) : undefined,
  });
  if (!res.ok) {
    const isJson = (res.headers.get('content-type') ?? '').includes('application/json');
    const data = isJson ? await res.json().catch(() => null) : null;
    throw new Error(data?.error?.message ?? data?.reason ?? `HTTP ${res.status}`);
  }
  return res;
}

async function connectServerAndLoadSims() {
  const statusEl = $('bt-server-status');
  const hintEl = $('bt-server-hint');
  if (window.location.protocol === 'file:') {
    state.serverAvailable = false;
    statusEl.textContent = '本地独立模式';
    hintEl.textContent = '当前以本地文件方式打开，无法连接 hoops-server；请使用“本地文件 (.hframes.zst)”上传对比。';
    $('sim-1').disabled = true;
    $('sim-2').disabled = true;
    return;
  }
  try {
    const tokRes = await apiFetch('/api/v1/auth/demo-token', {
      body: { role: 'spectator' },
      auth: null,
    });
    const tokData = await tokRes.json();
    state.auth = { role: 'spectator', token: tokData.token };
    const simsRes = await apiFetch('/api/v1/simulations');
    const list = await simsRes.json();
    const usable = (Array.isArray(list) ? list : [])
      .filter((s) => s.kind !== 'batch_fast' && s.lifecycle !== 'aborted')
      .sort((a, b) => {
        const finA = a.lifecycle === 'finished' ? 1 : 0;
        const finB = b.lifecycle === 'finished' ? 1 : 0;
        if (finA !== finB) return finB - finA;
        return (b.created_wall_ms ?? 0) - (a.created_wall_ms ?? 0);
      });
    state.serverAvailable = true;
    state.serverSims = usable;
    statusEl.textContent = `已连接服务器（${usable.length} 场可用）`;
    populateSimSelects(usable);
    if (usable.length < 2) {
      hintEl.textContent = `服务器在线，但当前仅有 ${usable.length} 场含帧流的对局；请先在主控制台运行至少 2 场对局或改用本地文件。`;
    } else {
      hintEl.textContent = `已拉取 ${usable.length} 场含帧流对局（优先显示已完赛场次），请选择两场进行盲测。`;
    }
  } catch (err) {
    state.serverAvailable = false;
    state.serverSims = [];
    statusEl.textContent = '离线模式（仅本地文件）';
    hintEl.textContent = `未检测到运行中的 hoops-server（${err.message}），已自动降级为仅本地文件模式。`;
    $('sim-1').replaceChildren(new Option('服务器不可用', ''));
    $('sim-2').replaceChildren(new Option('服务器不可用', ''));
    $('sim-1').disabled = true;
    $('sim-2').disabled = true;
  }
}

function populateSimSelects(sims) {
  const s1 = $('sim-1');
  const s2 = $('sim-2');
  if (!sims.length) {
    s1.replaceChildren(new Option('暂无可用对局', ''));
    s2.replaceChildren(new Option('暂无可用对局', ''));
    s1.disabled = true;
    s2.disabled = true;
    return;
  }
  const makeOpts = () => sims.map((sim) => {
    const tag = sim.lifecycle === 'finished' ? '已完赛' : '进行中';
    const shortId = String(sim.sim_id).slice(0, 8);
    const label = `[${tag}] ${teamName(sim.home_team_id)} vs ${teamName(sim.away_team_id)} (${sim.score_home}–${sim.score_away}, ${sim.last_tick ?? 0}帧, ${shortId})`;
    return new Option(label, sim.sim_id);
  });
  s1.replaceChildren(...makeOpts());
  s2.replaceChildren(...makeOpts());
  if (sims.length > 1) s2.selectedIndex = 1;
  s1.disabled = false;
  s2.disabled = false;
}

async function fetchServerSimulation(simId, startTick, endTick) {
  const sim = state.serverSims.find((s) => s.sim_id === simId);
  if (!sim) throw new Error(`未找到对局：${simId}`);
  const params = new URLSearchParams({ stream: 'public', format: 'raw' });
  if (startTick !== null) params.set('from_tick', String(startTick));
  if (endTick !== null) params.set('to_tick', String(endTick));
  const res = await apiFetch(`/api/v1/simulations/${encodeURIComponent(simId)}/frames?${params.toString()}`);
  const bytes = new Uint8Array(await res.arrayBuffer());
  const decoded = decodeHps1PlusRawBundle(bytes);
  if (!decoded.frames?.length) {
    throw new Error(`对局 ${simId.slice(0, 8)} 在指定帧区间内没有帧数据`);
  }
  return {
    label: `${simId.slice(0, 8)} · ${teamName(sim.home_team_id)} vs ${teamName(sim.away_team_id)}`,
    sourceType: 'server_sim',
    meta: {
      sim_id: sim.sim_id,
      rule_id: sim.rule_id,
      kind: sim.kind,
      lifecycle: sim.lifecycle,
      home_team_id: sim.home_team_id,
      away_team_id: sim.away_team_id,
    },
    header: decoded.header,
    frames: decoded.frames,
    events: decoded.events ?? [],
  };
}

function sliceStream(rawStream, startTick, endTick) {
  const frames = rawStream.frames.filter(
    (f) => (startTick === null || f.tick >= startTick) && (endTick === null || f.tick <= endTick),
  );
  if (!frames.length) {
    throw new Error(`输入源在帧区间 [${startTick ?? 0}, ${endTick ?? '末帧'}] 内无可用帧`);
  }
  const minT = frames[0].tick;
  const maxT = frames[frames.length - 1].tick;
  const events = (rawStream.events ?? []).filter((e) => e.tick >= minT && e.tick <= maxT);
  return {
    ...rawStream,
    frames,
    events,
    scoreEvents: scoreEventsByTick(events),
    passEvents: passEventsByTick(events),
  };
}

function computeDiagnostics(stream) {
  const { frames, events } = stream;
  const first = frames[0];
  const last = frames[frames.length - 1];

  const liveFrames = frames.filter((f) => f.game_phase === 1);
  const sampleFrames = liveFrames.length > 0 ? liveFrames : frames;

  let speedSum = 0;
  let playerSamples = 0;
  let stationarySamples = 0;
  let sprintSamples = 0;

  for (const f of sampleFrames) {
    for (let s = 0; s < 10; s += 1) {
      const p = f.players[s];
      if (!p || p.roster_idx === 0xff) continue;
      const speed = Math.hypot(p.vx_dm_s, p.vy_dm_s) / 10;
      speedSum += speed;
      playerSamples += 1;
      if (speed < 0.2) stationarySamples += 1;
      if (speed >= 5.5) sprintSamples += 1;
    }
  }

  let shotsReleased = 0;
  let shotsResolved = 0;
  let shotsMade = 0;
  let twoPtMade = 0;
  let threePtMade = 0;
  let passesReleased = 0;
  let passesCompleted = 0;
  let turnovers = 0;

  for (const ev of events ?? []) {
    const p = ev.payload;
    if (!p) continue;
    if (p.ShotReleased) shotsReleased += 1;
    if (p.ShotResolved) {
      shotsResolved += 1;
      if (p.ShotResolved.points_awarded > 0) {
        shotsMade += 1;
        if (p.ShotResolved.points_awarded === 3) threePtMade += 1;
        else if (p.ShotResolved.points_awarded === 2) twoPtMade += 1;
      }
    }
    if (p.PassReleased) passesReleased += 1;
    if (p.PassCompleted) passesCompleted += 1;
    if (p.TurnoverCommitted) turnovers += 1;
  }

  return {
    total_ticks: frames.length,
    live_ticks: liveFrames.length,
    first_tick: first.tick,
    last_tick: last.tick,
    start_score: { home: first.score_home, away: first.score_away },
    end_score: { home: last.score_home, away: last.score_away },
    shots_released: shotsReleased,
    shots_resolved: shotsResolved,
    shots_made: shotsMade,
    two_pt_made: twoPtMade,
    three_pt_made: threePtMade,
    passes_released: passesReleased,
    passes_completed: passesCompleted,
    turnovers,
    avg_speed_mps: playerSamples > 0 ? Number((speedSum / playerSamples).toFixed(2)) : 0,
    stationary_frames: stationarySamples,
    player_frame_samples: playerSamples,
    stationary_ratio: playerSamples > 0 ? Number((stationarySamples / playerSamples).toFixed(4)) : 0,
    sprint_ratio: playerSamples > 0 ? Number((sprintSamples / playerSamples).toFixed(4)) : 0,
  };
}

function startBlindRound(stream1, stream2) {
  state.roundId += 1;
  const swap = Math.random() < 0.5;
  state.blindA = swap ? stream2 : stream1;
  state.blindB = swap ? stream1 : stream2;
  state.maxLen = Math.max(state.blindA.frames.length, state.blindB.frames.length);
  state.playhead = 0;
  state.paused = true;
  state.lastDrawnA = -1;
  state.lastDrawnB = -1;
  state.lastExportPayload = null;

  rendererA.setRule(inferRuleId(state.blindA.header, state.blindA.meta));
  rendererB.setRule(inferRuleId(state.blindB.header, state.blindB.meta));
  rendererA.setPassEvents(state.blindA.passEvents);
  rendererB.setPassEvents(state.blindB.passEvents);
  rendererA.resetLabelLayout();
  rendererB.resetLabelLayout();
  fxA.reset(state.blindA.frames[0]);
  fxB.reset(state.blindB.frames[0]);

  $('bt-setup-card').hidden = true;
  $('bt-stage').hidden = false;
  $('bt-reveal-card').hidden = true;
  $('bt-eval-card').hidden = false;
  resetEvalForm();

  const slider = $('bt-slider');
  slider.min = '0';
  slider.max = String(Math.max(0, state.maxLen - 1));
  slider.value = '0';
  $('btn-play').textContent = '播放';

  setNotice('');
  requestAnimationFrame(() => drawBoth(true));
}

function resetEvalForm() {
  for (const r of document.querySelectorAll('input[name="bt-verdict"]')) r.checked = false;
  for (const c of document.querySelectorAll('.bt-check-item')) c.checked = false;
  $('bt-notes').value = '';
}

function updateHud(prefix, frame) {
  if (!frame) return;
  $(`hud-${prefix}-score`).textContent = `主 ${frame.score_home} – ${frame.score_away} 客`;
  $(`hud-${prefix}-quarter`).textContent = frame.quarter <= 4 ? `第 ${frame.quarter} 节` : `加时 ${frame.quarter - 4}`;
  $(`hud-${prefix}-clock`).textContent = formatClock(frame.game_clock_ds);
  $(`hud-${prefix}-sc`).textContent = frame.shot_clock_ds < 0xfffe ? (frame.shot_clock_ds / 10).toFixed(1) : '—';
  $(`hud-${prefix}-phase`).textContent =
    frame.game_phase === 1 && frame.possession_side === 2 && frame.ball_state === 4
      ? '拨球争抢'
      : (PHASE_NAMES[frame.game_phase] ?? '—');
  $(`hud-${prefix}-tick`).textContent = `帧 ${frame.tick}`;
}

function renderOneCourt(stream, renderer, fx, playhead, lastDrawn, prefix) {
  const clamped = Math.max(0, Math.min(playhead, stream.frames.length - 1));
  const sample = sampleReplay(stream.frames, null, EMPTY_SIDECARS, clamped, null);
  if (!sample) return lastDrawn;
  const { index: idx, frame: first, next: second, alpha } = sample;
  const start = lastDrawn < 0 ? idx : Math.min(lastDrawn, idx);
  fx.consume(stream.frames, start, idx, stream.scoreEvents);
  const effects = fx.at(first.tick + alpha);
  const history = stream.frames.slice(Math.max(0, idx - 15), idx + 1);
  renderer.renderInterpolated(
    first,
    second,
    alpha,
    stream.header,
    null,
    sample,
    history,
    effects,
    stream.frames[idx + 2] ?? null,
  );
  if (lastDrawn !== idx) updateHud(prefix, first);
  return idx;
}

function drawBoth(forceResetFx = false) {
  if (!state.blindA || !state.blindB) return;
  if (forceResetFx) {
    const idxA = Math.min(Math.floor(state.playhead), state.blindA.frames.length - 1);
    const idxB = Math.min(Math.floor(state.playhead), state.blindB.frames.length - 1);
    fxA.reset(state.blindA.frames[idxA]);
    fxB.reset(state.blindB.frames[idxB]);
    state.lastDrawnA = -1;
    state.lastDrawnB = -1;
  }
  state.lastDrawnA = renderOneCourt(state.blindA, rendererA, fxA, state.playhead, state.lastDrawnA, 'a');
  state.lastDrawnB = renderOneCourt(state.blindB, rendererB, fxB, state.playhead, state.lastDrawnB, 'b');

  const curIdx = Math.floor(state.playhead);
  $('bt-slider').value = String(curIdx);
  $('bt-slider-label').textContent = `${curIdx + 1} / ${state.maxLen} 帧`;
}

function seekRelative(targetIdx) {
  if (!state.maxLen) return;
  state.playhead = Math.max(0, Math.min(targetIdx, state.maxLen - 1));
  drawBoth(true);
}

function togglePlay() {
  if (!state.blindA || !state.blindB) return;
  if (state.paused && state.playhead >= state.maxLen - 1) {
    state.playhead = 0;
    drawBoth(true);
  }
  state.paused = !state.paused;
  $('btn-play').textContent = state.paused ? '播放' : '暂停';
}

function stepRaf(now) {
  const elapsed = state.lastRafMs ? Math.min(0.1, (now - state.lastRafMs) / 1000) : 0;
  state.lastRafMs = now;
  if (state.blindA && state.blindB && !state.paused && state.maxLen > 1) {
    const nextPos = state.playhead + elapsed * state.speed * 10;
    if (nextPos >= state.maxLen - 1) {
      if (state.loop) {
        state.playhead = 0;
        drawBoth(true);
      } else {
        state.playhead = state.maxLen - 1;
        state.paused = true;
        $('btn-play').textContent = '播放';
        drawBoth(false);
      }
    } else {
      state.playhead = nextPos;
      drawBoth(false);
    }
  }
  requestAnimationFrame(stepRaf);
}

function formatEventMetric(made, att, extra = '') {
  if (att === 0 && made === 0) return '—';
  return `${made} / ${att}${extra}`;
}

function submitVerdictAndReveal() {
  const checked = document.querySelector('input[name="bt-verdict"]:checked');
  if (!checked) {
    setNotice('请先选择盲测结论（A 更自然 / B 更自然 / 没有差异 / 两个都有问题）。', true);
    return;
  }
  setNotice('');
  state.paused = true;
  $('btn-play').textContent = '播放';

  const choice = checked.value;
  const checklist = Array.from(document.querySelectorAll('.bt-check-item:checked')).map((el) => el.value);
  const notes = $('bt-notes').value.trim();

  const diagA = computeDiagnostics(state.blindA);
  const diagB = computeDiagnostics(state.blindB);

  let preferredSourceLabel = null;
  if (choice === 'a_better') preferredSourceLabel = state.blindA.label;
  else if (choice === 'b_better') preferredSourceLabel = state.blindB.label;

  state.lastExportPayload = {
    schema: 'hoops_blind_test_verdict_v1',
    timestamp: new Date().toISOString(),
    round_id: state.roundId,
    tick_window: { ...state.tickWindow },
    verdict: {
      choice,
      choice_label: VERDICT_LABELS[choice],
      preferred_source_label: preferredSourceLabel,
      checklist,
      notes,
    },
    blind_assignment: {
      A: { label: state.blindA.label, source_type: state.blindA.sourceType, meta: state.blindA.meta },
      B: { label: state.blindB.label, source_type: state.blindB.sourceType, meta: state.blindB.meta },
    },
    diagnostics: { A: diagA, B: diagB },
  };

  $('diag-col-a').textContent = `比赛 A：${state.blindA.label}`;
  $('diag-col-b').textContent = `比赛 B：${state.blindB.label}`;

  const summaryEl = $('bt-reveal-summary');
  summaryEl.replaceChildren();
  const lines = [
    `主观结论：${VERDICT_LABELS[choice]}${preferredSourceLabel ? ` → 对应真实版本：${preferredSourceLabel}` : ''}`,
    `比赛 A 真实来源：${state.blindA.label}`,
    `比赛 B 真实来源：${state.blindB.label}`,
  ];
  if (checklist.length) lines.push(`勾选快评项：${checklist.join('、')}`);
  if (notes) lines.push(`观察备注：${notes}`);
  for (const text of lines) {
    const p = document.createElement('div');
    p.textContent = text;
    summaryEl.append(p);
  }

  const rows = [
    ['真实来源', state.blindA.label, state.blindB.label],
    [
      '帧区间 / 总帧数',
      `${diagA.first_tick}–${diagA.last_tick}（${diagA.total_ticks} 帧）`,
      `${diagB.first_tick}–${diagB.last_tick}（${diagB.total_ticks} 帧）`,
    ],
    [
      '片段起点 → 终点比分',
      `${diagA.start_score.home}–${diagA.start_score.away} → ${diagA.end_score.home}–${diagA.end_score.away}`,
      `${diagB.start_score.home}–${diagB.start_score.away} → ${diagB.end_score.home}–${diagB.end_score.away}`,
    ],
    [
      '投篮命中 / 出手',
      formatEventMetric(diagA.shots_made, diagA.shots_released, diagA.shots_made ? `（2分 ${diagA.two_pt_made} / 3分 ${diagA.three_pt_made}）` : ''),
      formatEventMetric(diagB.shots_made, diagB.shots_released, diagB.shots_made ? `（2分 ${diagB.two_pt_made} / 3分 ${diagB.three_pt_made}）` : ''),
    ],
    [
      '传球完成 / 释放',
      formatEventMetric(diagA.passes_completed, diagA.passes_released),
      formatEventMetric(diagB.passes_completed, diagB.passes_released),
    ],
    [
      '失误次数',
      state.blindA.events.length ? String(diagA.turnovers) : '—',
      state.blindB.events.length ? String(diagB.turnovers) : '—',
    ],
    [
      '活球球员平均速度',
      `${diagA.avg_speed_mps.toFixed(2)} m/s`,
      `${diagB.avg_speed_mps.toFixed(2)} m/s`,
    ],
    [
      '静止帧占比 (<0.2 m/s)',
      `${(diagA.stationary_ratio * 100).toFixed(1)}%（${diagA.stationary_frames} 人帧）`,
      `${(diagB.stationary_ratio * 100).toFixed(1)}%（${diagB.stationary_frames} 人帧）`,
    ],
    [
      '高速冲刺占比 (≥5.5 m/s)',
      `${(diagA.sprint_ratio * 100).toFixed(1)}%`,
      `${(diagB.sprint_ratio * 100).toFixed(1)}%`,
    ],
  ];

  const tbody = $('bt-diag-body');
  tbody.replaceChildren(
    ...rows.map(([metric, valA, valB]) => {
      const tr = document.createElement('tr');
      for (const cellText of [metric, valA, valB]) {
        const td = document.createElement('td');
        td.textContent = cellText;
        tr.append(td);
      }
      return tr;
    }),
  );

  $('bt-reveal-card').hidden = false;
  $('bt-reveal-card').scrollIntoView({ behavior: 'smooth', block: 'nearest' });
}

function exportVerdictJson() {
  if (!state.lastExportPayload) return;
  const blob = new Blob([JSON.stringify(state.lastExportPayload, null, 2)], { type: 'application/json' });
  const url = URL.createObjectURL(blob);
  const a = document.createElement('a');
  a.href = url;
  a.download = `hoops_blind_test_round_${state.roundId}.json`;
  a.click();
  URL.revokeObjectURL(url);
}

function switchMode(mode) {
  state.mode = mode;
  const isLocal = mode === 'local';
  $('tab-mode-local').classList.toggle('active', isLocal);
  $('tab-mode-local').setAttribute('aria-selected', String(isLocal));
  $('tab-mode-server').classList.toggle('active', !isLocal);
  $('tab-mode-server').setAttribute('aria-selected', String(!isLocal));
  $('bt-local-pane').hidden = !isLocal;
  $('bt-server-pane').hidden = isLocal;
}

async function handleStartBlind() {
  const btn = $('btn-start-blind');
  btn.disabled = true;
  setNotice('正在解码并准备盲测对比…');
  try {
    const startTick = parseOptionalInt('cfg-start-tick');
    const endTick = parseOptionalInt('cfg-end-tick');
    if (startTick !== null && endTick !== null && startTick > endTick) {
      throw new Error(`起始帧（${startTick}）不能大于结束帧（${endTick}）`);
    }
    state.tickWindow = { start_tick: startTick, end_tick: endTick };

    let raw1;
    let raw2;
    if (state.mode === 'local') {
      const f1 = state.localFiles[0];
      const f2 = state.localFiles[1];
      if (!f1 || !f2) {
        throw new Error('请先选择两份本地 .hframes.zst 或帧流文件。');
      }
      [raw1, raw2] = await Promise.all([decodeLocalArchiveFile(f1), decodeLocalArchiveFile(f2)]);
    } else {
      if (!state.serverAvailable) {
        throw new Error('服务器当前不可用，请切换到“本地文件 (.hframes.zst)”模式。');
      }
      const id1 = $('sim-1').value;
      const id2 = $('sim-2').value;
      if (!id1 || !id2) {
        throw new Error('请在下拉列表中选择两场服务器对局。');
      }
      [raw1, raw2] = await Promise.all([
        fetchServerSimulation(id1, startTick, endTick),
        fetchServerSimulation(id2, startTick, endTick),
      ]);
    }

    const s1 = sliceStream(raw1, startTick, endTick);
    const s2 = sliceStream(raw2, startTick, endTick);
    state.loadedRaw = [s1, s2];
    startBlindRound(s1, s2);
  } catch (err) {
    setNotice(`准备盲测失败：${err.message}`, true);
  } finally {
    btn.disabled = false;
  }
}

function returnToSetup() {
  state.paused = true;
  $('btn-play').textContent = '播放';
  $('bt-stage').hidden = true;
  $('bt-setup-card').hidden = false;
  setNotice('');
}

function bindEvents() {
  $('tab-mode-local').onclick = () => switchMode('local');
  $('tab-mode-server').onclick = () => switchMode('server');
  $('btn-refresh-sims').onclick = () => void connectServerAndLoadSims();

  $('file-1').onchange = (e) => {
    const file = e.target.files?.[0] ?? null;
    state.localFiles[0] = file;
    $('file-1-info').textContent = file ? `${file.name} (${(file.size / 1024).toFixed(1)} KB)` : '未选择文件';
  };
  $('file-2').onchange = (e) => {
    const file = e.target.files?.[0] ?? null;
    state.localFiles[1] = file;
    $('file-2-info').textContent = file ? `${file.name} (${(file.size / 1024).toFixed(1)} KB)` : '未选择文件';
  };

  $('btn-start-blind').onclick = () => void handleStartBlind();
  $('btn-play').onclick = () => togglePlay();
  $('btn-step-back').onclick = () => {
    state.paused = true;
    $('btn-play').textContent = '播放';
    seekRelative(Math.floor(state.playhead) - 1);
  };
  $('btn-step-fwd').onclick = () => {
    state.paused = true;
    $('btn-play').textContent = '播放';
    seekRelative(Math.floor(state.playhead) + 1);
  };
  $('bt-slider').oninput = (e) => {
    state.paused = true;
    $('btn-play').textContent = '播放';
    seekRelative(Number(e.target.value));
  };
  $('bt-speed').onchange = (e) => {
    state.speed = Number(e.target.value) || 1;
  };
  $('bt-loop').onchange = (e) => {
    state.loop = e.target.checked;
  };
  $('btn-change-source').onclick = () => returnToSetup();
  $('btn-back-setup').onclick = () => returnToSetup();
  $('btn-submit-verdict').onclick = () => submitVerdictAndReveal();
  $('btn-export-json').onclick = () => exportVerdictJson();
  $('btn-new-round').onclick = () => {
    if (state.loadedRaw[0] && state.loadedRaw[1]) {
      startBlindRound(state.loadedRaw[0], state.loadedRaw[1]);
    }
  };

  window.addEventListener('keydown', (e) => {
    if ($('bt-stage').hidden) return;
    const tag = e.target?.tagName;
    if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT') return;
    if (e.code === 'Space') {
      e.preventDefault();
      togglePlay();
    } else if (e.code === 'ArrowLeft') {
      e.preventDefault();
      state.paused = true;
      $('btn-play').textContent = '播放';
      seekRelative(Math.floor(state.playhead) - 1);
    } else if (e.code === 'ArrowRight') {
      e.preventDefault();
      state.paused = true;
      $('btn-play').textContent = '播放';
      seekRelative(Math.floor(state.playhead) + 1);
    }
  });

  const ro = new ResizeObserver(() => {
    if (state.blindA && state.blindB) drawBoth(false);
  });
  ro.observe($('court-a'));
  ro.observe($('court-b'));
}

bindEvents();
void connectServerAndLoadSims();
requestAnimationFrame(stepRaf);
