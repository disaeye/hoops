import { decodeHps1Header, decodeHps1PlusRawBundle, decodePublicFrameV1, decodeCoachCompositePacket, decodeSidecarBundle, DECISION_LABELS, COVERAGE_LABELS } from './codec.js';
import { CourtRenderer, PHASE_NAMES, formatDiagnoseStages } from './renderer.js?v=20261229i';
import {
  PlaybookBoardRenderer,
  SPACING_LABELS_ZH,
  BRANCH_LABELS_ZH,
  enumerateActionBranches,
  recommendSpacingForAction,
  describePrimitive,
  describeAdvanceCond,
} from './playbook-board.js?v=20261229i';
import { BLOCK_REASON_ZH, resolveLiveChainSnapshot, renderActionChainGraph } from './playbook-chain-graph.js';
import { Viewer3D } from './viewer3d.js';
import { sampleReplay } from './replay-state.js';
import { PlaybackEffects, passEventsByTick, scoreEventsByTick, timelineMarkersFromEvents, timelineMarkersFromPbp } from './playback-fx.js';
import { displayPlayerName } from './display-name.js';
import {
  ACTION_NAMES_ZH,
  DEFENSE_NAMES_ZH,
  TacticsConfigurator,
  syncSubstitutionControls,
} from './tactics-ui.js';
import {
  findPrevPossessionIndex,
  findNextPossessionIndex,
  bindWatchShortcuts,
  renderOnCourtHud,
} from './watch-controls.js';
import {
  HTTP_FRAME_BATCH_SIZE,
  HTTP_POLL_BASE_MS,
  classifyHttpFrameStatus,
  computeLayerCapabilities,
  findActivePbpIndex,
  nextHttpFrameRange,
} from './live-transport.js';

const RULE_NAMES_ZH = { nba: 'NBA · 48 分钟', fiba: 'FIBA · 40 分钟' };
const TEAM_NAMES_ZH = {
  boston_five_out: '波士顿五外', bay_motion_split: '湾区传切',
  mile_high_hub: '丹佛高位', twin_towers_grit: '铁血双塔',
};
const tacticsConfig = new TacticsConfigurator();
const MODE_NAMES_ZH = { live: '实时直播', batch_full_trace: '完整录像', batch_fast: '极速统计' };
const LIFECYCLE_ZH = { running: '进行中', finished: '已完成', aborted: '已中止' };
const LIVE_FRAME_LIMIT = 40000;
const ARCHIVE_WINDOW = 1800;
const ARCHIVE_PREFETCH_TICKS = 30;
const playbackEffects = new PlaybackEffects();
const $ = (id) => document.getElementById(id);
const canvas = $('court-canvas');
const canvas3d = $('court-canvas-3d');
const renderer = new CourtRenderer(canvas);
const playbookCanvas = $('playbook-canvas');
const playbookBoard = playbookCanvas ? new PlaybookBoardRenderer(playbookCanvas) : null;
let activeStageMode = 'match';
let pbSelectedStep = 'all';
let pbSelectedBranchIdx = 0;

let viewer3d = null;
let activeViewMode = 'tactical2d';

function setViewMode(mode) {
  if (mode === 'broadcast3d' || mode === '2k3d') {
    if (!viewer3d && canvas3d) {
      try {
        viewer3d = new Viewer3D(canvas3d);
      } catch (err) {
        console.warn('WebGL 3D viewer unavailable, falling back to 2D:', err);
        activeViewMode = 'tactical2d';
        return;
      }
    }
    if (viewer3d) {
      const activeRule = state.sim?.rule_id || $('cfg-rule')?.value || renderer.ruleId;
      if (activeRule) viewer3d.setRule(activeRule);
      activeViewMode = mode;
      viewer3d.setCameraMode(mode);
      canvas.classList.add('hidden');
      canvas3d.classList.remove('hidden');
      viewer3d.resize();
    }
  } else {
    activeViewMode = 'tactical2d';
    if (canvas3d) canvas3d.classList.add('hidden');
    canvas.classList.remove('hidden');
  }
  document.querySelectorAll('.view-chip').forEach((btn) => {
    const isAct = btn.dataset.viewMode === activeViewMode;
    btn.classList.toggle('active', isAct);
    btn.setAttribute('aria-pressed', isAct ? 'true' : 'false');
  });
  drawCurrent();
}
document.querySelectorAll('.view-chip').forEach((btn) => {
  btn.addEventListener('click', () => setViewMode(btn.dataset.viewMode));
});
const WS_RECOVERY_PROBE_MS = 15000;
const PBP_SCROLL_HOLD_MS = 4000;

const state = {
  auth: null, catalog: null, sim: null, ws: null, probeWs: null,
  transportMode: 'idle', ready: false, framesReady: false, sessionSynced: false,
  coachTelemetryAvailable: false, retry: 0, retryTimer: null,
  httpPollTimer: null, httpPollBackoffMs: HTTP_POLL_BASE_MS, wsProbeTimer: null,
  selection: null, selecting: false, launching: false, changingRole: false, submitting: false,
  refreshing: false, controllingPlayback: false, loadingArchive: false, archiveTask: null,
  archived: false, archiveEnd: 0, header: null, frames: [], previewFrame: null, debugFrames: null,
  liveFollow: true, paused: true, livePaused: false, freezeTick: null, playhead: 0,
  livePace: 1, replaySpeed: 1, bufferTargetTicks: 25, buffering: false,
  simSamples: [], simRateTps: null, simConnectedAtMs: 0, lastTelemetryMs: 0,
  lastDrawnIdx: -1, lastRafMs: 0,
  activeChallenge: null, clientReqSeq: 0, latestEvents: [], afterEventSeq: 0, pollTimer: null,
  chainEvents: [], lastChainRenderKey: '',
  pbpAsc: [], pbpNodes: [], pbpActiveIdx: -1, pbpUserScrolledUntilMs: 0, archiveEventsLoaded: false,
  archiveCache: null, archivePrefetch: null, atArchiveEnd: false, seekTimer: null, resumeAfterSeek: false,
  scoreEvents: new Map(),
  // Own-side coach sidecars by tick (live 0x03 composites and post-game SCD1 bundles).
  sidecarByTick: new Map(), coachPanelKey: null, narrative: [], narrativeFilter: 'all', bookmarks: [],
  models: [], decisions: [], decisionRoleFilter: 'all',
  playerDiag: { slot: null, info: null, timer: null, abort: null, lastTick: null },
};

function labelOf(dict, key) {
  return Object.hasOwn(dict, key) ? dict[key] : key;
}

function element(tag, children, className) {
  const el = document.createElement(tag);
  if (className) el.className = className;
  if (Array.isArray(children)) el.append(...children);
  else if (children !== undefined) el.textContent = children;
  return el;
}

function teamName(id, placeholder) {
  return id ? labelOf(TEAM_NAMES_ZH, id) : placeholder;
}

function setNotice(text, error = false) {
  const el = $('action-status');
  el.textContent = text;
  el.classList.toggle('error', error);
  el.hidden = !text;
}

function setConnStatus(text) {
  $('conn-status').textContent = text;
}

async function apiFetch(path, { body, method, signal, auth = state.auth } = {}) {
  const headers = new Headers();
  if (auth) headers.set('Authorization', `Bearer ${auth.token}`);
  if (body) headers.set('Content-Type', 'application/json');
  const res = await fetch(path, { headers, signal, method: method ?? (body ? 'POST' : 'GET'), body: body && JSON.stringify(body) });
  if (!res.ok) {
    const data = (res.headers.get('content-type') ?? '').includes('application/json') ? await res.json() : null;
    const error = new Error(data?.error?.message ?? data?.reason ?? `请求失败（HTTP ${res.status}）`);
    error.code = data?.error?.code;
    error.status = res.status;
    throw error;
  }
  return res;
}

async function apiJson(path, opts) {
  const response = await apiFetch(path, opts);
  return response.json();
}

function simPath(sim = state.sim) {
  return `/api/v1/simulations/${encodeURIComponent(sim.sim_id)}`;
}

async function acquireToken(role) {
  const data = await apiJson('/api/v1/auth/demo-token', { body: { role }, auth: null });
  return { role, sub: data.sub, token: data.token };
}

function populate(select, options, labels) {
  select.replaceChildren(...options.map(([id, name]) => new Option(labelOf(labels, id) === id ? name : labels[id], id)));
}

async function loadCatalog() {
  const cat = await apiJson('/api/v1/catalog');
  state.catalog = cat;
  populate($('cfg-rule'), cat.rules.map((rule) => [rule.rule_id, rule.name]), RULE_NAMES_ZH);
  const teams = cat.teams.map((team) => [team.team_id, team.team_id]);
  populate($('cfg-home'), teams, TEAM_NAMES_ZH);
  populate($('cfg-away'), teams, TEAM_NAMES_ZH);
  if (teams.length > 1) $('cfg-away').selectedIndex = 1;
  populate($('coach-play'), cat.actions.map((action) => [action.action_id, action.action_id]), ACTION_NAMES_ZH);
  populate($('coach-def'), cat.defenses.map((defense) => [defense.gameplan_id, defense.gameplan_id]), DEFENSE_NAMES_ZH);
  tacticsConfig.init(cat, $('cfg-home').value, $('cfg-away').value);
  initPlaybookBoard(cat);
  updateLaunchFields();
}

async function refreshHealth() {
  if (!$('diag-summary') && !$('diag-json')) return;
  const health = await apiJson('/api/v1/health');
  const mib = (bytes) => (bytes / 1048576).toFixed(1);
  const rows = [
    ['服务状态', health.ok ? '正常在线' : '异常'],
    ['监听地址', health.bind],
    ['直播场次', `${health.active_live_games} / ${health.max_live_games}`],
    ['直播连接数', `${health.active_ws_connections} / ${health.max_ws_connections}`],
    ['WAL 日志序号', health.wal_seq],
    ['实时内存池', `${mib(health.pools.live_used_bytes)} / ${mib(health.pools.live_cap_bytes)} MiB`],
  ];
  $('diag-summary').replaceChildren(...rows.map(([key, value]) => element('div', [element('span', key), element('b', value)], 'diag-kv')));
  $('diag-json').textContent = JSON.stringify(health, null, 2);
}

function updateLaunchFields() {
  const live = $('cfg-mode').value === 'live';
  $('cfg-max-ticks-field').hidden = live;
  $('cfg-max-ticks').disabled = live;
  for (const id of ['cfg-home', 'cfg-away']) {
    const other = $(id === 'cfg-home' ? 'cfg-away' : 'cfg-home').value;
    for (const option of $(id).options) option.disabled = option.value === other;
  }
  tacticsConfig.onTeamsChanged($('cfg-home').value, $('cfg-away').value);
  if (!state.sim && state.catalog) {
    renderer.setRule($('cfg-rule').value);
    if (viewer3d) viewer3d.setRule($('cfg-rule').value);
    $('court-title').textContent = `${renderer.court.name} 球场`;
    resetScore();
    drawAt(0);
  }
}

function formatClock(ds) {
  return `${String(Math.floor(ds / 600)).padStart(2, '0')}:${String(Math.floor(ds / 10) % 60).padStart(2, '0')}.${ds % 10}`;
}

function updateScorebug(frame) {
  $('sb-quarter').textContent = frame.quarter <= 4 ? `第 ${frame.quarter} 节` : `加时 ${frame.quarter - 4}`;
  $('sb-game-clock').textContent = formatClock(frame.game_clock_ds);
  const scEl = $('sb-shot-clock');
  const scValid = frame.shot_clock_ds < 0xfffe;
  scEl.textContent = scValid ? (frame.shot_clock_ds / 10).toFixed(1) : '—';
  scEl.classList.toggle('sc-crit', scValid && frame.shot_clock_ds <= 20);
  scEl.classList.toggle('sc-warn', scValid && frame.shot_clock_ds > 20 && frame.shot_clock_ds <= 50);
  $('sb-home-score').textContent = frame.score_home;
  $('sb-away-score').textContent = frame.score_away;
  $('sb-phase').textContent = frame.game_phase === 1 && frame.possession_side === 2 && frame.ball_state === 4
    ? '拨球争抢' : PHASE_NAMES[frame.game_phase];
  $('sb-tick').textContent = frame.tick ?? '—';
  $('sb-poss').textContent = ['球权：主队', '球权：客队', '球权：争球中'][frame.possession_side] ?? '球权：—';
  $('sb-poss-home')?.classList.toggle('active', frame.possession_side === 0);
  $('sb-poss-away')?.classList.toggle('active', frame.possession_side === 1);
}

let timelineMarkers = [];
let timelineMarkersKey = '';
let inspectorUserToggled = false;

function setInspectorCollapsed(collapsed) {
  document.body.classList.toggle('inspector-collapsed', collapsed);
  const btn = $('btn-inspector-toggle');
  if (btn) {
    btn.classList.toggle('active', !collapsed);
    btn.setAttribute('aria-pressed', String(!collapsed));
  }
  requestAnimationFrame(() => {
    state.lastDrawnIdx = -1;
    drawCurrent();
  });
}

function updateTimelineMarkersFromPbp(items) {
  const out = timelineMarkersFromPbp(items);
  if (out.length || !state.archived) {
    timelineMarkers = out;
    timelineMarkersKey = '';
    if (state.frames.length > 0) {
      const firstTick = state.frames[0].tick;
      const lastTick = state.archived ? state.archiveEnd : state.frames.at(-1).tick;
      renderTimelineMarkers(firstTick, lastTick);
    }
  }
}

function renderTimelineMarkers(firstTick, lastTick) {
  const host = $('timeline-markers');
  if (!host) return;
  const span = Math.max(1, lastTick - firstTick);
  const key = `${firstTick}:${lastTick}:${timelineMarkers.length}`;
  if (key === timelineMarkersKey) return;
  timelineMarkersKey = key;
  host.innerHTML = '';
  if (!timelineMarkers.length || lastTick <= firstTick) return;
  const frag = document.createDocumentFragment();
  const stride = Math.max(1, Math.ceil(timelineMarkers.length / 180));
  for (let i = 0; i < timelineMarkers.length; i += stride) {
    const m = timelineMarkers[i];
    if (m.tick < firstTick || m.tick > lastTick) continue;
    const pct = ((m.tick - firstTick) / span) * 100;
    const dot = document.createElement('span');
    dot.className = `tl-mark ${m.kind === 'score' && m.pts >= 3 ? 'score-three' : m.kind}`;
    dot.style.left = `${pct.toFixed(2)}%`;
    frag.appendChild(dot);
  }
  host.appendChild(frag);
}

function syncSpeedPills() {
  const cur = String(state.replaySpeed);
  for (const btn of document.querySelectorAll('.speed-chip')) {
    const active = btn.dataset.speed === cur;
    btn.classList.toggle('active', active);
    btn.setAttribute('aria-pressed', String(active));
    btn.disabled = $('replay-speed').disabled;
  }
}

function resetScore() {
  const sim = state.sim;
  const rule = state.catalog?.rules.find((item) => item.rule_id === $('cfg-rule').value);
  $('sb-home-name').textContent = teamName(sim?.home_team_id, '主队');
  $('sb-away-name').textContent = teamName(sim?.away_team_id, '客队');
  updateScorebug(sim ?? { quarter: 1, game_clock_ds: (rule?.quarter_sec ?? 720) * 10, score_home: 0, score_away: 0, shot_clock_ds: 0xffff, game_phase: 0 });
  const slider = $('tick-slider');
  slider.min = slider.max = slider.value = '0';
  slider.style.setProperty('--played-pct', '0%');
  slider.style.setProperty('--buffered-pct', '0%');
  $('slider-label').textContent = '暂无帧';
  timelineMarkers = [];
  timelineMarkersKey = '';
  if ($('timeline-markers')) $('timeline-markers').innerHTML = '';
}

function liveRunning() {
  return state.sim?.kind === 'live' && state.sim.lifecycle === 'running' && !state.archived;
}

function isParticipant() {
  const auth = state.auth;
  if (!state.sim || !auth || auth.role === 'spectator') return false;
  const participant = state.sim[`${auth.role}_participant_id`];
  return participant === '*' || participant === auth.sub;
}

function canControlLive() {
  return isParticipant() && state.sim.owner_user_id === state.auth.sub;
}

function bufferedAheadTicks() {
  if (!state.frames.length) return 0;
  return Math.max(0, (state.frames.length - 1) - state.playhead);
}

function updateEngineBar(live, busy, frozen) {
  if (!$('sim-state-pill')) return;
  const pill = $('sim-state-pill');
  const frontier = $('sim-frontier');
  const rateEl = $('sim-rate');
  const simBtn = $('btn-sim-pause');
  const badge = $('buffer-badge');
  const sim = state.sim;
  const latestTick = state.archived
    ? state.archiveEnd
    : (state.frames.length ? state.frames.at(-1).tick : (sim?.last_tick ?? 0));
  frontier.textContent = sim ? `已推演 ${latestTick} 帧` : '已推演 0 帧';

  const now = performance.now();
  const streaming = live && state.ready && !frozen;
  const expectedTps = state.replaySpeed * 10;
  const slowEngine = streaming
    && state.simConnectedAtMs > 0
    && (now - state.simConnectedAtMs) >= 1200
    && state.simRateTps !== null
    && state.simRateTps < expectedTps * 0.85;

  let pillText = '等待中';
  let pillCls = 'idle';
  if (!sim) {
    pillText = '等待中';
    pillCls = 'idle';
  } else if (sim.lifecycle === 'aborted') {
    pillText = '已中止';
    pillCls = 'aborted';
  } else if (sim.lifecycle === 'finished') {
    pillText = '已完赛';
    pillCls = 'finished';
  } else if (live) {
    if (!state.ready) {
      pillText = '同步中';
      pillCls = 'idle';
    } else if (frozen) {
      pillText = '已暂停';
      pillCls = 'paused';
    } else if (slowEngine) {
      pillText = '慢速推演中';
      pillCls = 'slow';
    } else {
      pillText = '推演中';
      pillCls = 'running';
    }
  }
  pill.textContent = pillText;
  pill.className = `engine-pill ${pillCls}`;

  if (streaming && state.simRateTps !== null) {
    rateEl.textContent = `${state.simRateTps.toFixed(1)} 帧/秒`;
  } else if (live && frozen) {
    rateEl.textContent = '0.0 帧/秒';
  } else {
    rateEl.textContent = '— 帧/秒';
  }

  const canPauseSim = live && state.ready && canControlLive();
  simBtn.disabled = busy || state.controllingPlayback || !canPauseSim;
  simBtn.textContent = frozen ? '继续模拟' : '暂停模拟';
  simBtn.title = canPauseSim ? '暂停或继续后端引擎模拟（不影响本地画面回看）' : '仅主/客队对局发起者可在直播时控制模拟引擎';

  const avail = bufferedAheadTicks();
  if (!sim || !state.frames.length) {
    badge.textContent = '缓冲 0.0s';
    badge.className = 'buffer-badge';
  } else if (state.archived) {
    badge.textContent = '录像回放';
    badge.className = 'buffer-badge';
  } else if (live && state.buffering && !frozen) {
    const target = Math.max(1, state.bufferTargetTicks);
    badge.textContent = `缓冲中 ${Math.min(target, Math.floor(avail))}/${target} 帧`;
    badge.className = 'buffer-badge buffering';
  } else if (live && frozen) {
    badge.textContent = `引擎已暂停 · 余 ${Math.floor(avail)} 帧`;
    badge.className = 'buffer-badge';
  } else if (live) {
    const sec = (avail / Math.max(1, expectedTps)).toFixed(1);
    badge.textContent = `缓冲 +${sec}s`;
    badge.className = avail >= state.bufferTargetTicks ? 'buffer-badge healthy' : 'buffer-badge';
  } else {
    badge.textContent = '等待录像';
    badge.className = 'buffer-badge';
  }
}

function updatePlaybackControls(live, busy, reviewing, frozen) {
  const anyFrames = state.frames.length > 0;
  const scrubberBar = $('match-scrubber-bar');
  if (scrubberBar) scrubberBar.hidden = !anyFrames;
  const viewPills = $('view-mode-pills');
  if (viewPills) viewPills.hidden = !anyFrames;
  const quickBtn = $('btn-quick-launch');
  if (quickBtn) {
    quickBtn.disabled = busy || !state.catalog || !state.auth;
    quickBtn.textContent = state.sim ? '重新开赛' : '快速开赛';
  }
  const play = $('btn-play-pause');
  if (play) {
    play.disabled = busy || !anyFrames;
    play.textContent = state.paused ? '播放' : '暂停';
  }
  for (const id of ['btn-poss-prev', 'btn-step-prev', 'btn-step-next', 'btn-poss-next', 'btn-tactical-overlays']) {
    const el = $(id);
    if (el) el.disabled = busy || !anyFrames;
  }
  const slider = $('tick-slider');
  if (slider) slider.disabled = state.selecting || state.changingRole || !anyFrames || slider.max === slider.min;
  if ($('replay-speed')) $('replay-speed').disabled = busy || !anyFrames;
  syncSpeedPills();
  if ($('buffer-mode')) $('buffer-mode').disabled = busy || state.archived;
  const liveTail = $('btn-live-tail');
  if (liveTail) {
    const behindLive = live && state.ready && state.liveFollow && bufferedAheadTicks() > Math.max(85, state.bufferTargetTicks + 55);
    liveTail.classList.toggle('hidden', !live || (state.ready && state.liveFollow && !behindLive));
    liveTail.textContent = state.ready ? '回到实时' : '重新连接';
    liveTail.disabled = busy || (!state.ready && (Boolean(state.ws) || state.transportMode === 'http'));
  }
  if ($('chk-debug')) $('chk-debug').disabled = busy || !state.archived || !state.sim?.published_debug_uri || state.auth?.role === 'spectator';
  updateLayerControls(anyFrames);
  updateEngineBar(live, busy, frozen);
}

const TACTICAL_LAYER_IDS = ['lyr-cone', 'lyr-screen', 'lyr-matchup', 'lyr-trail', 'lyr-gravity', 'lyr-pass'];

function syncTacticalOverlaysState() {
  const anyOn = TACTICAL_LAYER_IDS.some((id) => {
    const el = $(id);
    return Boolean(el && !el.disabled && el.checked);
  });
  if (renderer.tacticalOverlays !== anyOn) {
    renderer.tacticalOverlays = anyOn;
    renderer.resetLabelLayout();
  }
  const btn = $('btn-tactical-overlays');
  if (btn) {
    btn.classList.toggle('active', anyOn);
    btn.setAttribute('aria-pressed', String(anyOn));
  }
}

function updateLayerControls(anyFrames = state.frames.length > 0) {
  const caps = computeLayerCapabilities({
    anyFrames,
    hasSidecars: state.sidecarByTick.size > 0,
    coachTelemetryAvailable: state.coachTelemetryAvailable,
    archivedDebug: state.archived && renderer.showDebug,
    isSpectator: state.auth?.role === 'spectator',
  });
  for (const [id, cap] of Object.entries(caps)) {
    const el = $(id);
    if (!el) continue;
    el.disabled = !cap.enabled;
    if (!cap.enabled) {
      el.checked = false;
      renderer.layers[id.slice(4)] = false;
    }
    const label = el.closest('label');
    if (label) {
      label.title = cap.reason;
      label.classList.toggle('disabled', !cap.enabled);
    }
  }
  syncTacticalOverlaysState();
}

function updateCoachControls(live, busy, reviewing, frozen) {
  const participant = isParticipant();
  const allowCoach = live && state.ready && !reviewing && !busy && participant && !state.submitting && !state.controllingPlayback;
  $('coach-fields').disabled = !allowCoach;
  const challenge = state.activeChallenge;
  const waitingForRuling = challenge !== null;
  for (const id of ['btn-timeout', 'btn-set-play', 'btn-set-def', 'btn-set-pace']) {
    $(id).disabled = frozen || waitingForRuling;
  }
  const side = state.auth?.role === 'home' ? 0 : 1;
  if ($('btn-challenge')) $('btn-challenge').disabled = frozen || challenge?.window_state !== 0 || !(challenge.eligible_sides_mask & (1 << side));
  if ($('btn-withdraw')) $('btn-withdraw').disabled = frozen || challenge?.window_state !== 1 || challenge.grant_requester_side !== side;
  const banner = $('challenge-banner');
  if (banner) {
    banner.classList.toggle('hidden', !live || !challenge || reviewing);
    if (challenge) {
      const action = challenge.window_state === 1 ? '等待裁判确认挑战' : '挑战窗口已开启';
      banner.textContent = `${action} · 裁决 #${challenge.ruling_id}${frozen ? ' · 模拟已暂停' : ''}`;
    }
  }
  const status = $('coach-status');
  if (!live) status.textContent = '选择进行中的直播后可执教。';
  else if (!participant) status.textContent = '当前身份仅可观战。';
  else if (reviewing) status.textContent = '回到实时画面后可执教。';
  else if (!state.ready) status.textContent = '等待直播连接。';
  else if (frozen) status.textContent = '继续模拟后可提交战术和球队暂停指令。';
  else if (waitingForRuling) status.textContent = '等待裁决结束后可提交战术和球队暂停指令。';
  else if (state.transportMode === 'http' || state.transportMode === 'recovering') {
    status.textContent = 'HTTP 降级直播中：可通过 REST 提交战术/暂停指令（无实时 Sidecar 与挑战推送）。';
  } else status.textContent = '指令由服务器按比赛规则处理。';
}

function courtStatus(live, reviewing, frozen) {
  if (state.selecting) return '正在载入对局';
  const sim = state.sim;
  if (!sim) return '等待开始模拟';
  if (sim.lifecycle === 'aborted') return '对局已中止';
  if (sim.kind === 'batch_fast') return '仅提供技术统计';
  if (state.archived) return state.paused ? '录像已暂停' : '正在播放录像';
  if (!live) return sim.archive_status.status === 'archive_failed' ? '录像无法载入' : '正在准备录像';
  if (!state.ready) return '正在等待直播帧';
  if (reviewing) return '直播回看';
  if (state.buffering && !frozen) return '画面缓冲中（引擎推演中）';
  if (frozen) return '模拟已暂停';
  return (state.transportMode === 'http' || state.transportMode === 'recovering')
    ? '直播进行中（HTTP 降级）'
    : '直播进行中';
}

function updateDownloadLinks(busy) {
  for (const [id, uri, endpoint] of [
    ['dl-replay', state.sim?.published_replay_uri, 'replay'],
    ['dl-frames', state.sim?.published_artifact_uri, 'frames'],
  ]) {
    const link = $(id);
    if (!link) continue;
    const available = !busy && uri && state.sim.lifecycle === 'finished';
    link.classList.toggle('hidden', !available);
    if (available) link.href = `${simPath()}/${endpoint}?token=${encodeURIComponent(state.auth.token)}`;
    else link.removeAttribute('href');
  }
}

function updateControls() {
  const live = liveRunning();
  const busy = state.changingRole || state.selecting || state.loadingArchive || state.launching;
  const reviewing = live && !state.liveFollow;
  const frozen = live && state.livePaused;
  $('launch-fields').disabled = !state.catalog || !state.auth || state.auth.role === 'spectator' || busy || state.launching || state.controllingPlayback || state.submitting;
  if ($('role-select')) $('role-select').disabled = !state.auth || busy || state.launching || state.controllingPlayback || state.submitting;
  $('btn-refresh-sims').disabled = !state.auth || state.refreshing || state.changingRole;
  updatePlaybackControls(live, busy, reviewing, frozen);
  updateCoachControls(live, busy, reviewing, frozen);
  $('court-status').textContent = courtStatus(live, reviewing, frozen);
  updateDownloadLinks(busy);
}

function updateSliderUi(idx) {
  const frame = state.frames[idx];
  if (!frame) return;
  const slider = $('tick-slider');
  const firstTick = state.archived ? 0 : state.frames[0].tick;
  const lastTick = state.archived ? state.archiveEnd : state.frames.at(-1).tick;
  const bufferedEndTick = state.frames.at(-1).tick;
  slider.min = String(firstTick);
  slider.max = String(lastTick);
  const span = Math.max(1, lastTick - firstTick);
  const playedPct = Math.max(0, Math.min(100, ((frame.tick - firstTick) / span) * 100));
  const bufferedPct = Math.max(playedPct, Math.min(100, ((bufferedEndTick - firstTick) / span) * 100));
  slider.style.setProperty('--played-pct', `${playedPct.toFixed(2)}%`);
  slider.style.setProperty('--buffered-pct', `${bufferedPct.toFixed(2)}%`);
  if (state.seekTimer === null && !state.loadingArchive) {
    slider.value = String(frame.tick);
    $('slider-label').textContent = liveRunning()
      ? `展示 ${frame.tick} / 已推演 ${lastTick} 帧`
      : `${frame.tick} / ${lastTick} 帧`;
  }
  renderTimelineMarkers(firstTick, lastTick);
  updateScorebug(frame);
}

function frameIndex(tick) {
  let lo = 0;
  let hi = state.frames.length;
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    if (state.frames[mid].tick <= tick) lo = mid + 1;
    else hi = mid;
  }
  return Math.max(0, lo - 1);
}

function coachSide() {
  return state.auth?.role === 'home' ? 0 : (state.auth?.role === 'away' ? 1 : null);
}

function clearCoachFrames() {
  state.sidecarByTick.clear();
  state.coachPanelKey = null;
}

function drawAt(idx) {
  state.playhead = Math.max(0, Math.min(idx, state.frames.length - 1));
  state.lastDrawnIdx = -1;
  playbackEffects.reset(state.frames[Math.floor(state.playhead)]);
  renderer.resetLabelLayout();
  drawCurrent();
}

function drawCurrent() {
  if (!state.frames.length || (state.previewFrame && !state.ready && state.liveFollow)) {
    if (activeViewMode !== 'tactical2d' && viewer3d) {
      viewer3d.render(state.previewFrame, state.header);
    } else {
      renderer.render(state.previewFrame, state.header);
    }
    updateCoachSidecar(null);
    renderLiveChainPanel(null, null);
    return;
  }
  const sample = sampleReplay(state.frames, state.debugFrames, state.sidecarByTick, state.playhead, coachSide());
  if (!sample) return;
  const { index: idx, frame: first, next: second, alpha, debug } = sample;
  const start = Math.max(0, state.lastDrawnIdx);
  playbackEffects.consume(state.frames, start, idx, state.scoreEvents);
  const effects = playbackEffects.at(first.tick + alpha);
  if (activeViewMode !== 'tactical2d' && viewer3d) {
    viewer3d.renderInterpolated(first, second, alpha, state.header, debug, sample, state.frames.slice(Math.max(0, idx - 15), idx + 1), effects);
  } else {
    renderer.renderInterpolated(first, second, alpha, state.header, debug, sample, state.frames.slice(Math.max(0, idx - 15), idx + 1), effects, state.frames[idx + 2] ?? null);
  }
  updateCoachSidecar(sample);
  if ($('on-court-hud')) renderOnCourtHud($('on-court-hud'), first, state.header, state.playerDiag.slot, (slot) => {
    void fetchPlayerDiagnosis(slot);
  });
  if (state.lastDrawnIdx !== idx) {
    state.lastDrawnIdx = idx;
    updateSliderUi(idx);
    syncPbpHighlight(first.tick);
    syncSubstitutionControls(first, state.header, state.catalog, coachSide(), state.sim);
    renderLiveChainPanel(first, debug);
  }
}

function stepRaf(now) {
  // Bound a single advance so even live at 5× cannot consume and expire a score
  // cue before the first draw following a delayed compositor frame.
  const elapsed = state.lastRafMs ? Math.min(0.10, (now - state.lastRafMs) / 1000) : 0;
  state.lastRafMs = now;
  const live = liveRunning();
  const catchingUp = live && !state.ready && state.liveFollow;
  if (state.frames.length && !catchingUp && !state.paused && !state.loadingArchive) {
    const last = state.frames.length - 1;
    const prev = Math.floor(state.playhead);
    let nextWindowTick = null;
    if (live) {
      const avail = last - state.playhead;
      const targetBuf = state.livePaused ? 0 : state.bufferTargetTicks;
      if (state.buffering) {
        if (state.livePaused || targetBuf === 0 || avail >= targetBuf) {
          state.buffering = false;
          updateControls();
        }
      } else if (!state.livePaused && targetBuf > 0 && avail <= 0.05) {
        state.buffering = true;
        updateControls();
      }
      if (!state.buffering) {
        let rate = state.replaySpeed * 10;
        if (state.liveFollow && !state.livePaused && targetBuf === 0) {
          const lead = Math.max(1, state.livePace * 0.45);
          if (avail > 28) drawAt(Math.max(0, last - Math.ceil(lead)));
          else rate = state.livePace * 10 * Math.max(0.65, Math.min(1.45, 1 + (avail - lead) * 0.12));
        } else if (state.liveFollow && !state.livePaused && targetBuf > 0) {
          // Elastic low-watermark time-scale: smoothly ease speed instead of hard freezing
          // when slow decision-model ticks briefly narrow the buffer.
          const lowMark = Math.max(4, targetBuf * 0.45);
          if (avail < lowMark) {
            const ratio = Math.max(0, avail / lowMark);
            rate *= 0.78 + 0.22 * ratio;
          }
        }
        state.playhead = Math.min(last, state.playhead + elapsed * rate);
        if (state.livePaused && state.playhead >= last) {
          state.paused = true;
          updateControls();
        }
      }
    } else {
      state.playhead = Math.min(last, state.playhead + elapsed * state.replaySpeed * 10);
      if (state.archived && state.playhead >= last - ARCHIVE_PREFETCH_TICKS && state.frames[last].tick < state.archiveEnd) {
        prepareArchiveWindow(state.frames[last].tick + 1, Boolean($('chk-debug')?.checked));
      }
      if (state.playhead >= last) {
        const tick = state.frames.at(-1).tick;
        if (state.archived && tick < state.archiveEnd) {
          nextWindowTick = tick + 1;
        } else {
          state.paused = true;
          state.atArchiveEnd = state.archived;
          updateControls();
        }
      }
    }
    if (!state.buffering && (prev !== Math.floor(state.playhead) || state.playhead < last || nextWindowTick !== null)) {
      drawCurrent();
    }
    if (nextWindowTick !== null) void seekArchive(nextWindowTick, false, Boolean($('chk-debug')?.checked), true);
  }
  if (live && state.ready && now - state.lastTelemetryMs >= 250) {
    state.lastTelemetryMs = now;
    if (!state.livePaused && state.simSamples.length) {
      const lastSample = state.simSamples.at(-1);
      if (now - lastSample.t > 2500) state.simRateTps = 0;
    }
    const busy = state.changingRole || state.selecting || state.loadingArchive || state.launching;
    updateEngineBar(live, busy, state.livePaused);
  }
  requestAnimationFrame(stepRaf);
}

function emptyHint(id, text) {
  const el = document.createElement('div');
  el.className = 'empty-hint';
  el.textContent = text;
  $(id)?.replaceChildren(el);
}

function renderPbpList(items) {
  state.pbpActiveIdx = -1;
  if (!items.length) {
    state.pbpAsc = [];
    state.pbpNodes = [];
    emptyHint('pbp-list', '等待比赛事件。');
    return;
  }
  const sorted = items.slice().sort((a, b) => (a.tick - b.tick) || (a.event_seq - b.event_seq));
  state.pbpAsc = sorted;
  const nodesByAsc = new Array(sorted.length);
  const domOrder = [];
  for (let i = sorted.length - 1; i >= 0; i -= 1) {
    const item = sorted[i];
    const row = element('div', [
      element('span', `#${item.event_seq} · 帧 ${item.tick}`, 'pbp-meta'),
      item.pbp_zh,
    ], 'pbp-item');
    row.title = `点击跳转到第 ${item.tick} 帧`;
    row.onclick = () => jumpToDecisionTick(item.tick);
    nodesByAsc[i] = row;
    domOrder.push(row);
  }
  state.pbpNodes = nodesByAsc;
  $('pbp-list').replaceChildren(...domOrder);
  const curTick = state.frames[Math.floor(state.playhead)]?.tick;
  if (Number.isFinite(curTick)) syncPbpHighlight(curTick, false);
}

function syncPbpHighlight(currentTick, allowScroll = true) {
  if (!state.pbpAsc.length || !state.pbpNodes.length) return;
  const idx = findActivePbpIndex(state.pbpAsc, currentTick);
  if (idx === state.pbpActiveIdx) return;
  if (state.pbpActiveIdx >= 0 && state.pbpNodes[state.pbpActiveIdx]) {
    state.pbpNodes[state.pbpActiveIdx].classList.remove('active');
  }
  state.pbpActiveIdx = idx;
  if (idx < 0 || !state.pbpNodes[idx]) return;
  const activeNode = state.pbpNodes[idx];
  activeNode.classList.add('active');
  if (!allowScroll || performance.now() < state.pbpUserScrolledUntilMs) return;
  const list = $('pbp-list');
  if (!list || list.clientHeight <= 0) return;
  const top = activeNode.offsetTop;
  const bottom = top + activeNode.offsetHeight;
  if (top < list.scrollTop || bottom > list.scrollTop + list.clientHeight) {
    list.scrollTop = Math.max(0, top - Math.floor((list.clientHeight - activeNode.offsetHeight) / 3));
  }
}

function renderBoxScore(box) {
  const rows = box.players.filter((p) => p.player_id && (p.court_time_ds > 0 || p.fga > 0 || p.fta > 0 || p.pf > 0)).map((p) => {
    const side = p.roster_idx < 15 ? '主' : '客';
    const jersey = p.jersey_number_code === 100 ? '00' : p.jersey_number_code;
    const columns = [`${side} #${jersey} ${displayPlayerName(p)}`, (p.court_time_ds / 600).toFixed(1), p.pts,
      `${p.fgm}/${p.fga}`, `${p.tpm}/${p.tpa}`, `${p.ftm}/${p.fta}`, p.oreb + p.dreb, p.ast, p.stl, p.blk, p.tov, p.pf];
    return element('tr', columns.map((value) => element('td', value)));
  });
  const summary = [box.home, box.away].map((team) => element('span', [element('b', teamName(team.team_id)),
    `：${team.score_official} 分 · 投篮 ${team.fgm}/${team.fga} · 三分 ${team.tpm}/${team.tpa} · 篮板 ${team.oreb + team.dreb} · 助攻 ${team.ast} · 失误 ${team.tov}`,
  ]));
  const wrapper = element('div', summary, 'box-summary');
  const boxContainer = $('box-container');
  let scroll = boxContainer.querySelector('.box-table-scroll');
  if (!scroll) {
    const columns = ['球员', '分钟', '得分', '投篮', '三分', '罚球', '篮板', '助攻', '抢断', '盖帽', '失误', '犯规'];
    const heading = element('thead', [element('tr', columns.map((name) => element('th', name)))]);
    scroll = element('div', [element('table', [heading, element('tbody')], 'box-table')], 'box-table-scroll');
    scroll.tabIndex = 0;
    scroll.setAttribute('aria-label', '球员技术统计，可横向滚动');
    boxContainer.replaceChildren(wrapper, scroll);
  } else boxContainer.firstElementChild.replaceWith(wrapper);
  if (!rows.length) {
    const cell = element('td', '等待球员统计。');
    cell.colSpan = 12;
    rows.push(element('tr', [cell]));
  }
  scroll.querySelector('tbody').replaceChildren(...rows);
}

async function refreshSimList() {
  if (state.refreshing) return;
  state.refreshing = true;
  updateControls();
  try {
    const list = await apiJson('/api/v1/simulations');
    if (!list.length) return emptyHint('sims-container', '暂无对局记录。');
    const items = list.sort((a, b) => b.created_wall_ms - a.created_wall_ms).map((sim) => {
      const button = document.createElement('button');
      button.className = 'sim-item';
      button.classList.toggle('active', sim.sim_id === state.sim?.sim_id);
      button.setAttribute('aria-pressed', String(sim.sim_id === state.sim?.sim_id));
      const phase = sim.playback_paused ? '已暂停' : labelOf(LIFECYCLE_ZH, sim.lifecycle);
      button.append(element('span', [
        element('b', `${teamName(sim.home_team_id)} 对阵 ${teamName(sim.away_team_id)}`), element('br'),
        `${labelOf(MODE_NAMES_ZH, sim.kind)} · ${sim.rule_id.split('_')[0].toUpperCase()} · ${phase}`,
      ]), element('strong', `${sim.score_home} – ${sim.score_away}`));
      button.onclick = () => void selectSimulation(sim);
      return button;
    });
    $('sims-container').replaceChildren(...items);
  } catch (error) {
    setNotice(`读取对局列表失败：${error.message}`, true);
  } finally {
    state.refreshing = false;
    updateControls();
  }
}

function openMobilePanel(panelKey) {
  let activeNavBtn = null;
  for (const button of document.querySelectorAll('.mnav-btn')) {
    const active = button.dataset.panel === panelKey;
    button.classList.toggle('active', active);
    button.setAttribute('aria-pressed', String(active));
    if (active) activeNavBtn = button;
  }
  if (activeNavBtn && window.matchMedia('(max-width: 1024px)').matches) {
    activeNavBtn.scrollIntoView({ behavior: 'smooth', inline: 'nearest', block: 'nearest' });
  }
  for (const card of document.querySelectorAll('[data-mobile-card]')) card.classList.toggle('mobile-active', card.dataset.mobileCard === panelKey);
  const dataTab = ['pbp', 'box', 'decisions', 'diag'].includes(panelKey);
  document.querySelector('.data-tabs').classList.toggle('mobile-active', dataTab);
  if (!dataTab) return;
  const id = `tab-${panelKey}`;
  for (const button of document.querySelectorAll('.tab')) {
    const active = button.dataset.tab === id;
    button.classList.toggle('active', active);
    button.setAttribute('aria-pressed', String(active));
  }
  for (const pane of document.querySelectorAll('.tab-pane')) pane.classList.toggle('active', pane.id === id);
}

function stopHttpPolling() {
  clearTimeout(state.httpPollTimer);
  state.httpPollTimer = null;
  state.httpPollBackoffMs = HTTP_POLL_BASE_MS;
}

function stopWsProbe() {
  clearTimeout(state.wsProbeTimer);
  state.wsProbeTimer = null;
  const probe = state.probeWs;
  state.probeWs = null;
  probe?.close();
}

function closeWs() {
  const ws = state.ws;
  state.ws = null;
  state.ready = false;
  state.framesReady = false;
  state.sessionSynced = false;
  state.coachTelemetryAvailable = false;
  state.transportMode = 'idle';
  ws?.close();
  clearTimeout(state.retryTimer);
  state.retryTimer = null;
  stopHttpPolling();
  stopWsProbe();
}

function stopSelection() {
  closeWs();
  state.selection?.abort();
  state.archiveTask?.abort();
  state.archiveTask = null;
  cancelArchivePrefetch();
  clearTimeout(state.pollTimer);
  clearTimeout(state.seekTimer);
  state.seekTimer = null;
  state.resumeAfterSeek = false;
}

function showLivePauseFrame(tick) {
  const idx = tick === null ? state.frames.length - 1 : frameIndex(tick);
  if (!state.frames[idx] || idx === state.playhead) return;
  if (idx < state.playhead) {
    drawAt(idx);
  } else {
    // The server stopped ahead of the buffered playhead. Consume those frames
    // once, then hold the exact acknowledged tick and its active effects.
    state.playhead = idx;
    drawCurrent();
  }
}

function applyLivePlayback(paused, tick = null) {
  state.livePaused = paused;
  state.freezeTick = paused ? tick : null;
  if (paused) {
    state.buffering = false;
    state.simSamples = [];
    if (state.liveFollow && state.ready && state.frames.length) {
      showLivePauseFrame(tick);
      state.paused = true;
    }
  } else {
    state.simSamples = [];
    state.simRateTps = null;
    state.simConnectedAtMs = performance.now();
    if (state.liveFollow) state.paused = false;
  }
  updateControls();
}

async function selectSimulation(sim, launched = false) {
  if (!state.auth || state.changingRole || state.controllingPlayback || state.submitting || (state.launching && !launched)) return;
  stopSelection();
  clearCoachFrames();
  const selection = new AbortController();
  state.selection = selection;
  Object.assign(state, {
    sim, selecting: true, archived: false, archiveEnd: 0, loadingArchive: false,
    header: null, frames: [], previewFrame: null, debugFrames: null, liveFollow: true, paused: true,
    livePaused: Boolean(sim.playback_paused), freezeTick: null, playhead: 0, retry: 0,
    buffering: false, simSamples: [], simRateTps: null, simConnectedAtMs: 0, lastTelemetryMs: 0,
    bufferTargetTicks: Number($('buffer-mode')?.value ?? 25),
    livePace: sim.pace_multiplier, latestEvents: [], afterEventSeq: 0, activeChallenge: null,
    chainEvents: [], lastChainRenderKey: '',
    pbpAsc: [], pbpNodes: [], pbpActiveIdx: -1, pbpUserScrolledUntilMs: 0, archiveEventsLoaded: false,
    transportMode: 'idle', ready: false, framesReady: false, sessionSynced: false, coachTelemetryAvailable: false,
    atArchiveEnd: false, archiveCache: null, resumeAfterSeek: false, scoreEvents: new Map(),
  });
  if ($('chk-debug')) $('chk-debug').checked = false;
  renderer.showDebug = false;
  renderer.setRule(sim.rule_id);
  if (viewer3d) viewer3d.setRule(sim.rule_id);
  $('court-title').textContent = `${renderer.court.name} 球场`;
  resetScore();
  drawAt(0);
  emptyHint('pbp-list', '正在载入文字战报。');
  emptyHint('box-container', '正在载入技术统计。');
  openMobilePanel(sim.kind === 'batch_fast' ? 'box' : 'pbp');
  updateControls();
  setNotice('');
  if (window.innerWidth > 1024 && !inspectorUserToggled) {
    if (sim.kind === 'batch_fast') {
      setInspectorCollapsed(false);
    } else {
      setInspectorCollapsed(true);
    }
  }
  if (matchMedia('(max-width: 1024px)').matches && sim.kind !== 'batch_fast') {
    $('court-panel').scrollIntoView({ block: 'nearest' });
  }

  try {
    if (sim.kind === 'batch_fast') emptyHint('pbp-list', '极速统计模式仅提供技术统计。');
    if (sim.lifecycle === 'aborted') {
      setConnStatus('对局已中止');
      setNotice(sim.abort_reason ?? '服务器已中止该对局。', true);
      return;
    }
    if (liveRunning()) {
      const tick = sim.last_tick ?? 0;
      connectLiveWs(selection, Math.max(0, tick - LIVE_FRAME_LIMIT));
      void loadLivePreview(tick, selection);
    }
    await refreshSimDetails(selection, true);
  } catch (error) {
    if (!selection.signal.aborted) setNotice(`载入对局失败：${error.message}`, true);
  } finally {
    if (state.selection === selection) {
      state.selecting = false;
      updateControls();
      void refreshSimList();
    }
  }
}

async function loadLivePreview(tick, selection) {
  const { signal } = selection;
  try {
    const response = await apiFetch(`${simPath()}/frames?format=raw&from_tick=${tick}&to_tick=${tick}`, { signal });
    const bytes = await response.arrayBuffer();
    if (signal.aborted || state.ready || !liveRunning()) return;
    const snapshot = decodeHps1PlusRawBundle(new Uint8Array(bytes));
    state.header ??= snapshot.header;
    state.previewFrame = snapshot.frames[0];
    drawCurrent();
    updateScorebug(state.previewFrame);
  } catch (error) {
    if (!signal.aborted && !state.ready) setNotice(`读取直播画面失败：${error.message}`, true);
  }
}

function buildLiveWsUrl(fromTick = null) {
  const url = new URL(`/api/v1/ws/simulations/${encodeURIComponent(state.sim.sim_id)}`, window.location.href);
  url.protocol = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
  const last = state.frames.at(-1);
  url.searchParams.set('from_tick', String(fromTick ?? (last ? last.tick + 1 : (state.sim.last_tick ?? 0))));
  url.searchParams.set('after_event_seq', String(state.afterEventSeq));
  url.searchParams.set('token', state.auth.token);
  return url;
}

function connectLiveWs(selection, fromTick = null) {
  if (selection.signal.aborted || !liveRunning()) return;
  closeWs();
  const ws = new WebSocket(buildLiveWsUrl(fromTick));
  ws.binaryType = 'arraybuffer';
  state.ws = ws;
  state.transportMode = 'connecting';
  setConnStatus('连接直播中');
  updateControls();

  ws.onmessage = ({ data }) => {
    if (state.ws !== ws) return;
    try {
      if (typeof data === 'string') handleLiveTransport(JSON.parse(data));
      else handleLivePacket(new Uint8Array(data));
    } catch (error) {
      setNotice(`直播数据读取失败：${error.message}`, true);
      ws.close(4000, 'Invalid stream');
    }
  };
  ws.onclose = (event) => {
    if (state.ws !== ws || selection.signal.aborted) return;
    state.ws = null;
    state.ready = false;
    state.framesReady = false;
    state.sessionSynced = false;
    state.coachTelemetryAvailable = false;
    state.activeChallenge = null;
    if (!liveRunning()) {
      state.transportMode = 'closed';
      updateControls();
      return;
    }
    if (event.code === 1000 && event.reason === 'MatchFinished') {
      state.transportMode = 'closed';
      setConnStatus('直播结束，正在载入录像');
      updateControls();
      return;
    }
    if (state.retry < 2) {
      state.retry += 1;
      state.transportMode = 'connecting';
      setConnStatus(`直播重连中（${state.retry}/2 · ${event.code}）`);
      updateControls();
      state.retryTimer = setTimeout(() => connectLiveWs(selection), state.retry * 700);
    } else {
      startHttpFramePolling(selection, event.code);
    }
  };
}

function startHttpFramePolling(selection, closeCode = null) {
  if (selection.signal.aborted || !liveRunning()) return;
  stopHttpPolling();
  stopWsProbe();
  state.transportMode = 'http';
  state.coachTelemetryAvailable = false;
  state.activeChallenge = null;
  state.httpPollBackoffMs = HTTP_POLL_BASE_MS;
  setConnStatus(closeCode ? `HTTP 降级直播中（WS ${closeCode}）` : 'HTTP 降级直播中');
  updateControls();
  void pollHttpFramesOnce(selection);
  scheduleWsRecoveryProbe(selection);
}

async function pollHttpFramesOnce(selection) {
  const { signal } = selection;
  if (signal.aborted || !liveRunning() || (state.transportMode !== 'http' && state.transportMode !== 'recovering')) {
    return;
  }
  const lastTick = state.frames.length ? state.frames.at(-1).tick : null;
  const { fromTick, toTick } = nextHttpFrameRange(lastTick, state.sim?.last_tick ?? 0, HTTP_FRAME_BATCH_SIZE);
  const path = `${simPath()}/frames?format=raw&from_tick=${fromTick}&to_tick=${toTick}`;
  let retryMs = HTTP_POLL_BASE_MS;
  try {
    const headers = new Headers();
    if (state.auth) headers.set('Authorization', `Bearer ${state.auth.token}`);
    const res = await fetch(path, { headers, signal });
    if (signal.aborted || state.selection !== selection || (state.transportMode !== 'http' && state.transportMode !== 'recovering')) {
      return;
    }
    let errorCode = null;
    if (!res.ok && (res.headers.get('content-type') ?? '').includes('application/json')) {
      const data = await res.json().catch(() => null);
      errorCode = data?.error?.code ?? null;
    }
    const decision = classifyHttpFrameStatus(res.status, errorCode, state.httpPollBackoffMs);
    if (decision.action === 'decode') {
      const bytes = new Uint8Array(await res.arrayBuffer());
      if (signal.aborted || state.selection !== selection || (state.transportMode !== 'http' && state.transportMode !== 'recovering')) {
        return;
      }
      const bundle = decodeHps1PlusRawBundle(bytes);
      state.header ??= bundle.header;
      const wasReady = state.framesReady;
      if (!wasReady && bundle.frames.length) {
        state.framesReady = true;
        state.ready = true;
        state.sessionSynced = true;
        state.previewFrame = null;
        state.simSamples = [];
        state.simRateTps = null;
        state.simConnectedAtMs = performance.now();
        applyLivePlayback(Boolean(state.sim?.playback_paused), state.sim?.last_tick ?? null);
      }
      for (const frame of bundle.frames) ingestFrame(frame);
      if (!wasReady && state.frames.length) {
        if (state.liveFollow) {
          const lead = state.livePaused ? 0 : Math.min(state.bufferTargetTicks, Math.max(0, state.frames.length - 1));
          drawAt(Math.max(0, state.frames.length - 1 - lead));
        } else {
          updateSliderUi(Math.floor(state.playhead));
        }
        setConnStatus('直播已连接（HTTP 降级）');
        updateControls();
      }
      state.httpPollBackoffMs = decision.retryMs;
      retryMs = decision.retryMs;
    } else if (decision.action === 'hold_cursor') {
      retryMs = decision.retryMs;
    } else if (decision.action === 'stop_aborted') {
      stopHttpPolling();
      stopWsProbe();
      state.transportMode = 'closed';
      state.paused = true;
      setConnStatus('对局已中止');
      updateControls();
      return;
    } else if (decision.action === 'stop_auth') {
      stopHttpPolling();
      stopWsProbe();
      state.transportMode = 'closed';
      setConnStatus('直播鉴权失败');
      setNotice(`HTTP 直播鉴权失败（HTTP ${res.status}），请重新切换身份或刷新页面。`, true);
      updateControls();
      return;
    } else {
      state.httpPollBackoffMs = decision.retryMs;
      retryMs = decision.retryMs;
      if (!liveRunning()) {
        stopHttpPolling();
        stopWsProbe();
        return;
      }
    }
  } catch (error) {
    if (signal.aborted || state.selection !== selection) return;
    const fallback = classifyHttpFrameStatus(0, null, state.httpPollBackoffMs);
    state.httpPollBackoffMs = fallback.retryMs;
    retryMs = fallback.retryMs;
  }
  if (!signal.aborted && state.selection === selection && liveRunning() && (state.transportMode === 'http' || state.transportMode === 'recovering')) {
    state.httpPollTimer = setTimeout(() => void pollHttpFramesOnce(selection), retryMs);
  }
}

function scheduleWsRecoveryProbe(selection) {
  stopWsProbe();
  if (selection.signal.aborted || !liveRunning() || state.transportMode !== 'http') return;
  state.wsProbeTimer = setTimeout(() => attemptWsRecovery(selection), WS_RECOVERY_PROBE_MS);
}

function attemptWsRecovery(selection) {
  if (selection.signal.aborted || !liveRunning() || state.transportMode !== 'http') return;
  const probe = new WebSocket(buildLiveWsUrl());
  probe.binaryType = 'arraybuffer';
  state.probeWs = probe;
  state.transportMode = 'recovering';

  const bufferedPackets = [];
  let pendingSync = null;

  probe.onmessage = ({ data }) => {
    if (state.probeWs !== probe || selection.signal.aborted) return;
    if (typeof data === 'string') {
      const evt = JSON.parse(data);
      if (evt.type === 'session_sync') pendingSync = evt;
      else if (evt.type === 'catch_up_complete') {
        // Seamless handoff from HTTP fallback back to live WebSocket.
        stopHttpPolling();
        clearTimeout(state.wsProbeTimer);
        state.wsProbeTimer = null;
        state.probeWs = null;
        state.ws = probe;
        state.transportMode = 'ws';
        state.retry = 0;
        probe.onmessage = ({ data: liveData }) => {
          if (state.ws !== probe) return;
          try {
            if (typeof liveData === 'string') handleLiveTransport(JSON.parse(liveData));
            else handleLivePacket(new Uint8Array(liveData));
          } catch (error) {
            setNotice(`直播数据读取失败：${error.message}`, true);
            probe.close(4000, 'Invalid stream');
          }
        };
        probe.onclose = (closeEvt) => {
          if (state.ws !== probe || selection.signal.aborted) return;
          state.ws = null;
          state.ready = false;
          state.framesReady = false;
          state.sessionSynced = false;
          state.coachTelemetryAvailable = false;
          state.activeChallenge = null;
          if (!liveRunning()) return;
          if (closeEvt.code === 1000 && closeEvt.reason === 'MatchFinished') {
            state.transportMode = 'closed';
            setConnStatus('直播结束，正在载入录像');
            updateControls();
            return;
          }
          startHttpFramePolling(selection, closeEvt.code);
        };
        for (const pkt of bufferedPackets) handleLivePacket(pkt);
        if (pendingSync) handleLiveTransport(pendingSync);
        handleLiveTransport(evt);
      }
    } else {
      bufferedPackets.push(new Uint8Array(data));
    }
  };

  probe.onclose = () => {
    if (state.probeWs !== probe) return;
    state.probeWs = null;
    if (!selection.signal.aborted && liveRunning() && state.transportMode === 'recovering') {
      state.transportMode = 'http';
      scheduleWsRecoveryProbe(selection);
    }
  };
}

function handleLiveTransport(event) {
  switch (event.type) {
    case 'session_sync':
      state.sessionSynced = true;
      state.livePace = event.pace_multiplier;
      state.activeChallenge = event.active_challenge_window;
      applyLivePlayback(event.playback_paused, event.last_published_frame_tick);
      break;
    case 'catch_up_complete':
      state.transportMode = 'ws';
      state.ready = true;
      state.framesReady = true;
      state.coachTelemetryAvailable = coachSide() !== null;
      state.retry = 0;
      state.previewFrame = null;
      state.simSamples = [];
      state.simRateTps = null;
      state.simConnectedAtMs = performance.now();
      if (state.liveFollow) {
        const lead = state.livePaused ? 0 : Math.min(state.bufferTargetTicks, Math.max(0, state.frames.length - 1));
        drawAt(Math.max(0, state.frames.length - 1 - lead));
      } else updateSliderUi(Math.floor(state.playhead));
      setConnStatus('直播已连接');
      updateControls();
      break;
    case 'playback_changed':
      applyLivePlayback(event.paused, event.tick);
      break;
    case 'challenge_window_wall_clock':
      state.activeChallenge = event;
      updateControls();
      break;
    case 'challenge_window_closed':
      state.activeChallenge = null;
      updateControls();
      break;
    case 'historical_frames_unavailable':
      setNotice('部分历史帧不可用，直播将继续。');
      break;
  }
}

function handleLivePacket(packet) {
  // Own-side coach composite (ARCH §10.5): sidecar first, then the 124-byte public frame.
  if (packet[0] === 0x03) {
    const { sidecar, frameBytes } = decodeCoachCompositePacket(packet);
    const frame = decodePublicFrameV1(frameBytes, state.header.roster_count);
    if (sidecar.tick === frame.tick && sidecar.side === coachSide() && (!state.frames.length || frame.tick > state.frames.at(-1).tick)) {
      state.sidecarByTick.set(sidecar.tick, sidecar);
    }
    ingestFrame(frame);
    return;
  }
  if (packet[0] === 0x01) {
    state.header = decodeHps1Header(packet.subarray(1));
    return;
  }
  if (packet[0] !== 0x02) return;
  ingestFrame(decodePublicFrameV1(packet.subarray(1), state.header.roster_count));
}

function ingestFrame(frame) {
  if (state.frames.length && frame.tick <= state.frames.at(-1).tick) return;
  state.frames.push(frame);
  if (state.frames.length > LIVE_FRAME_LIMIT + 100) {
    const dropped = state.frames.splice(0, 100);
    for (const old of dropped) state.sidecarByTick.delete(old.tick);
    state.playhead = Math.max(0, state.playhead - 100);
    state.lastDrawnIdx = -1;
  }
  if (!state.ready) {
    if (!state.previewFrame && state.frames.length === 1) drawAt(0);
    return;
  }
  const now = performance.now();
  state.simSamples.push({ t: now, tick: frame.tick });
  while (state.simSamples.length > 2 && now - state.simSamples[0].t > 2500) {
    state.simSamples.shift();
  }
  if (state.simSamples.length >= 2) {
    const dt = (now - state.simSamples[0].t) / 1000;
    if (dt >= 0.3) state.simRateTps = (frame.tick - state.simSamples[0].tick) / dt;
  }
  if (state.frames.length === 1) drawAt(state.frames.length - 1);
  else if (state.liveFollow && state.freezeTick === frame.tick) showLivePauseFrame(frame.tick);
  else updateSliderUi(Math.floor(state.playhead));
  if (state.frames.length <= 2) updateControls();
}

async function refreshSimDetails(selection, first = false) {
  const { signal } = selection;
  const base = simPath();
  try {
    const sim = await apiJson(base, { signal });
    if (signal.aborted) return;
    state.sim = sim;
    // Narrative segments exist for finished matches only; bookmarks follow the selection.
    loadBookmarks();
    if (sim.lifecycle === 'finished' && sim.kind !== 'batch_fast') void loadNarrative();
    else {
      state.narrative = [];
      emptyHint('narrative-list', '叙述复盘在比赛结束后可用。');
    }
    if (liveRunning() && (!state.ready && !state.ws || state.transportMode === 'http' || state.transportMode === 'recovering')) {
      if (Boolean(sim.playback_paused) !== state.livePaused || !state.sessionSynced) {
        applyLivePlayback(Boolean(sim.playback_paused), sim.last_tick);
      }
    }
    if (sim.lifecycle === 'finished' && sim.kind !== 'batch_fast' && sim.published_artifact_uri && !state.archived) {
      const tick = state.frames[Math.floor(state.playhead)]?.tick ?? 0;
      const wasPaused = state.paused;
      closeWs();
      state.activeChallenge = null;
      state.archiveEnd = sim.last_tick;
      const archiveTick = (sim.kind === 'live' && !first) ? tick : 0;
      const loaded = await seekArchive(archiveTick, wasPaused || first || archiveTick >= sim.last_tick);
      if (signal.aborted) return;
      if (loaded) setConnStatus('录像已载入');
      void refreshSimList();
    } else if (sim.kind === 'batch_fast' && sim.lifecycle === 'finished') {
      updateScorebug(sim);
      setConnStatus('批量统计已完成');
    }

    const needFullArchiveEvents = sim.kind !== 'batch_fast' && sim.lifecycle === 'finished' && !state.archiveEventsLoaded;
    const eventsQuery = needFullArchiveEvents
      ? `${base}/events?after_event_seq=0`
      : `${base}/events?after_event_seq=${state.afterEventSeq}&limit=90`;
    const [box, report] = await Promise.all([
      apiJson(`${base}/boxscore`, { signal }),
      sim.kind === 'batch_fast' ? null : apiJson(eventsQuery, { signal }),
    ]);
    if (signal.aborted) return;
    renderBoxScore(box);
    if (Array.isArray(report?.chain_events)) {
      state.chainEvents = report.chain_events;
      state.lastChainRenderKey = '';
      if (state.frames.length) {
        const cur = sampleReplay(state.frames, state.debugFrames, state.sidecarByTick, state.playhead, coachSide());
        if (cur) renderLiveChainPanel(cur.frame, cur.debug);
      }
    }
    if (needFullArchiveEvents && report) {
      state.archiveEventsLoaded = true;
      state.latestEvents = report.events ?? [];
      state.afterEventSeq = state.latestEvents.length ? state.latestEvents.at(-1).event_seq : 0;
      renderPbpList(state.latestEvents);
      if (!state.archived) updateTimelineMarkersFromPbp(state.latestEvents);
    } else if (report?.events.length) {
      state.latestEvents = state.latestEvents.concat(report.events);
      if (state.latestEvents.length > 2000) state.latestEvents = state.latestEvents.slice(-2000);
      state.afterEventSeq = report.events.at(-1).event_seq;
      renderPbpList(state.latestEvents);
      if (!state.archived) updateTimelineMarkersFromPbp(state.latestEvents);
    } else if (report && first) renderPbpList([]);
    updateControls();
  } catch (error) {
    if (signal.aborted) return;
    if (error.code === 'MatchAborted') {
      state.sim.lifecycle = 'aborted';
      state.paused = true;
      closeWs();
      setConnStatus('对局已中止');
      void refreshSimList();
    }
    setNotice(`对局状态：${error.message}`, true);
    updateControls();
  } finally {
    if (!signal.aborted && (state.sim.lifecycle === 'running' || (state.sim.lifecycle === 'finished' && !state.archived && state.sim.kind !== 'batch_fast' && state.sim.archive_status.status !== 'archive_failed'))) {
      state.pollTimer = setTimeout(() => void refreshSimDetails(selection), 1000);
    }
  }
}

function archiveWindow(tick, debug) {
  const start = Math.floor(tick / ARCHIVE_WINDOW) * ARCHIVE_WINDOW;
  const end = Math.min(start + ARCHIVE_WINDOW - 1, state.archiveEnd);
  const side = coachSide();
  return { start, end, side, debug, key: `${start}:${debug}:${side}`, path: simPath() };
}

async function fetchArchiveWindow(window, signal) {
  const { key, start, end, side, debug, path } = window;
  const range = `format=raw&from_tick=${start}&to_tick=${end}`;
  const response = await apiFetch(`${path}/frames?stream=${debug ? 'debug' : 'public'}&${range}`, { signal });
  const decoded = decodeHps1PlusRawBundle(new Uint8Array(await response.arrayBuffer()));
  const sidecars = new Map();
  let coachError = null;
  if (debug && side !== null) {
    try {
      const reply = await apiFetch(`${path}/frames?stream=coach&${range}`, { signal });
      for (const sc of decodeSidecarBundle(new Uint8Array(await reply.arrayBuffer()))) {
        if (sc.side === side && sc.tick >= start && sc.tick <= end) sidecars.set(sc.tick, sc);
      }
    } catch (error) {
      if (signal.aborted) throw error;
      coachError = error;
    }
  }
  return { key, decoded, sidecars, coachError };
}

function cancelArchivePrefetch() {
  state.archivePrefetch?.controller.abort();
  state.archivePrefetch = null;
}

function prepareArchiveWindow(tick, debug) {
  const window = archiveWindow(tick, debug);
  if (state.archivePrefetch?.key === window.key) return;
  cancelArchivePrefetch();
  const controller = new AbortController();
  const ready = fetchArchiveWindow(window, controller.signal).catch(() => null);
  state.archivePrefetch = { key: window.key, controller, ready };
}

async function seekArchive(tick, pause = state.paused, debug = Boolean($('chk-debug')?.checked), sequential = false) {
  const selection = state.selection;
  const target = Math.max(0, Math.min(tick, state.archiveEnd));
  const window = archiveWindow(target, debug);
  state.archiveTask?.abort();
  const task = new AbortController();
  state.archiveTask = task;
  state.loadingArchive = true;
  if (!sequential) cancelArchivePrefetch();
  updateControls();
  try {
    let loaded = state.archiveCache?.key === window.key ? state.archiveCache : null;
    if (!loaded && sequential && state.archivePrefetch?.key === window.key) loaded = await state.archivePrefetch.ready;
    if (task.signal.aborted || state.selection !== selection) return false;
    if (!loaded) loaded = await fetchArchiveWindow(window, task.signal);
    if (task.signal.aborted || state.selection !== selection || coachSide() !== window.side) return false;
    cancelArchivePrefetch();
    const { decoded, sidecars, coachError } = loaded;
    if (coachError) setNotice(`己方 Sidecar 读取失败：${coachError.message}`, true);
    state.archiveCache = loaded;
    state.scoreEvents = scoreEventsByTick(decoded.events);
    timelineMarkers = timelineMarkersFromEvents(decoded.events);
    timelineMarkersKey = '';
    renderer.setPassEvents(passEventsByTick(decoded.events));
    state.archived = true;
    state.previewFrame = null;
    state.header = decoded.header;
    state.frames = decoded.frames;
    state.debugFrames = decoded.debugFrames;
    state.sidecarByTick = sidecars;
    state.coachPanelKey = null;
    renderer.showDebug = debug;
    if ($('chk-debug')) $('chk-debug').checked = debug;
    state.liveFollow = false;
    state.paused = pause;
    state.atArchiveEnd = target === state.archiveEnd;
    const idx = frameIndex(target);
    if (sequential) {
      state.playhead = idx;
      state.lastDrawnIdx = -1;
      drawCurrent();
    } else drawAt(idx);
    if (state.narrativeFilter === 'screen' || state.narrativeFilter === 'epv') renderNarrative();
    return true;
  } catch (error) {
    if (!task.signal.aborted && state.selection === selection) {
      state.paused = true;
      if ($('chk-debug')) $('chk-debug').checked = renderer.showDebug;
      setNotice(`读取录像失败：${error.message}`, true);
    }
    return false;
  } finally {
    if (state.archiveTask === task && state.selection === selection) {
      state.archiveTask = null;
      state.loadingArchive = false;
      if (state.frames.length) updateSliderUi(Math.floor(state.playhead));
      updateControls();
    }
  }
}

function nextRequestId() {
  state.clientReqSeq = Math.max(state.clientReqSeq + 1, Math.floor((performance.timeOrigin + performance.now()) * 1000));
  return state.clientReqSeq;
}

async function sendCoachCommand(body, success, endpoint = 'commands') {
  if ($('coach-fields').disabled) return;
  const selection = state.selection;
  state.submitting = true;
  setNotice('正在提交教练指令。');
  updateControls();
  try {
    await apiJson(`${simPath()}/${endpoint}`, { body: { client_request_id: nextRequestId(), ...body }, signal: selection.signal });
    if (!selection.signal.aborted) setNotice(success);
  } catch (error) {
    if (!selection.signal.aborted) setNotice(`教练指令未接受：${error.message}`, true);
  } finally {
    state.submitting = false;
    updateControls();
  }
}

async function toggleSimPlayback() {
  if ($('btn-sim-pause').disabled || !liveRunning() || !canControlLive()) return;
  const selection = state.selection;
  state.controllingPlayback = true;
  updateControls();
  try {
    const out = await apiJson(`${simPath()}/playback`, { body: { paused: !state.livePaused }, signal: selection.signal });
    if (!selection.signal.aborted) {
      applyLivePlayback(out.paused, out.tick);
      setNotice(out.paused ? '引擎模拟已暂停（仍可自由回看已推演画面）。' : '引擎模拟已继续。');
    }
  } catch (error) {
    if (!selection.signal.aborted) setNotice(`控制模拟失败：${error.message}`, true);
  } finally {
    state.controllingPlayback = false;
    updateControls();
  }
}

function togglePlayback() {
  if ($('btn-play-pause').disabled) return;
  if (state.archived && state.seekTimer !== null) {
    state.resumeAfterSeek = !state.resumeAfterSeek;
    state.paused = !state.resumeAfterSeek;
  } else if (state.archived && state.paused && state.atArchiveEnd) {
    void seekArchive(0, false);
  } else if (liveRunning() && state.liveFollow && !state.paused) {
    state.liveFollow = false;
    state.paused = true;
    state.buffering = false;
  } else if (state.paused) {
    if (state.frames.length >= 2 && state.playhead >= state.frames.length - 1 && (!liveRunning() || state.livePaused)) {
      drawAt(Math.max(0, state.frames.length - 1 - 50));
    }
    state.paused = false;
    state.buffering = false;
  } else {
    state.paused = true;
    state.buffering = false;
  }
  updateControls();
}

$('launch-form').onsubmit = async (event) => {
  event.preventDefault();
  if ($('launch-fields').disabled) return;
  const mode = $('cfg-mode').value;
  const selectedKinds = Array.from(document.querySelectorAll('.cfg-dec-kind:checked')).map((el) => el.value);
  const teamKinds = selectedKinds.filter((k) => k !== 'referee_call');
  const refereeEnabled = selectedKinds.includes('referee_call');
  const homeModelId = ($('cfg-home-decision')?.value ?? '');
  const awayModelId = ($('cfg-away-decision')?.value ?? '');
  const refereeModelId = ($('cfg-referee-decision')?.value ?? '');
  const body = {
    mode, rule_id: $('cfg-rule').value, home_team_id: $('cfg-home').value,
    away_team_id: $('cfg-away').value, seed: $('cfg-seed').valueAsNumber,
    ...(mode === 'live' ? { pace_multiplier: 1 } : { max_ticks: $('cfg-max-ticks').valueAsNumber }),
    ...(homeModelId ? { home_decision: { model_profile_id: homeModelId, kinds: teamKinds } } : {}),
    ...(awayModelId ? { away_decision: { model_profile_id: awayModelId, kinds: teamKinds } } : {}),
    ...(refereeModelId && refereeEnabled ? { referee_decision: { model_profile_id: refereeModelId } } : {}),
    ...tacticsConfig.getLaunchOverrides(),
  };
  state.launching = true;
  setNotice(mode === 'live' ? '正在启动直播。' : '正在运行批量模拟。');
  updateControls();
  try {
    const out = await apiJson('/api/v1/simulations', { body });
    await selectSimulation(out.directory, true);
  } catch (error) {
    setNotice(`启动模拟失败：${error.message}`, true);
  } finally {
    state.launching = false;
    updateControls();
  }
};

for (const id of ['cfg-mode', 'cfg-rule', 'cfg-home', 'cfg-away']) $(id).onchange = updateLaunchFields;
$('btn-refresh-sims').onclick = refreshSimList;
if ($('btn-sim-pause')) $('btn-sim-pause').onclick = toggleSimPlayback;
$('btn-play-pause').onclick = togglePlayback;
$('btn-live-tail').onclick = () => {
  if (!liveRunning()) return;
  state.liveFollow = true;
  state.paused = false;
  state.buffering = false;
  if (state.frames.length) {
    const lead = state.livePaused ? 0 : Math.min(state.bufferTargetTicks, state.frames.length - 1);
    drawAt(Math.max(0, state.frames.length - 1 - lead));
  }
  if (!state.ready) {
    state.retry = 0;
    connectLiveWs(state.selection);
  }
  updateControls();
};
$('replay-speed').onchange = (event) => {
  state.replaySpeed = Number(event.target.value);
  syncSpeedPills();
  updateControls();
};
for (const btn of document.querySelectorAll('.speed-chip')) {
  btn.onclick = () => {
    const val = btn.dataset.speed;
    $('replay-speed').value = val;
    state.replaySpeed = Number(val);
    syncSpeedPills();
    updateControls();
  };
}
$('btn-tactical-overlays')?.addEventListener('click', () => {
  const strip = $('tactical-layers-strip');
  const next = strip ? strip.hidden : !renderer.tacticalOverlays;
  if (strip) strip.hidden = !next;
  for (const id of TACTICAL_LAYER_IDS) {
    const el = $(id);
    const key = id.slice(4);
    if (!el) continue;
    const on = next && !el.disabled;
    el.checked = on;
    renderer.layers[key] = on;
  }
  syncTacticalOverlaysState();
  renderer.resetLabelLayout();
  state.lastDrawnIdx = -1;
  drawCurrent();
});
$('btn-inspector-toggle')?.addEventListener('click', () => {
  inspectorUserToggled = true;
  setInspectorCollapsed(!document.body.classList.contains('inspector-collapsed'));
});
if ($('buffer-mode')) $('buffer-mode').onchange = (event) => {
  state.bufferTargetTicks = Number(event.target.value);
  if (state.bufferTargetTicks === 0) state.buffering = false;
  updateControls();
};
$('tick-slider').oninput = (event) => {
  const tick = Number(event.target.value);
  state.liveFollow = false;
  state.paused = true;
  state.resumeAfterSeek = false;
  if (state.archived) {
    clearTimeout(state.seekTimer);
    $('slider-label').textContent = `${tick} / ${state.archiveEnd} 帧`;
    state.seekTimer = setTimeout(() => {
      state.seekTimer = null;
      const shouldResume = state.resumeAfterSeek;
      state.resumeAfterSeek = false;
      void seekArchive(tick, !shouldResume);
    }, 80);
  } else drawAt(frameIndex(tick));
  updateControls();
  if (state.playerDiag.slot !== null) {
    schedulePlayerDiagnosisRefresh(tick);
  }
};
if ($('chk-debug')) $('chk-debug').onchange = (event) => {
  void seekArchive(state.frames[Math.floor(state.playhead)].tick, state.paused, event.target.checked);
};
for (const id of TACTICAL_LAYER_IDS) {
  $(id).onchange = (event) => {
    if (event.target.disabled) event.target.checked = false;
    renderer.layers[id.slice(4)] = event.target.checked;
    syncTacticalOverlaysState();
    renderer.resetLabelLayout();
    state.lastDrawnIdx = -1;
    drawCurrent();
  };
}
if ($('narr-filter')) $('narr-filter').onchange = (event) => {
  state.narrativeFilter = event.target.value;
  renderNarrative();
};
if ($('btn-bookmark')) $('btn-bookmark').onclick = () => {
  const frame = state.frames[Math.floor(state.playhead)];
  if (!frame) return;
  addBookmark(frame.tick);
};

/// Own-side coach sidecar read-out under the coach controls (spectators see a notice instead).
function updateCoachSidecar(sample) {
  const box = $('coach-sidecar');
  if (!box) return;
  const sidecar = sample?.sidecar;
  const { handlerSlot, decisionValid, candidates } = sample ?? {};
  const key = `${state.auth?.role}:${sidecar?.tick ?? '-'}:${decisionValid ?? false}:${state.frames.length > 0}`;
  if (state.coachPanelKey === key) return;
  state.coachPanelKey = key;
  if (state.auth?.role === 'spectator') {
    box.replaceChildren(element('span', '观战者无法查看己方 Sidecar（仅己方教练实时可见）。', 'panel-note'));
    return;
  }
  if (!sidecar) {
    const sidecarMsg = !state.frames.length
      ? '暂无数据。'
      : (state.transportMode === 'http' || state.transportMode === 'recovering')
        ? 'HTTP 降级直播不包含己方 Sidecar（WS 恢复后或完赛勾选复盘叠加层后可用）。'
        : '本拍无己方 Sidecar（直播连接后或完赛勾选复盘叠加层后可用）。';
    box.replaceChildren(element('span', sidecarMsg, 'panel-note'));
    return;
  }
  const decision = decisionValid
    ? `${DECISION_LABELS[sidecar.decision_action]}（拍 ${sidecar.decision_tick}）· EPV ${(sidecar.handler_epv_centi / 100).toFixed(2)}`
    : (handlerSlot === null ? '己方无球' : '待评估');
  const coverage = COVERAGE_LABELS[sidecar.observed_coverage] ?? '—';
  const passText = (rank) => {
    const candidate = candidates.find((p) => p.rank === rank);
    return candidate ? `槽位 ${candidate.slot % 5} · 价值 ${(candidate.value / 100).toFixed(2)} · 拦截 ${(candidate.risk / 10).toFixed(0)}%` : '无';
  };
  box.replaceChildren(
    element('div', [
      element('span', `拍 ${sidecar.tick} · 回合 #${sidecar.possession_id} · 持球槽位 ${handlerSlot === null ? '无' : handlerSlot % 5}`),
      element('span', `最近决策：${decision}`),
      element('span', `对方覆盖：${coverage} · 持球掩护就位 ${handlerSlot === null ? '—' : `${sidecar.screen_ready_ticks} 拍`} · 单打窗口 ${sidecar.switch_iso_ticks_left} 拍 · 战术阶段 ${sidecar.play_phase_idx}`),
      element('span', `传球候选 1：${passText(1)}`),
      element('span', `传球候选 2：${passText(2)}`),
      element('span', `己方对位（防守槽→进攻槽）：${sidecar.matchups.join(' / ')}`),
    ], 'sidecar-grid'),
  );
}

/// Post-game narrative segments (ARCH §10.5) with possession / dead-ball / coverage / EPV filters.
async function loadNarrative() {
  state.narrative = [];
  renderNarrative();
  if (!state.sim || state.sim.kind === 'batch_fast') return;
  try {
    const data = await apiJson(`${simPath()}/narrative`, { signal: AbortSignal.timeout(15000) });
    if (state.sim && data.sim_id === state.sim.sim_id) {
      state.narrative = data.segments ?? [];
      renderNarrative();
    }
  } catch (error) {
    emptyHint('narrative-list', `叙述复盘不可用：${error.message}`);
  }
}

function renderNarrative() {
  if (!$('narrative-list')) return;
  const list = $('narrative-list');
  if (!list) return;
  const filter = state.narrativeFilter;
  const fmtClock = (seg) => {
    const q = seg.quarter <= 4 ? `Q${seg.quarter}` : `OT${seg.quarter - 4}`;
    const mins = Math.floor(seg.game_clock_ds / 600);
    const secs = Math.floor((seg.game_clock_ds % 600) / 10);
    return `${q} ${String(mins).padStart(2, '0')}:${String(secs).padStart(2, '0')}`;
  };
  const items = [];
  if (filter === 'screen' || filter === 'epv') {
    const own = coachSide();
    for (const [i, frame] of state.frames.entries()) {
      if (!state.sidecarByTick.has(frame.tick)) continue;
      const sample = sampleReplay(state.frames, null, state.sidecarByTick, i, own);
      const sc = sample.sidecar;
      if (!sc || sample.handlerSlot === null) continue;
      if (filter === 'screen' ? sc.screen_ready_ticks < 2 : (!sample.decisionValid || sc.handler_epv_centi < 100)) continue;
      items.push(element('button', [
        element('span', `拍 ${sc.tick}${filter === 'screen' ? ' · 掩护就位' : ` · EPV ${(sc.handler_epv_centi / 100).toFixed(2)}`}${sc.observed_coverage < COVERAGE_LABELS.length ? ` · ${COVERAGE_LABELS[sc.observed_coverage]}` : ''}`, 'pbp-meta'),
      ], 'pbp-item narrative-jump'));
      items.at(-1).onclick = () => void seekArchive(sc.tick, true, Boolean($('chk-debug')?.checked));
    }
  } else {
    for (const seg of state.narrative) {
      // A dead-ball segment belongs to the side that restarted play after it.
      if (filter === 'home' && seg.possession_side !== 0) continue;
      if (filter === 'away' && seg.possession_side !== 1) continue;
      if (filter === 'deadball' && seg.kind !== 'DeadBall') continue;
      items.push(element('button', [
        element('span', `#${seg.index} · ${fmtClock(seg)} · 拍 ${seg.start_tick}–${seg.end_tick} · ${seg.kind === 'DeadBall' ? '死球' : '回合'}`, 'pbp-meta'),
        seg.summary,
      ], 'pbp-item narrative-jump'));
      items.at(-1).onclick = () => void seekArchive(seg.start_tick, true, Boolean($('chk-debug')?.checked));
    }
  }
  if (!items.length) {
    emptyHint('narrative-list', state.narrative.length || state.sidecarByTick.size ? '当前筛选没有匹配的段落。' : '暂无叙述复盘。');
    return;
  }
  list.replaceChildren(...items);
}

function bookmarkKey() {
  return `hoops.bookmarks.${state.sim?.sim_id ?? ''}`;
}

function loadBookmarks() {
  try {
    state.bookmarks = JSON.parse(window.localStorage.getItem(bookmarkKey()) ?? '[]');
  } catch {
    state.bookmarks = [];
  }
  renderBookmarks();
}

function addBookmark(tick) {
  if (!state.bookmarks.some((b) => b.tick === tick)) {
    state.bookmarks.push({ tick, label: `拍 ${tick}` });
    state.bookmarks.sort((a, b) => a.tick - b.tick);
    window.localStorage.setItem(bookmarkKey(), JSON.stringify(state.bookmarks));
  }
  renderBookmarks();
}

function renderBookmarks() {
  if (!$('bookmark-list')) return;
  const list = $('bookmark-list');
  if (!list) return;
  if (!state.bookmarks.length) {
    emptyHint('bookmark-list', '尚无书签；在时间轴上定位后点击“收藏本拍”。');
    return;
  }
  const items = state.bookmarks.map((b) => {
    const jump = element('button', [element('span', b.label, 'pbp-meta')], 'pbp-item bookmark-jump');
    jump.onclick = () => void seekArchive(b.tick, true, Boolean($('chk-debug')?.checked));
    const remove = element('button', ['删除'], 'btn-secondary bookmark-remove');
    remove.onclick = () => {
      state.bookmarks = state.bookmarks.filter((x) => x.tick !== b.tick);
      window.localStorage.setItem(bookmarkKey(), JSON.stringify(state.bookmarks));
      renderBookmarks();
    };
    return element('div', [jump, remove], 'bookmark-row');
  });
  list.replaceChildren(...items);
}

if ($('role-select')) $('role-select').onchange = async (event) => {
  const role = event.target.value;
  state.changingRole = true;
  updateControls();
  try {
    if (role === 'spectator' && renderer.showDebug) {
      const loaded = await seekArchive(state.frames[Math.floor(state.playhead)].tick, state.paused, false);
      if (!loaded) {
        event.target.value = state.auth.role;
        return;
      }
    }
    state.auth = await acquireToken(role);
    cancelArchivePrefetch();
    state.archiveCache = null;
    clearCoachFrames();
    if (liveRunning()) connectLiveWs(state.selection);
    else if (state.archived && renderer.showDebug) {
      const tick = state.frames[Math.floor(state.playhead)].tick;
      await seekArchive(tick, state.paused, true);
    }
    renderNarrative();
    const roleLabel = event.target.selectedOptions[0].textContent;
    setNotice(`已切换为${roleLabel}。`);
    // Re-render so the coach sidecar read-out reflects the new role immediately.
    state.lastDrawnIdx = -1;
    drawCurrent();
  } catch (error) {
    event.target.value = state.auth.role;
    setNotice(`切换身份失败：${error.message}`, true);
  } finally {
    state.changingRole = false;
    updateControls();
  }
};

$('btn-timeout').onclick = () => sendCoachCommand({ cmd: 'call_timeout', queue_if_live_disallowed: true, advance: 0 }, '球队暂停请求已接受，将按规则执行。');
if ($('btn-challenge')) $('btn-challenge').onclick = () => {
  const { ruling_id, window_epoch } = state.activeChallenge;
  return sendCoachCommand({ cmd: 'challenge_call', phase: 1, ruling_id, expected_window_epoch: window_epoch }, '挑战请求已接受。');
};
if ($('btn-withdraw')) $('btn-withdraw').onclick = () => {
  const { ruling_id, window_epoch, request_seq } = state.activeChallenge;
  return sendCoachCommand({ cmd: 'withdraw_challenge', phase: 1, ruling_id, expected_window_epoch: window_epoch, expected_request_seq: request_seq }, '挑战已撤回。');
};
$('btn-set-play').onclick = () => sendCoachCommand({ cmd: 'set_offensive_play', play_id: $('coach-play').value, force_immediate: true }, '进攻战术指令已接受。');
$('btn-set-def').onclick = () => sendCoachCommand({ cmd: 'set_defensive_gameplan', gameplan_id: $('coach-def').value }, '防守方案指令已接受。');
$('coach-pace').oninput = (event) => { $('coach-pace-val').textContent = event.target.value; };
$('btn-set-pace').onclick = () => sendCoachCommand({ cmd: 'set_pace_and_pressure', pace: Number($('coach-pace').value), full_court_press: $('coach-press').checked }, '节奏和防守压力指令已接受。');
$('btn-sub')?.addEventListener('click', () => {
  const outPlayer = Number($('coach-sub-out')?.value);
  const inPlayer = Number($('coach-sub-in')?.value);
  if (!Number.isInteger(outPlayer) || !Number.isInteger(inPlayer)) return;
  return sendCoachCommand({ cmd: 'substitute', out_player: outPlayer, in_player: inPlayer }, '换人指令已接受，将在下一次死球生效。');
});
if ($('btn-forfeit')) $('btn-forfeit').onclick = () => {
  const side = state.auth.role === 'home' ? '主队' : '客队';
  if (window.confirm(`确认代表${side}认输并结束比赛？`)) return sendCoachCommand({}, '弃权指令已接受，正在归档。', 'forfeit');
};

const PROTOCOL_LABELS = {
  systemone: 'SystemOne',
  openai: 'OpenAI',
  openai_decisions: 'OpenAI Decisions',
  gemini: 'Gemini',
  anthropic: 'Anthropic',
  openai_compatible: 'OpenAI Compatible',
};
const PROTOCOL_HINTS = {
  systemone: { baseUrl: 'https://api.typesafe.ai', modelId: 'jev-latest' },
  openai: { baseUrl: 'https://api.openai.com/v1', modelId: 'gpt-4o-mini' },
  openai_decisions: { baseUrl: 'https://api.openai.com/v1', modelId: 'gpt-4o-mini' },
  gemini: { baseUrl: 'https://generativelanguage.googleapis.com', modelId: 'gemini-2.5-flash' },
  anthropic: { baseUrl: 'https://api.anthropic.com', modelId: 'claude-3-5-haiku-latest' },
  openai_compatible: { baseUrl: 'http://127.0.0.1:11434/v1', modelId: 'qwen2.5:7b' },
};
const DECISION_KIND_ZH = {
  play_call: '进攻战术',
  defense_scheme: '防守策略',
  substitution: '人员轮换',
  game_management: '暂停/挑战',
  on_ball_decision: '持球决策',
  off_ball_decision: '无球意图',
  defensive_decision: '防守意图',
  defensive_reaction: '防守意图',
  referee_call: '裁判灰区吹罚',
};

function decisionRole(kind) {
  if (kind === 'referee_call') return 'referee';
  if (kind === 'on_ball_decision' || kind === 'off_ball_decision' || kind === 'defensive_decision' || kind === 'defensive_reaction') {
    return 'player';
  }
  return 'coach';
}

function jumpToDecisionTick(tick) {
  if (!Number.isFinite(tick)) return;
  state.liveFollow = false;
  state.paused = true;
  state.resumeAfterSeek = false;
  if (state.archived) {
    clearTimeout(state.seekTimer);
    state.seekTimer = null;
    const clamped = Math.max(0, Math.min(state.archiveEnd, tick));
    $('tick-slider').value = String(clamped);
    $('slider-label').textContent = `${clamped} / ${state.archiveEnd} 帧`;
    void seekArchive(clamped, true, Boolean($('chk-debug')?.checked));
  } else if (state.frames.length) {
    drawAt(frameIndex(tick));
  }
  updateControls();
}

function updateProtocolPlaceholders() {
  if (!$('mdl-protocol')) return;
  const proto = $('mdl-protocol').value;
  const hint = PROTOCOL_HINTS[proto] ?? PROTOCOL_HINTS.systemone;
  $('mdl-base-url').placeholder = hint.baseUrl;
  $('mdl-model-id').placeholder = hint.modelId;
}

function resetModelForm() {
  $('mdl-id').value = '';
  $('mdl-name').value = '';
  $('mdl-protocol').value = 'systemone';
  $('mdl-base-url').value = '';
  $('mdl-api-key').value = '';
  $('mdl-model-id').value = '';
  $('mdl-timeout').value = '10000';
  $('mdl-temp').value = '0.1';
  $('mdl-max-tokens').value = '256';
  updateProtocolPlaceholders();
}

function fillModelForm(model) {
  $('mdl-id').value = model.id;
  $('mdl-name').value = model.name;
  $('mdl-protocol').value = model.protocol;
  $('mdl-base-url').value = model.base_url;
  $('mdl-api-key').value = '';
  $('mdl-model-id').value = model.model_id;
  $('mdl-timeout').value = String(model.timeout_ms ?? 10000);
  $('mdl-temp').value = String(model.temperature ?? 0.1);
  $('mdl-max-tokens').value = String(model.max_tokens ?? 256);
  updateProtocolPlaceholders();
  setNotice(`正在编辑模型「${model.name}」（API Key 留空将保留原密钥）。`);
}

function readModelFormPayload() {
  const id = $('mdl-id').value.trim() || `mdl_${Date.now().toString(36)}`;
  return {
    id,
    name: $('mdl-name').value.trim(),
    protocol: $('mdl-protocol').value,
    base_url: $('mdl-base-url').value.trim(),
    api_key: $('mdl-api-key').value.trim(),
    model_id: $('mdl-model-id').value.trim(),
    timeout_ms: Number($('mdl-timeout').value) || 10000,
    temperature: Number($('mdl-temp').value) || 0.1,
    max_tokens: Number($('mdl-max-tokens').value) || 256,
    extra_headers: {},
  };
}

function renderModelTestResult(res) {
  const box = $('model-test-result');
  box.classList.remove('hidden');
  box.classList.toggle('error', !res.ok);
  const lines = [];
  if (res.ok) {
    lines.push(`✅ 测试通过 · ${PROTOCOL_LABELS[res.protocol] ?? res.protocol} · HTTP ${res.http_status ?? 200} · ${res.latency_ms} ms`);
    lines.push(`Endpoint: ${res.endpoint_url}`);
    lines.push(`结构化决策输出：${res.selected_action ?? '—'}${res.confidence != null ? `（置信度 ${(res.confidence * 100).toFixed(1)}%）` : ''}`);
    if (res.rationale) lines.push(`理由：${res.rationale}`);
    if (res.probabilities) {
      const probs = Object.entries(res.probabilities).map(([k, v]) => `${k}=${(v * 100).toFixed(1)}%`).join(', ');
      lines.push(`动作分布：${probs}`);
    }
  } else {
    lines.push(`❌ 测试失败 · ${PROTOCOL_LABELS[res.protocol] ?? res.protocol}${res.http_status ? ` · HTTP ${res.http_status}` : ''} · ${res.latency_ms} ms`);
    lines.push(`Endpoint: ${res.endpoint_url}`);
    lines.push(`错误：${res.error ?? '未知错误'}`);
  }
  box.replaceChildren(...lines.map((line) => element('div', line)));
}

function populateDecisionEngineSelects() {
  for (const selId of ['cfg-home-decision', 'cfg-away-decision', 'cfg-referee-decision']) {
    const sel = $(selId);
    const prev = sel.value;
    const opts = [new Option('内置代码引擎', '')];
    for (const m of state.models) {
      opts.push(new Option(`[${PROTOCOL_LABELS[m.protocol] ?? m.protocol}] ${m.name} (${m.model_id})`, m.id));
    }
    sel.replaceChildren(...opts);
    if (state.models.some((m) => m.id === prev)) sel.value = prev;
  }
}

function renderModelsList() {
  const container = $('models-list');
  populateDecisionEngineSelects();
  if (!state.models.length) {
    container.replaceChildren(element('div', '暂未配置外部模型，当前所有决策由内置代码引擎执行。', 'empty-hint'));
    return;
  }
  const nodes = state.models.map((m) => {
    const btnEdit = element('button', '编辑', 'btn-secondary');
    btnEdit.type = 'button';
    btnEdit.onclick = () => fillModelForm(m);

    const btnTest = element('button', '测试', 'btn-accent');
    btnTest.type = 'button';
    btnTest.onclick = async () => {
      setNotice(`正在测试模型「${m.name}」...`);
      try {
        const res = await apiJson(`/api/v1/models/${encodeURIComponent(m.id)}/test`, { body: {} });
        renderModelTestResult(res);
        setNotice(res.ok ? `模型「${m.name}」测试通过（${res.latency_ms} ms）。` : `模型「${m.name}」测试失败。`, !res.ok);
      } catch (err) {
        setNotice(`模型测试请求失败：${err.message}`, true);
      }
    };

    const btnDel = element('button', '删除', 'btn-danger');
    btnDel.type = 'button';
    btnDel.onclick = async () => {
      if (!window.confirm(`确认删除模型配置「${m.name}」？`)) return;
      try {
        await apiJson(`/api/v1/models/${encodeURIComponent(m.id)}`, { method: 'DELETE' });
        if ($('mdl-id').value === m.id) resetModelForm();
        await refreshModels();
        setNotice(`已删除模型「${m.name}」。`);
      } catch (err) {
        setNotice(`删除模型失败：${err.message}`, true);
      }
    };

    return element('div', [
      element('div', [
        element('strong', m.name),
        element('span', PROTOCOL_LABELS[m.protocol] ?? m.protocol, 'model-proto-badge'),
      ], 'model-item-head'),
      element('div', [
        element('span', `${m.model_id} · ${m.base_url} ·`),
        element('span', `Key: ${m.api_key_masked || '无'}`, 'model-key'),
      ], 'model-item-meta'),
      element('div', [btnEdit, btnTest, btnDel], 'model-item-actions'),
    ], 'model-item');
  });
  container.replaceChildren(...nodes);
}

async function refreshModels() {
  if (!$('models-list')) return;
  const data = await apiJson('/api/v1/models');
  state.models = data.models ?? [];
  renderModelsList();
}

function renderDecisionsList() {
  const list = state.decisions ?? [];
  const roleFilter = state.decisionRoleFilter ?? 'all';
  const filtered = roleFilter === 'all' ? list : list.filter((r) => decisionRole(r.kind) === roleFilter);
  let modelCount = 0;
  let fallbackCount = 0;
  for (const r of filtered) {
    const src = r.source?.kind ?? '';
    if (src === 'model') modelCount += 1;
    else if (src === 'model_fallback') fallbackCount += 1;
  }
  const roleNote = roleFilter === 'all' ? '' : ` · 当前筛选 ${filtered.length}/${list.length} 条`;
  $('decisions-summary').textContent = `共 ${filtered.length} 条决策（模型直出 ${modelCount} · 回退代码 ${fallbackCount} · 代码引擎 ${filtered.length - modelCount - fallbackCount}${roleNote}）`;
  if (!filtered.length) {
    $('decisions-list').replaceChildren(
      element('div', list.length ? '当前角色筛选条件下暂无决策记录。' : '本场对局暂无已记录的统一决策轨迹。', 'empty-hint'),
    );
    return;
  }
  const recent = filtered.slice(-120).reverse();
  const table = document.createElement('table');
  table.className = 'decisions-table';
  const thead = element('thead', [
    element('tr', ['帧号', '球队', '决策域', '节拍', '来源', '选定动作', '耗时/置信度', '说明'].map((h) => element('th', h))),
  ]);
  const tbody = element('tbody', recent.map((rec) => {
    const src = rec.source?.kind ?? 'code';
    const srcClass = src === 'model' ? 'model' : src === 'model_fallback' ? 'fallback' : 'code';
    const srcLabel = src === 'model' ? '模型' : src === 'model_fallback' ? '回退' : '代码';
    const teamLabel = rec.kind === 'referee_call' ? '裁判' : (rec.side === 'home' ? '主队' : '客队');
    const kindLabel = DECISION_KIND_ZH[rec.kind] ?? rec.kind;
    const cadenceLabel = rec.cadence_ticks != null ? `${rec.cadence_ticks} 拍` : '—';
    const latency = rec.source?.latency_ms ?? 0;
    const meta = `${latency}ms${rec.confidence != null ? ` / ${(rec.confidence * 100).toFixed(0)}%` : ''}`;
    const detail = rec.rationale
      ?? (rec.source?.reason ? `回退原因：${rec.source.reason}` : null)
      ?? (rec.source?.model_id ? `${rec.source.protocol ?? ''}:${rec.source.model_id}` : (rec.source?.engine ?? ''));
    const tick = Number(rec.tick ?? 0);
    const row = element('tr', [
      element('td', String(tick)),
      element('td', teamLabel),
      element('td', kindLabel),
      element('td', cadenceLabel),
      element('td', [element('span', srcLabel, `src-badge ${srcClass}`)]),
      element('td', rec.action_id ?? '—'),
      element('td', meta),
      element('td', detail),
    ], 'decision-row');
    row.title = `点击跳转到第 ${tick} 帧`;
    row.onclick = () => jumpToDecisionTick(tick);
    return row;
  }));
  table.append(thead, tbody);
  $('decisions-list').replaceChildren(table);
}

async function refreshDecisions() {
  if (!state.sim) {
    state.decisions = [];
    $('decisions-summary').textContent = '请先选择或启动一场对局。';
    $('decisions-list').replaceChildren(element('div', '暂无决策记录。', 'empty-hint'));
    return;
  }
  const data = await apiJson(`${simPath()}/decisions`);
  state.decisions = data.decisions ?? [];
  renderDecisionsList();
}

if ($('mdl-protocol')) $('mdl-protocol').onchange = updateProtocolPlaceholders;
if ($('btn-reset-model')) $('btn-reset-model').onclick = () => {
  resetModelForm();
  $('model-test-result').classList.add('hidden');
};
if ($('btn-refresh-models')) $('btn-refresh-models').onclick = () => void refreshModels().catch((e) => setNotice(`刷新模型列表失败：${e.message}`, true));
if ($('btn-refresh-decisions')) $('btn-refresh-decisions').onclick = () => void refreshDecisions().catch((e) => setNotice(`刷新决策日志失败：${e.message}`, true));
if ($('decisions-role-filter')) $('decisions-role-filter').onchange = (event) => {
  state.decisionRoleFilter = event.target.value;
  renderDecisionsList();
};
if ($('cfg-referee-decision')) $('cfg-referee-decision').onchange = (event) => {
  const refChk = document.querySelector('.cfg-dec-kind[value="referee_call"]');
  if (refChk && event.target.value) refChk.checked = true;
};

if ($('model-form')) $('model-form').onsubmit = async (event) => {
  event.preventDefault();
  const payload = readModelFormPayload();
  const isEdit = Boolean($('mdl-id').value.trim());
  try {
    if (isEdit) {
      await apiJson(`/api/v1/models/${encodeURIComponent(payload.id)}`, { method: 'PUT', body: payload });
    } else {
      await apiJson('/api/v1/models', { method: 'POST', body: payload });
    }
    await refreshModels();
    resetModelForm();
    setNotice(`模型配置「${payload.name}」已保存。`);
  } catch (err) {
    setNotice(`保存模型配置失败：${err.message}`, true);
  }
};

if ($('btn-test-model')) $('btn-test-model').onclick = async () => {
  const payload = readModelFormPayload();
  if (!payload.base_url || !payload.model_id) {
    setNotice('请先填写 Base URL 和 Model ID 后再测试模型。', true);
    return;
  }
  if (!payload.name) payload.name = payload.model_id;
  setNotice('正在向模型发送标准篮球决策测试请求...');
  try {
    const res = await apiJson('/api/v1/models/test', { body: payload });
    renderModelTestResult(res);
    setNotice(res.ok ? `模型连通性与结构化决策测试通过（${res.latency_ms} ms）。` : `模型测试失败：${res.error ?? ''}`, !res.ok);
  } catch (err) {
    setNotice(`模型测试请求失败：${err.message}`, true);
  }
};

function showPanel(panel) {
  openMobilePanel(panel);
  if (panel === 'diag') void refreshHealth().catch((error) => setNotice(`读取系统状态失败：${error.message}`, true));
  if (panel === 'sims') void refreshSimList();
  if (panel === 'models') void refreshModels().catch((error) => setNotice(`读取模型配置失败：${error.message}`, true));
  if (panel === 'decisions') void refreshDecisions().catch((error) => setNotice(`读取决策日志失败：${error.message}`, true));
}
function setDrawerTab(tabKey) {
  for (const btn of document.querySelectorAll('.drawer-tab')) {
    const active = btn.dataset.drawerTab === tabKey;
    btn.classList.toggle('active', active);
    btn.setAttribute('aria-selected', String(active));
  }
  for (const pane of document.querySelectorAll('.drawer-pane')) {
    pane.classList.toggle('active', pane.dataset.drawerPane === tabKey);
  }
  if (tabKey === 'advanced') void refreshModels().catch(() => {});
  if (tabKey === 'match') void refreshSimList();
}
for (const btn of document.querySelectorAll('.drawer-tab')) {
  btn.addEventListener('click', () => setDrawerTab(btn.dataset.drawerTab));
}

function setFocusMode(enabled) {
  document.body.classList.toggle('focus-mode', enabled);
  const btn = $('btn-focus-mode');
  if (btn) {
    btn.classList.toggle('active', enabled);
    btn.setAttribute('aria-pressed', String(enabled));
  }
  requestAnimationFrame(drawCurrent);
}
$('btn-focus-mode')?.addEventListener('click', () => {
  setFocusMode(!document.body.classList.contains('focus-mode'));
});

function jumpToFrameIndex(targetIdx) {
  if (!state.frames.length) return;
  const clamped = Math.max(0, Math.min(state.frames.length - 1, Math.floor(targetIdx)));
  state.liveFollow = false;
  state.paused = true;
  state.buffering = false;
  drawAt(clamped);
  updateControls();
}

$('btn-step-prev')?.addEventListener('click', () => jumpToFrameIndex(Math.floor(state.playhead) - 1));
$('btn-step-next')?.addEventListener('click', () => jumpToFrameIndex(Math.floor(state.playhead) + 1));
$('btn-poss-prev')?.addEventListener('click', () => jumpToFrameIndex(findPrevPossessionIndex(state.frames, state.playhead)));
$('btn-poss-next')?.addEventListener('click', () => jumpToFrameIndex(findNextPossessionIndex(state.frames, state.playhead)));

bindWatchShortcuts({
  togglePlay: () => {
    if (!$('btn-play-pause')?.disabled) togglePlayback();
  },
  stepFrame: (delta) => jumpToFrameIndex(Math.floor(state.playhead) + delta),
  prevPossession: () => jumpToFrameIndex(findPrevPossessionIndex(state.frames, state.playhead)),
  nextPossession: () => jumpToFrameIndex(findNextPossessionIndex(state.frames, state.playhead)),
  setSpeed: (speed) => {
    state.replaySpeed = speed;
    if ($('replay-speed')) $('replay-speed').value = String(speed);
    syncSpeedPills();
    updateControls();
  },
  toggleFocus: () => setFocusMode(!document.body.classList.contains('focus-mode')),
  toggleOverlays: () => $('btn-tactical-overlays')?.click(),
});

for (const button of document.querySelectorAll('.mnav-btn')) {
  button.onclick = () => {
    const k = button.dataset.panel;
    if (k === 'launch' || k === 'sims') setDrawerTab('match');
    else if (k === 'coach') setDrawerTab('tactics');
    else if (k === 'models') setDrawerTab('advanced');
    showPanel(k);
  };
}
for (const button of document.querySelectorAll('.tab')) button.onclick = () => showPanel(button.dataset.tab.slice(4));

for (const evtName of ['wheel', 'pointerdown', 'touchstart']) {
  $('pbp-list')?.addEventListener(evtName, () => {
    state.pbpUserScrolledUntilMs = performance.now() + PBP_SCROLL_HOLD_MS;
  }, { passive: true });
}
const courtResizeObserver = new ResizeObserver(drawCurrent);
courtResizeObserver.observe(canvas);
if (canvas3d) courtResizeObserver.observe(canvas3d);
openMobilePanel('launch');
updateControls();
requestAnimationFrame(stepRaf);
try {
  state.auth = await acquireToken('home');
  await loadCatalog();
  updateProtocolPlaceholders();
  void refreshModels().catch(() => {});
  setConnStatus('就绪');
  void refreshSimList();
} catch (error) {
  setConnStatus('初始化失败');
  setNotice(`页面初始化失败：${error.message}`, true);
}
updateControls();


// ---- M2: Five-Stage Player Causal Diagnosis Controller ----
function currentDisplayTick() {
  if (state.frames.length) {
    const idx = Math.max(0, Math.min(state.frames.length - 1, Math.floor(state.playhead)));
    return state.frames[idx]?.tick ?? 1;
  }
  return state.previewFrame?.tick ?? 1;
}

function setPlayerDiagStatus(text, isError = false) {
  const el = $('player-diag-status');
  if (!el) return;
  el.textContent = text || '';
  el.classList.toggle('error', Boolean(isError));
  el.hidden = !text;
}

function renderPlayerDiagBody(record) {
  const body = $('player-diag-body');
  if (!body) return;
  body.replaceChildren();
  const stages = formatDiagnoseStages(record);
  for (const stage of stages) {
    const sec = document.createElement('div');
    sec.className = 'diag-stage';
    const head = document.createElement('div');
    head.className = 'diag-stage-title';
    const titleSpan = document.createElement('span');
    titleSpan.textContent = stage.title;
    const tagSpan = document.createElement('span');
    tagSpan.className = `diag-stage-tag${stage.tagKind && stage.tagKind !== 'info' ? ` ${stage.tagKind}` : ''}`;
    tagSpan.textContent = stage.tag;
    head.append(titleSpan, tagSpan);
    sec.appendChild(head);

    if (Array.isArray(stage.candidates)) {
      const list = document.createElement('div');
      list.className = 'diag-cand-list';
      if (!stage.candidates.length) {
        const empty = document.createElement('div');
        empty.className = 'diag-cand-sub';
        empty.textContent = '冷却期跳过重新评估（保持当前意图）';
        list.appendChild(empty);
      } else {
        for (const cand of stage.candidates) {
          const row = document.createElement('div');
          row.className = `diag-cand-row${cand.action === stage.chosenAction ? ' chosen' : ''}`;
          const left = document.createElement('div');
          const act = document.createElement('div');
          act.className = 'diag-cand-action';
          act.textContent = cand.action + (cand.target_slot != null ? ` → 槽位 ${cand.target_slot}` : '');
          const sub = document.createElement('div');
          sub.className = 'diag-cand-sub';
          const ev = Number.isFinite(cand.expected_value) ? cand.expected_value.toFixed(2) : '0.00';
          const sp = Number.isFinite(cand.spacing_value) ? cand.spacing_value.toFixed(2) : '0.00';
          const rk = Number.isFinite(cand.risk_cost) ? cand.risk_cost.toFixed(2) : '0.00';
          sub.textContent = `EPV ${ev} · 空间 ${sp} · 风险 -${rk}`;
          left.append(act, sub);
          const sc = document.createElement('div');
          sc.className = 'diag-cand-score';
          sc.textContent = Number.isFinite(cand.score) ? cand.score.toFixed(3) : '—';
          row.append(left, sc);
          list.appendChild(row);
        }
      }
      sec.appendChild(list);
    } else if (Array.isArray(stage.items)) {
      const grid = document.createElement('div');
      grid.className = 'diag-kv-grid';
      for (const [k, v] of stage.items) {
        const kv = document.createElement('div');
        kv.className = 'diag-kv';
        const ks = document.createElement('span');
        ks.textContent = k;
        const vs = document.createElement('span');
        vs.textContent = String(v);
        kv.append(ks, vs);
        grid.appendChild(kv);
      }
      sec.appendChild(grid);
    }
    body.appendChild(sec);
  }
}

function closePlayerDiagnosis() {
  clearTimeout(state.playerDiag.timer);
  state.playerDiag.timer = null;
  state.playerDiag.abort?.abort();
  state.playerDiag.abort = null;
  state.playerDiag.slot = null;
  state.playerDiag.info = null;
  renderer.setSelectedSlot(null);
  const panel = $('player-diag-panel');
  if (panel) {
    panel.hidden = true;
    delete panel.dataset.diagActive;
  }
  state.lastDrawnIdx = -1;
  drawCurrent();
}

function schedulePlayerDiagnosisRefresh(tickOverride = null) {
  if (state.playerDiag.slot === null) return;
  clearTimeout(state.playerDiag.timer);
  state.playerDiag.timer = setTimeout(() => {
    state.playerDiag.timer = null;
    if (state.playerDiag.slot !== null) {
      void fetchPlayerDiagnosis(state.playerDiag.slot, state.playerDiag.info, tickOverride);
    }
  }, 180);
}

async function fetchPlayerDiagnosis(slot, info = null, tickOverride = null) {
  const panel = $('player-diag-panel');
  const badge = $('player-diag-badge');
  const title = $('player-diag-title');
  const meta = $('player-diag-meta');
  const body = $('player-diag-body');
  if (!panel) return;

  const shouldScrollDiag = panel.hidden || state.playerDiag.slot !== slot;
  state.playerDiag.slot = slot;
  if (info) state.playerDiag.info = info;
  const cachedInfo = info || state.playerDiag.info || renderer.lastPlayerGeom.find((g) => g.slot === slot);
  renderer.setSelectedSlot(slot);
  state.lastDrawnIdx = -1;
  drawCurrent();

  panel.hidden = false;
  panel.dataset.diagActive = 'true';
  if (document.body.classList.contains('focus-mode')) {
    setFocusMode(false);
  }
  if (document.body.classList.contains('inspector-collapsed')) {
    setInspectorCollapsed(false);
  }
  setDrawerTab('diag');
  if (shouldScrollDiag && tickOverride === null && window.matchMedia('(max-width: 1024px)').matches) {
    panel.scrollIntoView({ behavior: 'smooth', block: 'nearest' });
  }

  const isAway = slot >= 5;
  const tick = Math.max(1, Number(tickOverride ?? currentDisplayTick()) || 1);
  state.playerDiag.lastTick = tick;
  if (badge) {
    badge.textContent = cachedInfo?.jersey ? `#${cachedInfo.jersey}` : `S${slot}`;
    badge.classList.toggle('away', isAway);
  }
  if (title) {
    const teamLabel = isAway ? '客队' : '主队';
    title.textContent = `${cachedInfo?.name || `槽位 ${slot}`} · 五段式诊断`;
    if (meta) meta.textContent = `${teamLabel} · 槽位 ${slot} · 第 ${tick} 帧`;
  }

  if (!state.sim?.sim_id) {
    if (body) body.replaceChildren();
    setPlayerDiagStatus('仅在线仿真支持实时 5 段式诊断', false);
    return;
  }

  state.playerDiag.abort?.abort();
  const ctrl = new AbortController();
  state.playerDiag.abort = ctrl;
  setPlayerDiagStatus(`正在从 HCKP 检查点恢复并诊断第 ${tick} 帧…`, false);

  try {
    const data = await apiJson(
      `${simPath()}/diagnose?tick=${encodeURIComponent(tick)}&slot=${encodeURIComponent(slot)}&window=1`,
      { signal: ctrl.signal },
    );
    if (ctrl.signal.aborted) return;
    const rec = Array.isArray(data.records) && data.records.length ? data.records[0] : null;
    if (!rec) {
      if (body) body.replaceChildren();
      setPlayerDiagStatus(`第 ${tick} 帧未捕获到槽位 ${slot} 的活球决策记录（可能处于死球/暂停阶段）。`, false);
      return;
    }
    if (title && rec.player_name) {
      title.textContent = `${rec.player_name} · 五段式诊断`;
    }
    if (meta) {
      const teamLabel = rec.team_side === 1 ? '客队' : '主队';
      meta.textContent = `${teamLabel} · 槽位 ${rec.player_slot} · 第 ${rec.tick} 帧 · 回合 #${rec.possession_id}`;
    }
    setPlayerDiagStatus('', false);
    renderPlayerDiagBody(rec);
  } catch (error) {
    if (ctrl.signal.aborted || error?.name === 'AbortError') return;
    if (body) body.replaceChildren();
    if (error?.status === 403 || error?.code === 'DiagnoseForbiddenBeforeMatchEnd') {
      setPlayerDiagStatus('对局尚未结束：非管理员角色需等待比赛完成后再触发按需 5 段式诊断。', true);
    } else {
      setPlayerDiagStatus(`诊断失败：${error?.message || '未知错误'}`, true);
    }
  }
}

canvas?.addEventListener('click', (event) => {
  if (!$('player-diag-panel')) return;
  const hit = renderer.hitTestPlayer(event.clientX, event.clientY);
  if (hit) {
    void fetchPlayerDiagnosis(hit.slot, hit);
  }
});

$('btn-player-diag-refresh')?.addEventListener('click', () => {
  if (state.playerDiag.slot !== null) {
    void fetchPlayerDiagnosis(state.playerDiag.slot, state.playerDiag.info);
  }
});

$('btn-player-diag-close')?.addEventListener('click', closePlayerDiagnosis);

// ---- Court-First Simplification & Config-Driven Tactical Board ----


function getActiveBranchForAction(action) {
  const branches = enumerateActionBranches(action);
  if (!branches.length) return null;
  const idx = Math.max(0, Math.min(pbSelectedBranchIdx, branches.length - 1));
  return branches[idx];
}

function renderPlaybookSummary(action, spacing, activeBranch = null) {
  const host = $('playbook-summary');
  if (!host) return;
  if (!action) {
    host.replaceChildren();
    return;
  }
  if (!Array.isArray(action.steps) || !Array.isArray(spacing?.anchors)) {
    host.replaceChildren(element('div', '当前运行的 hoops-server 尚未包含战术步骤与空间锚点接口，请重新编译并重启 hoops-server 后刷新页面。', 'empty-hint'));
    return;
  }
  const branch = activeBranch || getActiveBranchForAction(action);
  const pathIndices = branch?.stepIndices ?? action.steps.map((_, i) => i);
  const stepColors = ['#fbbf24', '#38bdf8', '#34d399'];
  const grid = element('div', [], 'pb-steps-grid');
  for (let i = 0; i < pathIndices.length; i++) {
    const rawIdx = pathIndices[i];
    const step = action.steps[rawIdx];
    if (!step) continue;
    const card = element('div', [], 'pb-step-card');
    card.style.setProperty('--step-color', stepColors[i % stepColors.length]);
    const isCounterStep = branch?.when && i === (branch.branchFromStep ?? 0) + 1;
    const titleLabel = isCounterStep
      ? `第 ${i + 1} 步 · ⚡ ${branch.label}`
      : `第 ${i + 1} 步`;
    const head = element('div', [
      element('span', titleLabel, 'pb-step-title'),
      element('span', `推进条件：${describeAdvanceCond(step.advance_on)}`, 'pb-step-cond'),
    ], 'pb-step-head');
    card.append(head);
    for (const prim of step.primitives ?? []) {
      card.append(element('p', describePrimitive(prim), 'pb-step-desc'));
    }
    if ((step.branches ?? []).length > 0) {
      const brLabels = step.branches.map((b) => BRANCH_LABELS_ZH[b.when] || b.when).join(' / ');
      card.append(element('p', `阅读分支：${brLabels}`, 'pb-step-branches-note'));
    }
    grid.append(card);
  }

  const legend = element('div', [], 'pb-legend');
  const legendItems = [
    ['solid', '实线曲线：无球跑位 / 掩护上提 / 顺下'],
    ['dribble', '波浪曲线：持球运球 / 绕掩护突破'],
    ['dashed', '白色虚线：传球路线 · 彩色虚线：备选分支'],
    ['spacing', '灰蓝虚线：弱侧 5 人空间联动（拉开/补位）'],
  ];
  for (const [cls, text] of legendItems) {
    const item = element('span', [
      element('span', '', `pb-legend-swatch ${cls}`),
      document.createTextNode(text),
    ], 'pb-legend-item');
    legend.append(item);
  }
  const metaText = `起手剩余进攻时间 ≥ ${((action.min_shot_clock_ds ?? 0) / 10).toFixed(1)}s · 阵型：${SPACING_LABELS_ZH[spacing?.spacing_id] || spacing?.spacing_id || '—'}`;
  legend.append(element('span', metaText, 'pb-legend-item'));

  host.replaceChildren(grid, legend);
}

function rebuildPlaybookBranchPills(action) {
  const host = $('pb-branch-pills');
  if (!host) return;
  const branches = enumerateActionBranches(action);
  pbSelectedBranchIdx = 0;
  if (branches.length <= 1) {
    host.hidden = true;
    host.replaceChildren();
    return;
  }
  host.hidden = false;
  host.replaceChildren(...branches.map((br, idx) => {
    const btn = element('button', idx === 0 ? br.label : `⚡ ${br.label}`, `pb-branch-btn${idx === pbSelectedBranchIdx ? ' active' : ''}`);
    btn.type = 'button';
    btn.dataset.branchIdx = String(idx);
    btn.setAttribute('aria-pressed', idx === pbSelectedBranchIdx ? 'true' : 'false');
    btn.addEventListener('click', () => {
      pbSelectedBranchIdx = idx;
      for (const b of host.querySelectorAll('.pb-branch-btn')) {
        const act = Number(b.dataset.branchIdx) === pbSelectedBranchIdx;
        b.classList.toggle('active', act);
        b.setAttribute('aria-pressed', act ? 'true' : 'false');
      }
      rebuildPlaybookStepPills(action, br);
      syncPlaybookBoard({ autoSpacing: false });
    });
    return btn;
  }));
}

function rebuildPlaybookStepPills(action, activeBranch = null) {
  const host = $('pb-step-pills');
  if (!host) return;
  const branch = activeBranch || getActiveBranchForAction(action);
  const stepCount = branch?.stepIndices?.length ?? (action?.steps?.length ?? 0);
  const opts = [['all', '全部步骤']];
  for (let i = 0; i < stepCount; i++) {
    opts.push([String(i), `第 ${i + 1} 步`]);
  }
  pbSelectedStep = 'all';
  host.replaceChildren(...opts.map(([val, label]) => {
    const btn = element('button', label, `pb-step-btn${val === pbSelectedStep ? ' active' : ''}`);
    btn.type = 'button';
    btn.dataset.step = val;
    btn.setAttribute('aria-pressed', val === pbSelectedStep ? 'true' : 'false');
    btn.addEventListener('click', () => {
      pbSelectedStep = val;
      for (const b of host.querySelectorAll('.pb-step-btn')) {
        const act = b.dataset.step === pbSelectedStep;
        b.classList.toggle('active', act);
        b.setAttribute('aria-pressed', act ? 'true' : 'false');
      }
      playbookBoard?.setStepFilter(pbSelectedStep === 'all' ? 'all' : Number(pbSelectedStep));
    });
    return btn;
  }));
}

function syncPlaybookBoard({ autoSpacing = false } = {}) {
  if (!playbookBoard || !state.catalog) return;
  const actionId = $('pb-action-select')?.value;
  const action = state.catalog.actions.find((a) => a.action_id === actionId) || state.catalog.actions[0];
  if (!action) return;

  let spacing;
  if (autoSpacing) {
    spacing = recommendSpacingForAction(action, state.catalog.spacings);
    if (spacing && $('pb-spacing-select')) {
      $('pb-spacing-select').value = spacing.spacing_id;
    }
  } else {
    const spacingId = $('pb-spacing-select')?.value;
    spacing = state.catalog.spacings.find((s) => s.spacing_id === spacingId) || state.catalog.spacings[0];
  }
  const activeRule = state.sim?.rule_id || $('cfg-rule')?.value || 'nba';
  const activeBranch = getActiveBranchForAction(action);
  playbookBoard.setRule(activeRule);
  playbookBoard.setStepFilter(pbSelectedStep === 'all' ? 'all' : Number(pbSelectedStep));
  playbookBoard.setDiagram(action, spacing, {
    autoView: autoSpacing,
    branchIndices: activeBranch?.stepIndices ?? null,
  });
  const halfBtn = $('pb-halfcourt-btn');
  if (halfBtn) {
    halfBtn.classList.toggle('active', playbookBoard.halfCourt);
    halfBtn.setAttribute('aria-pressed', String(playbookBoard.halfCourt));
    halfBtn.textContent = playbookBoard.halfCourt ? '半场放大' : '全场视图';
  }
  renderPlaybookSummary(action, spacing, activeBranch);
}

function initPlaybookBoard(catalog) {
  const actSel = $('pb-action-select');
  const spSel = $('pb-spacing-select');
  if (!actSel || !spSel || !catalog) return;
  populate(actSel, catalog.actions.map((a) => [a.action_id, a.action_id]), ACTION_NAMES_ZH);
  populate(spSel, catalog.spacings.map((s) => [s.spacing_id, s.spacing_id]), SPACING_LABELS_ZH);
  if (catalog.actions.some((a) => a.action_id === 'high_pnr')) {
    actSel.value = 'high_pnr';
  }
  const firstAction = catalog.actions.find((a) => a.action_id === actSel.value) || catalog.actions[0];
  rebuildPlaybookBranchPills(firstAction);
  rebuildPlaybookStepPills(firstAction);
  syncPlaybookBoard({ autoSpacing: true });
}

function setStageMode(mode) {
  activeStageMode = mode === 'playbook' ? 'playbook' : 'match';
  const isPlaybook = activeStageMode === 'playbook';
  document.body.classList.toggle('playbook-active', isPlaybook);
  for (const btn of document.querySelectorAll('.stage-mode-btn')) {
    const act = btn.dataset.stageMode === activeStageMode;
    btn.classList.toggle('active', act);
    btn.setAttribute('aria-selected', act ? 'true' : 'false');
  }
  if ($('playbook-toolbar')) $('playbook-toolbar').hidden = !isPlaybook;
  if ($('playbook-workspace')) $('playbook-workspace').hidden = !isPlaybook;
  if (isPlaybook) {
    canvas?.classList.add('hidden');
    canvas3d?.classList.add('hidden');
    requestAnimationFrame(() => syncPlaybookBoard({ autoSpacing: false }));
  } else {
    if (playbookBoard?.animating) {
      playbookBoard.setAnimating(false);
      const animBtn = $('pb-animate-btn');
      if (animBtn) {
        animBtn.setAttribute('aria-pressed', 'false');
        animBtn.textContent = '▶ 动态演示';
      }
    }
    if (activeViewMode !== 'tactical2d' && viewer3d) {
      canvas3d?.classList.remove('hidden');
      canvas?.classList.add('hidden');
    } else {
      canvas?.classList.remove('hidden');
      canvas3d?.classList.add('hidden');
    }
    requestAnimationFrame(drawCurrent);
  }
}

document.querySelectorAll('.stage-mode-btn').forEach((btn) => {
  btn.addEventListener('click', () => setStageMode(btn.dataset.stageMode));
});

$('pb-action-select')?.addEventListener('change', () => {
  const action = state.catalog?.actions.find((a) => a.action_id === $('pb-action-select').value);
  const defSel = $('pb-defense-select');
  if (defSel && action && defSel.value !== 'off') {
    const nextDef = (action.action_id || '').includes('zone') ? 'zone' : 'man';
    defSel.value = nextDef;
    playbookBoard?.setDefenseMode(nextDef);
  }
  rebuildPlaybookBranchPills(action);
  rebuildPlaybookStepPills(action);
  syncPlaybookBoard({ autoSpacing: true });
});

$('pb-spacing-select')?.addEventListener('change', () => {
  syncPlaybookBoard({ autoSpacing: false });
});

$('pb-defense-select')?.addEventListener('change', () => {
  playbookBoard?.setDefenseMode($('pb-defense-select').value);
});

$('pb-halfcourt-btn')?.addEventListener('click', () => {
  if (!playbookBoard) return;
  const next = !playbookBoard.halfCourt;
  playbookBoard.setHalfCourt(next);
  const btn = $('pb-halfcourt-btn');
  if (btn) {
    btn.classList.toggle('active', next);
    btn.setAttribute('aria-pressed', String(next));
    btn.textContent = next ? '半场放大' : '全场视图';
  }
});

$('pb-animate-btn')?.addEventListener('click', () => {
  if (!playbookBoard) return;
  const next = !playbookBoard.animating;
  playbookBoard.setAnimating(next);
  const btn = $('pb-animate-btn');
  if (btn) {
    btn.setAttribute('aria-pressed', String(next));
    btn.textContent = next ? '⏸ 停止演示' : '▶ 动态演示';
  }
});

$('btn-quick-launch')?.addEventListener('click', () => {
  const form = $('launch-form');
  if (form) {
    if (activeStageMode !== 'match') setStageMode('match');
    form.requestSubmit();
  }
});

$('btn-data-toggle')?.addEventListener('click', () => {
  const collapsed = document.body.classList.toggle('data-collapsed');
  const btn = $('btn-data-toggle');
  const caret = $('data-toggle-caret');
  if (btn) btn.setAttribute('aria-expanded', String(!collapsed));
  if (caret) caret.textContent = collapsed ? '展开 ▾' : '收起 ▴';
  requestAnimationFrame(() => {
    if (activeStageMode === 'playbook') playbookBoard?.render();
    else drawCurrent();
  });
});

window.addEventListener('resize', () => {
  if (activeStageMode === 'playbook') playbookBoard?.render();
});

function renderLiveChainPanel(frame, debug) {
  const body = $('live-chain-body');
  const titleEl = $('live-chain-title');
  const badgeEl = $('live-chain-badge');
  if (!body || !titleEl) return;

  if (!frame || !state.catalog) {
    if (state.lastChainRenderKey !== 'empty') {
      state.lastChainRenderKey = 'empty';
      titleEl.textContent = '等待开球…';
      if (badgeEl) badgeEl.hidden = true;
      body.replaceChildren(element('div', '开赛后将随实时推演或录像回放同步展示当前回合战术各环节通顺/阻塞状态。', 'empty-hint'));
    }
    return;
  }

  const possessionSide = frame.possession_side === 0 || frame.possession_side === 1 ? frame.possession_side : null;
  let fallbackPlayId = null;
  if (debug && debug.active_play_idx !== undefined && debug.active_play_idx !== 0xffff && Array.isArray(state.header?.play_dict)) {
    const entry = state.header.play_dict.find(([id]) => id === debug.active_play_idx);
    if (entry) fallbackPlayId = entry[1];
  }

  const snap = resolveLiveChainSnapshot(state.chainEvents, frame.tick, state.catalog, {
    fallbackPlayId,
    possessionSide,
  });
  const latest = snap.latestEvent;
  const key = latest
    ? `${snap.possessionId}:${snap.side}:${latest.action_id}:${latest.step_idx}:${latest.status}:${latest.block_reason}:${latest.tick}:${state.chainEvents.length}`
    : `fallback:${snap.action?.action_id || 'none'}:${possessionSide ?? -1}`;
  if (state.lastChainRenderKey === key) return;
  state.lastChainRenderKey = key;

  const sideLabel = snap.side === 0 ? '主队' : snap.side === 1 ? '客队' : '';
  if (!snap.action) {
    titleEl.textContent = `${sideLabel ? `${sideLabel} · ` : ''}自由进攻 / 转换中`;
    if (badgeEl) badgeEl.hidden = true;
    body.replaceChildren(element('div', '当前回合未触发固定战术起手，进入自由阅读或转换进攻。', 'empty-hint'));
    return;
  }

  const playZh = ACTION_NAMES_ZH[snap.action.action_id] || snap.action.action_id;
  titleEl.textContent = `${sideLabel ? `${sideLabel} · ` : ''}${playZh}${snap.possessionId != null ? ` · 第 ${snap.possessionId} 回合` : ''}`;

  const slotLabelFn = (slot) => {
    const p = frame.players?.[slot];
    if (!p || p.roster_idx >= 30) return `#${slot}`;
    const jersey = state.header?.roster_jerseys?.[p.roster_idx];
    const rawName = state.header?.roster_names?.[p.roster_idx];
    const shortName = rawName ? displayPlayerName(rawName).split(' ').pop() : '';
    return jersey != null ? `#${jersey}${shortName ? ` ${shortName}` : ''}` : (shortName || `#${slot}`);
  };

  if (badgeEl) {
    if (latest) {
      badgeEl.hidden = false;
      if (latest.status === 'active') {
        badgeEl.className = 'live-chain-badge active';
        badgeEl.textContent = `● 第 ${latest.step_idx + 1} 环执行中`;
      } else if (latest.status === 'succeeded') {
        badgeEl.className = 'live-chain-badge succeeded';
        badgeEl.textContent = `✓ 第 ${latest.step_idx + 1} 环通顺`;
      } else if (latest.status === 'branched') {
        const cue = latest.block_reason && latest.block_reason !== 'none'
          ? `：${BLOCK_REASON_ZH[latest.block_reason] || latest.block_reason}`
          : '';
        badgeEl.className = 'live-chain-badge branched';
        badgeEl.textContent = `↪ 第 ${latest.step_idx + 1} 环读防变招${cue}`;
      } else if (latest.status === 'blocked') {
        const reason = BLOCK_REASON_ZH[latest.block_reason] || latest.block_reason || '受阻';
        const who = latest.blocker_slot != null && latest.blocker_slot < 10 ? ` (${slotLabelFn(latest.blocker_slot)})` : '';
        badgeEl.className = 'live-chain-badge blocked';
        badgeEl.textContent = `✕ 第 ${latest.step_idx + 1} 环受阻：${reason}${who}`;
      } else {
        badgeEl.hidden = true;
      }
    } else {
      badgeEl.hidden = true;
    }
  }

  renderActionChainGraph(body, snap.action, {
    funnelCard: snap.funnelCard,
    liveState: latest,
    stepStates: snap.stepStates,
    traversedEdges: snap.traversedEdges,
    slotLabelFn,
  });
}

$('btn-live-chain-toggle')?.addEventListener('click', () => {
  const body = $('live-chain-body');
  const btn = $('btn-live-chain-toggle');
  if (!body || !btn) return;
  const nextHidden = !body.hidden;
  body.hidden = nextHidden;
  btn.setAttribute('aria-expanded', String(!nextHidden));
  btn.textContent = nextHidden ? '展开 ▾' : '收起 ▴';
});

// Dynamically sync --topbar-h with actual rendered header height (eliminates hardcoded mobile drawer offsets)
(() => {
  const topbar = document.querySelector('.topbar');
  if (!topbar) return;
  const syncTopbarHeight = () => {
    const h = Math.ceil(topbar.getBoundingClientRect().height);
    if (h > 0) document.documentElement.style.setProperty('--topbar-h', `${h}px`);
  };
  syncTopbarHeight();
  if (typeof ResizeObserver !== 'undefined') {
    new ResizeObserver(syncTopbarHeight).observe(topbar);
  }
  window.addEventListener('resize', syncTopbarHeight, { passive: true });
})();
