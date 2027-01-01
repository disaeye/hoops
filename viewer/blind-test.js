import { decodeHps1PlusRawBundle, decodeSoaZstdArchive, DecodeError } from './codec.js';
import { CourtRenderer, PHASE_NAMES } from './renderer.js';
import { sampleReplay } from './replay-state.js';
import {
  PlaybackEffects,
  passEventsByTick,
  scoreEventsByTick,
  timelineMarkersFromEvents,
} from './playback-fx.js';

const $ = (id) => (typeof document !== 'undefined' ? document.getElementById(id) : null);

export const BLIND_PACK_SCHEMA = 'hoops_blind_pack_v1';

export const VERDICT_LABELS = {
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

function teamName(id) {
  return Object.hasOwn(TEAM_NAMES_ZH, id) ? TEAM_NAMES_ZH[id] : (id || '未知球队');
}

function formatClock(ds) {
  return `${String(Math.floor(ds / 600)).padStart(2, '0')}:${String(Math.floor(ds / 10) % 60).padStart(2, '0')}.${ds % 10}`;
}

function inferRuleId(header, meta) {
  if (meta?.rule_id) return meta.rule_id;
  if (meta?.rule) return meta.rule;
  if (header?.court_length_mm && header.court_length_mm < 28500) return 'fiba';
  return 'nba';
}

export function parseBlindPackManifest(raw) {
  const data = typeof raw === 'string' ? JSON.parse(raw) : raw;
  if (!data || typeof data !== 'object') {
    throw new Error('盲测包 manifest 格式无效');
  }
  if (data.schema !== BLIND_PACK_SCHEMA) {
    throw new Error(`不支持的盲测包 schema：${String(data.schema ?? '空')}（期望 ${BLIND_PACK_SCHEMA}）`);
  }
  if (!Array.isArray(data.entries) || data.entries.length !== 2) {
    throw new Error('盲测包 manifest 必须包含恰好 2 个 entries 槽位');
  }
  const entries = data.entries.map((entry, idx) => {
    if (!entry || typeof entry !== 'object') {
      throw new Error(`盲测包 entries[${idx}] 格式无效`);
    }
    const slotId = String(entry.slot_id ?? '').trim();
    const file = String(entry.file ?? '').trim();
    if (!slotId || !file) {
      throw new Error(`盲测包 entries[${idx}] 缺少 slot_id 或 file`);
    }
    return {
      slot_id: slotId,
      file,
      reveal_label: String(entry.reveal_label ?? slotId),
      git_rev: entry.git_rev ? String(entry.git_rev) : 'unknown',
      policy_override: entry.policy_override ?? null,
      output_sha256: entry.output_sha256 ? String(entry.output_sha256) : null,
    };
  });
  const firstDiff = Number.isInteger(data.first_hash_difference_tick) && data.first_hash_difference_tick >= 0
    ? data.first_hash_difference_tick
    : null;
  const rawWin = data.default_window && typeof data.default_window === 'object' ? data.default_window : null;
  const startTick = rawWin && Number.isInteger(rawWin.start_tick) && rawWin.start_tick >= 0 ? rawWin.start_tick : null;
  const endTick = rawWin && Number.isInteger(rawWin.end_tick) && rawWin.end_tick >= 0 ? rawWin.end_tick : null;
  return {
    schema: BLIND_PACK_SCHEMA,
    pack_id: String(data.pack_id ?? ''),
    match: data.match && typeof data.match === 'object' ? { ...data.match } : {},
    default_window: startTick !== null || endTick !== null ? { start_tick: startTick, end_tick: endTick } : null,
    first_hash_difference_tick: firstDiff,
    entries,
  };
}

export function computePackWindow(manifest) {
  if (manifest?.default_window) {
    const { start_tick: s = null, end_tick: e = null } = manifest.default_window;
    if (Number.isInteger(s) || Number.isInteger(e)) {
      return {
        start_tick: Number.isInteger(s) && s >= 0 ? s : null,
        end_tick: Number.isInteger(e) && e >= 0 ? e : null,
      };
    }
  }
  const diff = manifest?.first_hash_difference_tick;
  if (Number.isInteger(diff) && diff >= 0) {
    return {
      start_tick: Math.max(0, diff - 30),
      end_tick: diff + 150,
    };
  }
  return { start_tick: null, end_tick: null };
}

/**
 * Strictly blinded metadata safe to render in the DOM before verdict submission.
 * Never exposes reveal_label, git_rev, policy_override, or output_sha256.
 */
export function buildPublicPackSummary(manifest) {
  const win = computePackWindow(manifest);
  return {
    pack_id: manifest.pack_id,
    match: manifest.match ? { ...manifest.match } : {},
    default_window: win,
    first_hash_difference_tick: manifest.first_hash_difference_tick ?? null,
    slots: manifest.entries.map((e) => ({ slot_id: e.slot_id, file: e.file })),
  };
}

export function assignBlindSlots(stream1, stream2, swap = Math.random() < 0.5) {
  const swapped = Boolean(swap);
  return {
    blindA: swapped ? stream2 : stream1,
    blindB: swapped ? stream1 : stream2,
    swapped,
  };
}

export function indexSidecars(sidecars) {
  const bySide = [new Map(), new Map()];
  for (const sc of sidecars ?? []) {
    if (sc && (sc.side === 0 || sc.side === 1) && Number.isInteger(sc.tick)) {
      bySide[sc.side].set(sc.tick, sc);
    }
  }
  return bySide;
}

export function sliceStream(rawStream, startTick, endTick) {
  const frames = rawStream.frames.filter(
    (f) => (startTick === null || f.tick >= startTick) && (endTick === null || f.tick <= endTick),
  );
  if (!frames.length) {
    throw new Error(`输入源在帧区间 [${startTick ?? 0}, ${endTick ?? '末帧'}] 内无可用帧`);
  }
  const minT = frames[0].tick;
  const maxT = frames[frames.length - 1].tick;
  const events = (rawStream.events ?? []).filter((e) => e.tick >= minT && e.tick <= maxT);
  const sidecars = (rawStream.sidecars ?? []).filter((sc) => sc.tick >= minT && sc.tick <= maxT);
  return {
    ...rawStream,
    frames,
    events,
    sidecars,
    sidecarsBySide: indexSidecars(sidecars),
    scoreEvents: scoreEventsByTick(events),
    passEvents: passEventsByTick(events),
  };
}

export function computeDiagnostics(stream) {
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
  let blocks = 0;
  let passesReleased = 0;
  let passesCompleted = 0;
  let turnovers = 0;
  let liveSteals = 0;
  let oobViolations = 0;
  let foulsAssessed = 0;
  let refereeCalls = 0;

  for (const ev of events ?? []) {
    const p = ev.payload;
    if (!p) continue;
    if (p.ShotReleased) shotsReleased += 1;
    if (p.ShotResolved) {
      shotsResolved += 1;
      if (p.ShotResolved.is_blocked) blocks += 1;
      if (p.ShotResolved.points_awarded > 0) {
        shotsMade += 1;
        if (p.ShotResolved.points_awarded === 3) threePtMade += 1;
        else if (p.ShotResolved.points_awarded === 2) twoPtMade += 1;
      }
    }
    if (p.PassReleased) passesReleased += 1;
    if (p.PassCompleted) passesCompleted += 1;
    if (p.TurnoverCommitted) {
      turnovers += 1;
      if (p.TurnoverCommitted.is_live_steal) liveSteals += 1;
    }
    if (p.ViolationTriggered && p.ViolationTriggered.rule_code === 1) {
      oobViolations += 1;
    }
    if (p.FoulAssessedRecord) foulsAssessed += 1;
    if (p.RefereeInitialCall) refereeCalls += 1;
  }

  const fouls = foulsAssessed > 0 ? foulsAssessed : refereeCalls;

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
    blocks,
    passes_released: passesReleased,
    passes_completed: passesCompleted,
    turnovers,
    live_steals: liveSteals,
    oob_violations: oobViolations,
    fouls,
    avg_speed_mps: playerSamples > 0 ? Number((speedSum / playerSamples).toFixed(2)) : 0,
    stationary_frames: stationarySamples,
    player_frame_samples: playerSamples,
    stationary_ratio: playerSamples > 0 ? Number((stationarySamples / playerSamples).toFixed(4)) : 0,
    sprint_ratio: playerSamples > 0 ? Number((sprintSamples / playerSamples).toFixed(4)) : 0,
  };
}

export function mergeTimelineMarkers(streamA, streamB, maxLen) {
  if (!maxLen || maxLen <= 1) return [];
  const byKey = new Map();
  for (const stream of [streamA, streamB]) {
    if (!stream?.frames?.length) continue;
    const baseTick = stream.frames[0].tick;
    for (const m of timelineMarkersFromEvents(stream.events ?? [])) {
      const idx = Math.max(0, Math.min(maxLen - 1, m.tick - baseTick));
      const key = `${m.kind}:${idx}`;
      const existing = byKey.get(key);
      if (!existing) {
        byKey.set(key, { index: idx, kind: m.kind, pts: m.pts ?? 0 });
      } else if (m.kind === 'score' && (m.pts ?? 0) > existing.pts) {
        existing.pts = m.pts;
      }
    }
  }
  return Array.from(byKey.values()).sort((a, b) => a.index - b.index);
}

export function buildVerdictPayload({
  roundId,
  tickWindow,
  choice,
  checklist,
  behaviorObservations,
  notes,
  blindA,
  blindB,
  pack = null,
}) {
  const diagA = computeDiagnostics(blindA);
  const diagB = computeDiagnostics(blindB);
  let preferredSourceLabel = null;
  if (choice === 'a_better') preferredSourceLabel = blindA.label;
  else if (choice === 'b_better') preferredSourceLabel = blindB.label;

  const payload = {
    schema: 'hoops_blind_test_verdict_v1',
    timestamp: new Date().toISOString(),
    round_id: roundId,
    tick_window: { ...tickWindow },
    verdict: {
      choice,
      choice_label: VERDICT_LABELS[choice] ?? choice,
      preferred_source_label: preferredSourceLabel,
      checklist: [...(checklist ?? [])],
      behavior_observations: behaviorObservations ? { ...behaviorObservations } : {},
      notes: notes ?? '',
    },
    blind_assignment: {
      A: { label: blindA.label, source_type: blindA.sourceType, meta: blindA.meta },
      B: { label: blindB.label, source_type: blindB.sourceType, meta: blindB.meta },
    },
    diagnostics: { A: diagA, B: diagB },
  };
  if (pack) {
    payload.blind_pack = {
      pack_id: pack.pack_id,
      match: pack.match,
      first_hash_difference_tick: pack.first_hash_difference_tick,
    };
  }
  return payload;
}

function isHsadMagic(bytes) {
  return bytes.length >= 4
    && bytes[0] === 0x48
    && bytes[1] === 0x53
    && bytes[2] === 0x41
    && bytes[3] === 0x44;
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

export async function decodeArchiveBytes(
  bytes,
  label,
  sourceType,
  meta,
  { decodeSoa = decodeSoaZstdArchive, decodeRaw = decodeHps1PlusRawBundle } = {},
) {
  const safeErrorLabel = sourceType === 'blind_pack'
    ? (meta?.slot_id || '盲测槽位')
    : (label || '输入源');
  let decoded;
  try {
    if (isHsadMagic(bytes)) {
      try {
        decoded = decodeSoa(bytes, cachedZstdDecompress ? { decompressZstd: cachedZstdDecompress } : {});
      } catch (err) {
        if ((err instanceof DecodeError || err?.name === 'DecodeError') && err.code === 'ZstdUnavailable') {
          const decompressZstd = await ensureZstdDecompressor();
          decoded = decodeSoa(bytes, { decompressZstd });
        } else {
          throw err;
        }
      }
    } else {
      decoded = decodeRaw(bytes);
    }
  } catch (err) {
    if (sourceType === 'blind_pack') {
      throw new Error(`盲测槽位 ${safeErrorLabel} 解码失败：${err?.message ?? String(err)}`);
    }
    throw err;
  }
  if (!decoded.frames?.length) {
    throw new Error(`输入源 ${safeErrorLabel} 不包含有效帧数据`);
  }
  return {
    label: sourceType === 'blind_pack' ? (meta?.reveal_label ?? safeErrorLabel) : label,
    sourceType,
    meta: {
      ...meta,
      home_team_id: decoded.header?.home_team_id ?? meta?.home_team_id ?? '',
      away_team_id: decoded.header?.away_team_id ?? meta?.away_team_id ?? '',
    },
    header: decoded.header,
    frames: decoded.frames,
    events: decoded.events ?? [],
    sidecars: decoded.sidecars ?? [],
  };
}

async function decodeLocalArchiveFile(file) {
  const bytes = new Uint8Array(await file.arrayBuffer());
  return decodeArchiveBytes(bytes, file.name, 'local_file', {
    filename: file.name,
    size_bytes: file.size,
  });
}

function initBrowserApp() {
  const rendererA = new CourtRenderer($('court-a'));
  const rendererB = new CourtRenderer($('court-b'));
  const fxA = new PlaybackEffects();
  const fxB = new PlaybackEffects();

  for (const r of [rendererA, rendererB]) {
    r.showDebug = false;
    r.setTacticalOverlays(false);
  }

  const state = {
    mode: 'local', // 'pack' | 'local' | 'server'
    auth: null,
    serverAvailable: false,
    serverSims: [],
    localFiles: [null, null],
    packState: null, // { manifest, filesByName?: Map<string, File>, baseUrl?: string }
    activePack: null,
    loadedRaw: [null, null],
    blindA: null,
    blindB: null,
    roundId: 0,
    tickWindow: { start_tick: null, end_tick: null },
    tacticalOverlays: false,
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

  function parseOptionalInt(id) {
    const raw = $(id).value.trim();
    if (!raw) return null;
    const n = Number(raw);
    if (!Number.isInteger(n) || n < 0) {
      throw new Error(`帧号参数无效：${raw}（需为非负整数）`);
    }
    return n;
  }

  function applyPackWindowInputs(manifest) {
    const win = computePackWindow(manifest);
    $('cfg-start-tick').value = win.start_tick !== null ? String(win.start_tick) : '';
    $('cfg-end-tick').value = win.end_tick !== null ? String(win.end_tick) : '';
  }

  function renderPublicPackInfo(manifest, missingFiles = []) {
    const pub = buildPublicPackSummary(manifest);
    const parts = [`盲测包 ${pub.pack_id || '未命名'}`];
    if (pub.match?.home && pub.match?.away) {
      parts.push(`${teamName(pub.match.home)} vs ${teamName(pub.match.away)}`);
    }
    if (pub.match?.seed !== undefined) parts.push(`seed=${pub.match.seed}`);
    if (pub.match?.possession !== undefined && pub.match?.possession !== null) {
      parts.push(`回合切片 #${pub.match.possession}`);
    }
    if (pub.first_hash_difference_tick !== null) {
      parts.push(`首个分歧帧 ${pub.first_hash_difference_tick}`);
    }
    if (pub.default_window.start_tick !== null || pub.default_window.end_tick !== null) {
      parts.push(`预填窗口 [${pub.default_window.start_tick ?? 0}, ${pub.default_window.end_tick ?? '末帧'}]`);
    }
    parts.push(`槽位文件：${pub.slots.map((s) => s.file).join(' / ')}`);
    if (missingFiles.length) {
      parts.push(`缺少文件：${missingFiles.join('、')}`);
    }
    $('pack-info').textContent = parts.join(' · ');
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
      hintEl.textContent = '当前以本地文件方式打开，无法连接 hoops-server；请使用“盲测包”或“本地文件”对比。';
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
      hintEl.textContent = `未检测到运行中的 hoops-server（${err.message}），已自动降级为仅本地文件/盲测包模式。`;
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
      sidecars: decoded.sidecars ?? [],
    };
  }

  async function handlePackFileSelection(fileList) {
    const files = Array.from(fileList ?? []);
    if (!files.length) return;
    const byName = new Map();
    for (const f of files) {
      byName.set(f.name, f);
    }
    const manifestFile = byName.get('manifest.json') ?? files.find((f) => f.name.endsWith('.json'));
    if (!manifestFile) {
      setNotice('所选文件中未找到 manifest.json。', true);
      return;
    }
    try {
      const manifest = parseBlindPackManifest(await manifestFile.text());
      const missing = manifest.entries.filter((e) => !byName.has(e.file)).map((e) => e.file);
      state.packState = { manifest, filesByName: byName, baseUrl: null };
      applyPackWindowInputs(manifest);
      renderPublicPackInfo(manifest, missing);
      if (missing.length) {
        setNotice(`盲测包缺少帧流文件：${missing.join('、')}`, true);
      } else {
        setNotice('盲测包已就绪，点击“开始盲测对比”即可进入严格盲测。');
      }
    } catch (err) {
      state.packState = null;
      setNotice(`解析盲测包 manifest.json 失败：${err.message}`, true);
    }
  }

  async function loadPackFromUrl(manifestUrl, autoStart = false) {
    const resolvedUrl = new URL(manifestUrl, window.location.href).href;
    setNotice('正在拉取盲测包 manifest.json…');
    const res = await fetch(resolvedUrl);
    if (!res.ok) {
      throw new Error(`拉取 manifest 失败（HTTP ${res.status}）`);
    }
    const manifest = parseBlindPackManifest(await res.json());
    state.packState = { manifest, filesByName: null, baseUrl: resolvedUrl };
    applyPackWindowInputs(manifest);
    renderPublicPackInfo(manifest);
    if (autoStart) {
      await handleStartBlind();
    } else {
      setNotice('盲测包 manifest 已拉取，点击“开始盲测对比”即可进入严格盲测。');
    }
  }

  async function decodeBlindPackStreams(packState) {
    const { manifest, filesByName, baseUrl } = packState;
    const decodeEntry = async (entry, index) => {
      const anonLabel = entry.slot_id || `槽位 ${index + 1}`;
      let bytes;
      if (filesByName) {
        const file = filesByName.get(entry.file);
        if (!file) throw new Error(`盲测包缺少槽位文件 ${entry.file}`);
        bytes = new Uint8Array(await file.arrayBuffer());
      } else if (baseUrl) {
        const slotUrl = new URL(entry.file, baseUrl).href;
        const res = await fetch(slotUrl);
        if (!res.ok) throw new Error(`拉取 ${entry.file} 失败（HTTP ${res.status}）`);
        bytes = new Uint8Array(await res.arrayBuffer());
      } else {
        throw new Error('盲测包来源无效');
      }
      return decodeArchiveBytes(bytes, anonLabel, 'blind_pack', {
        pack_id: manifest.pack_id,
        slot_id: anonLabel,
        file: entry.file,
        reveal_label: entry.reveal_label,
        git_rev: entry.git_rev,
        policy_override: entry.policy_override,
        output_sha256: entry.output_sha256,
        rule: manifest.match?.rule,
      });
    };
    return Promise.all([decodeEntry(manifest.entries[0], 0), decodeEntry(manifest.entries[1], 1)]);
  }

  function renderTimelineMarkers() {
    const host = $('timeline-markers');
    if (!host) return;
    host.replaceChildren();
    if (!state.blindA || !state.blindB || state.maxLen <= 1) return;
    const markers = mergeTimelineMarkers(state.blindA, state.blindB, state.maxLen);
    if (!markers.length) return;
    const frag = document.createDocumentFragment();
    const span = Math.max(1, state.maxLen - 1);
    const stride = Math.max(1, Math.ceil(markers.length / 180));
    for (let i = 0; i < markers.length; i += stride) {
      const m = markers[i];
      const pct = (m.index / span) * 100;
      const dot = document.createElement('span');
      dot.className = `tl-mark ${m.kind === 'score' && m.pts >= 3 ? 'score-three' : m.kind}`;
      dot.style.left = `${pct.toFixed(2)}%`;
      frag.appendChild(dot);
    }
    host.appendChild(frag);
  }

  function setTacticalOverlays(enabled) {
    state.tacticalOverlays = Boolean(enabled);
    rendererA.setTacticalOverlays(state.tacticalOverlays);
    rendererB.setTacticalOverlays(state.tacticalOverlays);
    const btn = $('btn-tactical-overlays');
    if (btn) {
      btn.classList.toggle('active', state.tacticalOverlays);
      btn.setAttribute('aria-pressed', String(state.tacticalOverlays));
    }
    if (state.blindA && state.blindB) drawBoth(false);
  }

  function startBlindRound(stream1, stream2) {
    state.roundId += 1;
    const { blindA, blindB } = assignBlindSlots(stream1, stream2);
    state.blindA = blindA;
    state.blindB = blindB;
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
    rendererA.setTacticalOverlays(state.tacticalOverlays);
    rendererB.setTacticalOverlays(state.tacticalOverlays);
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
    renderTimelineMarkers();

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
    const scEl = $(`hud-${prefix}-sc`);
    const scValid = frame.shot_clock_ds < 0xfffe;
    scEl.textContent = scValid ? (frame.shot_clock_ds / 10).toFixed(1) : '—';
    scEl.classList.toggle('sc-crit', scValid && frame.shot_clock_ds <= 20);
    scEl.classList.toggle('sc-warn', scValid && frame.shot_clock_ds > 20 && frame.shot_clock_ds <= 50);
    $(`hud-${prefix}-phase`).textContent =
      frame.game_phase === 1 && frame.possession_side === 2 && frame.ball_state === 4
        ? '拨球争抢'
        : (PHASE_NAMES[frame.game_phase] ?? '—');
    $(`hud-${prefix}-tick`).textContent = `帧 ${frame.tick}`;
  }

  function renderOneCourt(stream, renderer, fx, playhead, lastDrawn, prefix) {
    const clamped = Math.max(0, Math.min(playhead, stream.frames.length - 1));
    const frame0 = stream.frames[Math.floor(clamped)];
    const preferredSide = frame0?.possession_side === 1 ? 1 : 0;
    const bySide = stream.sidecarsBySide;
    const side = bySide?.[preferredSide]?.size > 0
      ? preferredSide
      : (bySide?.[0]?.size > 0 ? 0 : (bySide?.[1]?.size > 0 ? 1 : null));
    const sidecarMap = side !== null ? bySide[side] : EMPTY_SIDECARS;
    const sample = sampleReplay(stream.frames, null, sidecarMap, clamped, side);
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

  function formatSourceDetail(stream) {
    const parts = [stream.label];
    if (stream.meta?.git_rev) parts.push(`git:${stream.meta.git_rev}`);
    if (stream.meta?.policy_override) parts.push(`policy:${stream.meta.policy_override}`);
    return parts.join(' · ');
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
    const checkInputs = Array.from(document.querySelectorAll('.bt-check-item'));
    const checklist = checkInputs.filter((el) => el.checked).map((el) => el.value);
    const behaviorObservations = {};
    for (const el of checkInputs) {
      const key = el.dataset.key || el.value;
      behaviorObservations[key] = Boolean(el.checked);
    }
    const notes = $('bt-notes').value.trim();

    state.lastExportPayload = buildVerdictPayload({
      roundId: state.roundId,
      tickWindow: state.tickWindow,
      choice,
      checklist,
      behaviorObservations,
      notes,
      blindA: state.blindA,
      blindB: state.blindB,
      pack: state.activePack,
    });

    const diagA = state.lastExportPayload.diagnostics.A;
    const diagB = state.lastExportPayload.diagnostics.B;
    const preferredSourceLabel = state.lastExportPayload.verdict.preferred_source_label;

    $('diag-col-a').textContent = `比赛 A：${state.blindA.label}`;
    $('diag-col-b').textContent = `比赛 B：${state.blindB.label}`;

    const summaryEl = $('bt-reveal-summary');
    summaryEl.replaceChildren();
    const lines = [
      `主观结论：${VERDICT_LABELS[choice]}${preferredSourceLabel ? ` → 对应真实版本：${preferredSourceLabel}` : ''}`,
      `比赛 A 真实来源：${formatSourceDetail(state.blindA)}`,
      `比赛 B 真实来源：${formatSourceDetail(state.blindB)}`,
    ];
    if (checklist.length) lines.push(`行为观察勾选：${checklist.join('、')}`);
    if (notes) lines.push(`观察备注：${notes}`);
    for (const text of lines) {
      const p = document.createElement('div');
      p.textContent = text;
      summaryEl.append(p);
    }

    const rows = [
      ['真实来源', formatSourceDetail(state.blindA), formatSourceDetail(state.blindB)],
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
        '失误 / 活球抢断',
        state.blindA.events.length ? `${diagA.turnovers} / ${diagA.live_steals}` : '—',
        state.blindB.events.length ? `${diagB.turnovers} / ${diagB.live_steals}` : '—',
      ],
      [
        '封盖 / 出界 / 犯规',
        state.blindA.events.length ? `${diagA.blocks} / ${diagA.oob_violations} / ${diagA.fouls}` : '—',
        state.blindB.events.length ? `${diagB.blocks} / ${diagB.oob_violations} / ${diagB.fouls}` : '—',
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
    for (const key of ['pack', 'local', 'server']) {
      const active = mode === key;
      $(`tab-mode-${key}`).classList.toggle('active', active);
      $(`tab-mode-${key}`).setAttribute('aria-selected', String(active));
      $(`bt-${key}-pane`).hidden = !active;
    }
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
      if (state.mode === 'pack') {
        if (!state.packState) {
          throw new Error('请先选择盲测包目录/文件，或拉取 manifest.json URL。');
        }
        [raw1, raw2] = await decodeBlindPackStreams(state.packState);
        state.activePack = state.packState.manifest;
      } else if (state.mode === 'local') {
        state.activePack = null;
        const f1 = state.localFiles[0];
        const f2 = state.localFiles[1];
        if (!f1 || !f2) {
          throw new Error('请先选择两份本地 .hframes.zst 或帧流文件。');
        }
        [raw1, raw2] = await Promise.all([decodeLocalArchiveFile(f1), decodeLocalArchiveFile(f2)]);
      } else {
        state.activePack = null;
        if (!state.serverAvailable) {
          throw new Error('服务器当前不可用，请切换到“盲测包”或“本地文件”模式。');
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
    $('tab-mode-pack').onclick = () => switchMode('pack');
    $('tab-mode-local').onclick = () => switchMode('local');
    $('tab-mode-server').onclick = () => switchMode('server');
    $('btn-refresh-sims').onclick = () => void connectServerAndLoadSims();

    $('pack-dir').onchange = (e) => void handlePackFileSelection(e.target.files);
    $('pack-files').onchange = (e) => void handlePackFileSelection(e.target.files);
    $('btn-load-pack-url').onclick = async () => {
      const url = $('pack-url').value.trim();
      if (!url) {
        setNotice('请输入 manifest.json 的 URL。', true);
        return;
      }
      try {
        await loadPackFromUrl(url, false);
      } catch (err) {
        setNotice(`拉取盲测包失败：${err.message}`, true);
      }
    };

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
    $('btn-tactical-overlays').onclick = () => setTacticalOverlays(!state.tacticalOverlays);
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

  const packParam = new URLSearchParams(window.location.search).get('pack');
  if (packParam) {
    switchMode('pack');
    $('pack-url').value = packParam;
    void loadPackFromUrl(packParam, true).catch((err) => {
      setNotice(`自动加载盲测包失败：${err.message}`, true);
    });
  }

  requestAnimationFrame(stepRaf);
}

if (typeof document !== 'undefined' && $('court-a')) {
  initBrowserApp();
}
