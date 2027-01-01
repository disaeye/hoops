#!/usr/bin/env node
// Live response probe: N live matches, mixed-role WebSocket subscribers and the
// viewer's 1 Hz `/boxscore` polling against one hoops-server. Reports end-to-end
// inter-frame gaps, cross-client skew per tick, ordering completeness, sidecar
// isolation by role, boxscore latency and the server's CPU/RSS for the run.
//
//   node scripts/live_ws_probe.mjs [--server PATH] [--games 8] [--clients 4]
//        [--pace 5] [--seconds 8] [--out FILE] [--label NAME]
// Not a gate; it starts its own loopback server with a temporary data directory.
import { spawn, spawnSync } from 'node:child_process';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';
import { performance } from 'node:perf_hooks';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(__dirname, '..');
const { values } = parseArgs({
  options: {
    server: { type: 'string', default: path.join(root, process.env.CARGO_TARGET_DIR ?? 'target', 'release/hoops-server') },
    games: { type: 'string', default: '8' }, clients: { type: 'string', default: '4' },
    pace: { type: 'string', default: '5' }, seconds: { type: 'string', default: '8' },
    out: { type: 'string' }, label: { type: 'string', default: 'run' },
    // HOOPS_LIVE_TRACE=1 on the server: join its per-frame stage marks with client arrivals.
    trace: { type: 'boolean', default: false },
  },
});
const games = Number(values.games), clientsPerGame = Number(values.clients), pace = Number(values.pace), seconds = Number(values.seconds);
if (![games, clientsPerGame, pace, seconds].every((n) => Number.isInteger(n) && n > 0)) throw new Error('numeric options must be positive integers');

const hzResult = spawnSync('getconf', ['CLK_TCK'], { encoding: 'utf8' });
const hz = Number(hzResult.stdout.trim());
if (hzResult.status !== 0 || !Number.isFinite(hz) || hz <= 0) throw new Error('unable to determine Linux CLK_TCK');
const readCpu = async (pid) => {
  const fields = (await readFile(`/proc/${pid}/stat`, 'utf8')).split(')')[1].trim().split(/\s+/);
  return (Number(fields[11]) + Number(fields[12])) / hz;
};
const readMem = async (pid) => Object.fromEntries((await readFile(`/proc/${pid}/status`, 'utf8')).split('\n')
  .filter((s) => /^Vm(RSS|HWM):/.test(s)).map((s) => s.split(':').map((x) => x.trim())));

async function startServer(binary, dataDir, trace) {
  const child = spawn(binary, ['--bind', '127.0.0.1:0', '--data-dir', dataDir, '--configs-dir', path.join(root, 'configs'), '--viewer-dir', path.join(root, 'viewer')], { cwd: root, stdio: ['ignore', 'pipe', 'pipe'], env: trace ? { ...process.env, HOOPS_LIVE_TRACE: '1' } : process.env });
  let output = '';
  let pending = '';
  const marks = new Map(); // `${sim}:${tick}` -> server marks (ms)
  const parse = (chunk) => {
    pending += chunk;
    const lines = pending.split('\n'); pending = lines.pop();
    for (const line of lines) {
      if (!line.startsWith('{')) continue;
      try {
        const m = JSON.parse(line); const key = `${m.sim}:${m.tick}`;
        if (m.sent_us !== undefined) { if (!marks.has(key)) marks.set(key, { sent: [] }); marks.get(key).sent ??= []; marks.get(key).sent.push(m.sent_us / 1000); }
        else marks.set(key, { ...(marks.get(key) ?? {}), step: m.step_us / 1000, durable: m.durable_us / 1000, enqueue: m.enqueue_us / 1000 });
      } catch { /* not a trace line */ }
    }
  };
  child.stderr.setEncoding('utf8'); child.stderr.on('data', parse);
  const done = new Promise((resolve, reject) => { child.once('error', reject); child.once('close', (code, signal) => { parse('\n'); resolve({ code, signal }); }); });
  child.stdout.on('data', (bytes) => { output += bytes; });
  const deadline = Date.now() + 15_000;
  while (Date.now() < deadline) {
    const addr = output.match(/hoops-server listening on (http:\/\/127\.0\.0\.1:\d+)/)?.[1];
    if (addr) return { child, done, addr, marks };
    if (child.exitCode !== null) throw new Error(`server exited: ${output}`);
    await new Promise((resolve) => setTimeout(resolve, 20));
  }
  child.kill('SIGKILL');
  throw new Error('server did not listen');
}

const quantile = (sorted, q) => (sorted.length ? sorted[Math.min(sorted.length - 1, Math.floor(q * sorted.length))] : null);
const distribution = (values) => {
  const sorted = [...values].sort((a, b) => a - b);
  return { n: sorted.length, p50: quantile(sorted, 0.5), p95: quantile(sorted, 0.95), p99: quantile(sorted, 0.99), max: sorted.at(-1) ?? null };
};
const round = (value) => (value == null ? null : Math.round(value * 1000) / 1000);

const dataDir = await mkdtemp(path.join(tmpdir(), 'hoops-live-probe-'));
const server = await startServer(values.server, dataDir, values.trace);
const report = { label: values.label, games, clientsPerGame, pace, seconds, started: new Date().toISOString() };
try {
  const api = async (route, options) => {
    const response = await fetch(`${server.addr}/api/v1${route}`, { signal: AbortSignal.timeout(5000), ...options });
    const body = await response.json();
    if (!response.ok) throw new Error(`${route}: ${response.status} ${JSON.stringify(body).slice(0, 200)}`);
    return body;
  };
  const post = (body) => ({ method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body) });
  const token = async (role, sub) => (await api('/auth/demo-token', post({ role, sub }))).token;
  const roles = ['home', 'spectator', 'spectator', 'away', 'home', 'spectator', 'away', 'spectator'];
  const tokens = {};
  for (const role of new Set(['home', 'spectator', ...Array.from({ length: clientsPerGame }, (_, i) => roles[i % roles.length])])) {
    tokens[role] = await token(role, `probe-${role}`);
  }
  const sims = [];
  for (let i = 0; i < games; i++) {
    const body = await api('/simulations', { ...post({ mode: 'live', rule_id: 'nba', home_team_id: 'boston_five_out', away_team_id: 'mile_high_hub', seed: 100 + i, pace_multiplier: pace }), headers: { 'content-type': 'application/json', authorization: `Bearer ${tokens.home}` } });
    sims.push(body.sim_id);
  }
  // Subscribers request tick 0; phase A/B catch-up and initial delivery are not
  // live measurements and are excluded from the timed interval below.
  const sockets = [];
  const arrivals = new Map(); // `game:tick` -> arrival times of the game's subscribers
  const perClient = [];
  for (let g = 0; g < games; g++) {
    for (let c = 0; c < clientsPerGame; c++) {
      const role = roles[c % roles.length];
      const ws = new WebSocket(`ws://${server.addr.replace('http://', '')}/api/v1/ws/simulations/${sims[g]}?from_tick=0&token=${tokens[role]}`);
      ws.binaryType = 'arraybuffer';
      const stats = { game: g, client: c, role, frames: 0, composites: 0, compositeSides: new Set(), events: 0, text: 0, lastTick: -1, missing: 0, outOfOrder: 0, gaps: [], firstTick: null, closed: null, firstFrameAt: null };
      perClient.push(stats);
      sockets.push(new Promise((resolve) => {
        ws.addEventListener('open', () => resolve(stats));
        ws.addEventListener('error', () => resolve(stats));
        ws.addEventListener('close', (event) => { stats.closed = event.code; });
        ws.addEventListener('message', (event) => {
          const now = performance.now();
          const wall = performance.timeOrigin + now; // ms on the host's real-time clock, as the server trace
          if (typeof event.data === 'string') { stats.text += 1; return; }
          const bytes = new Uint8Array(event.data);
          if (bytes[0] === 0x02 || bytes[0] === 0x03) {
            const tick = new DataView(bytes.buffer, bytes.byteOffset + (bytes[0] === 0x03 ? 46 : 1), 4).getUint32(0, true);
            if (bytes[0] === 0x03) { stats.composites += 1; stats.compositeSides.add(bytes[5]); }
            else stats.frames += 1;
            if (stats.firstTick === null) { stats.firstTick = tick; stats.firstFrameAt = now; }
            if (stats.lastTick >= 0) {
              if (tick <= stats.lastTick) stats.outOfOrder += 1;
              else { if (tick > stats.lastTick + 1) stats.missing += tick - stats.lastTick - 1; stats.gaps.push(now - (stats.lastAt ?? now)); }
            }
            stats.lastTick = tick; stats.lastAt = now;
            const key = `${sims[g]}:${tick}`;
            if (!arrivals.has(key)) arrivals.set(key, []);
            arrivals.get(key).push({ now, wall });
          } else if (bytes[0] === 0x04) stats.events += 1;
        });
      }));
    }
  }
  await Promise.all(sockets);
  const cpu0 = await readCpu(server.child.pid); const startedAt = Date.now();
  const boxLatencies = []; const eventLatencies = []; const boxErrors = []; let boxBytes = 0; let eventsBytes = 0; let stop = false;
  // The Viewer's live view polls `/boxscore` and the events after its watermark once a second.
  const afterSeq = new Map(sims.map((id) => [id, 0]));
  const pollViews = (async () => {
    while (!stop) {
      const started = performance.now();
      const second = Math.floor((started + performance.timeOrigin - startedAt) / 1000);
      const box = await Promise.allSettled(sims.map((id) => fetch(`${server.addr}/api/v1/simulations/${id}/boxscore`, { headers: { authorization: `Bearer ${tokens.spectator}` }, signal: AbortSignal.timeout(5000) })
        .then(async (r) => { const text = await r.text(); if (!r.ok) throw new Error(text.slice(0, 100)); return text.length; })));
      const boxAt = performance.now();
      const events = await Promise.allSettled(sims.map((id) => fetch(`${server.addr}/api/v1/simulations/${id}/events?after_event_seq=${afterSeq.get(id)}&limit=90`, { headers: { authorization: `Bearer ${tokens.spectator}` }, signal: AbortSignal.timeout(5000) })
        .then(async (r) => { const text = await r.text(); if (!r.ok) throw new Error(text.slice(0, 100)); const body = JSON.parse(text); afterSeq.set(id, body.events.at(-1)?.event_seq ?? afterSeq.get(id)); return text.length; })));
      const eventsAt = performance.now();
      for (const r of box) { if (r.status === 'rejected') boxErrors.push(String(r.reason)); else boxBytes = r.value; }
      for (const r of events) { if (r.status === 'rejected') boxErrors.push(String(r.reason)); else eventsBytes = r.value; }
      boxLatencies.push({ second, ms: boxAt - started });
      eventLatencies.push({ second, ms: eventsAt - boxAt });
      await new Promise((resolve) => setTimeout(resolve, Math.max(0, 1000 - (performance.now() - started))));
    }
  })();
  await new Promise((resolve) => setTimeout(resolve, seconds * 1000));
  stop = true;
  await pollViews;
  const cpu1 = await readCpu(server.child.pid); const mem1 = await readMem(server.child.pid);
  const skew = [...arrivals.values()].filter((t) => t.length > 1).map((t) => Math.max(...t.map((a) => a.now)) - Math.min(...t.map((a) => a.now)));
  if (values.trace) {
    const stage = { stepToDurable: [], durableToEnqueue: [], enqueueToFirstWrite: [], enqueueToLastWrite: [], firstWriteToFirstClient: [], lastWriteToLastClient: [], joined: 0, unmatchedServer: 0 };
    const keys = [...server.marks.keys()];
    for (const [key, times] of arrivals) {
      const m = server.marks.get(key);
      if (!m || m.enqueue === undefined) continue;
      const walls = times.map((a) => a.wall);
      stage.joined += 1;
      stage.stepToDurable.push(m.durable - m.step); stage.durableToEnqueue.push(m.enqueue - m.durable);
      if (m.sent?.length) {
        stage.enqueueToFirstWrite.push(Math.min(...m.sent) - m.enqueue); stage.enqueueToLastWrite.push(Math.max(...m.sent) - m.enqueue);
        stage.firstWriteToFirstClient.push(Math.min(...walls) - Math.min(...m.sent)); stage.lastWriteToLastClient.push(Math.max(...walls) - Math.max(...m.sent));
      }
    }
    stage.unmatchedServer = keys.length - stage.joined;
    if (!stage.joined) throw new Error('no server trace marks matched client arrivals; build hoops-server with --features live-trace');
    for (const k of ['stepToDurable', 'durableToEnqueue', 'enqueueToFirstWrite', 'enqueueToLastWrite', 'firstWriteToFirstClient', 'lastWriteToLastClient']) stage[k] = distribution(stage[k]);
    for (const k of ['stepToDurable', 'durableToEnqueue', 'enqueueToFirstWrite', 'enqueueToLastWrite', 'firstWriteToFirstClient', 'lastWriteToLastClient']) for (const q of ['p50', 'p95', 'p99', 'max']) stage[k][q] = round(stage[k][q]);
    report.stageMs = stage;
  }
  const allGaps = perClient.flatMap((s) => s.gaps);
  report.frames = perClient.reduce((n, s) => n + s.frames + s.composites, 0);
  report.clients = perClient.length;
  report.firstTickValues = [...new Set(perClient.map((s) => s.firstTick))];
  report.ticksWithFullFanout = [...arrivals.values()].filter((t) => t.length >= clientsPerGame).length;
  report.ticksObserved = arrivals.size;
  report.missingTicks = perClient.reduce((n, s) => n + s.missing, 0);
  report.outOfOrder = perClient.reduce((n, s) => n + s.outOfOrder, 0);
  report.gapMs = distribution(allGaps);
  report.skewMs = distribution(skew);
  report.sidecars = Object.fromEntries(['home', 'away', 'spectator'].map((role) => [role, {
    clients: perClient.filter((s) => s.role === role).length,
    composites: perClient.filter((s) => s.role === role).reduce((n, s) => n + s.composites, 0),
    sides: [...new Set(perClient.filter((s) => s.role === role).flatMap((s) => [...s.compositeSides]))],
  }]));
  report.events = perClient.reduce((n, s) => n + s.events, 0);
  report.textMessages = perClient.reduce((n, s) => n + s.text, 0);
  report.boxscoreMs = distribution(boxLatencies.map((b) => b.ms));
  report.eventsMs = distribution(eventLatencies.map((b) => b.ms));
  report.perSecond = boxLatencies.map((b, i) => ({ second: b.second, boxscoreMs: round(b.ms), eventsMs: round(eventLatencies[i].ms) }));
  report.viewErrors = boxErrors.length; report.boxscoreBytes = boxBytes; report.eventsBytes = eventsBytes;
  report.server = { cpuSeconds: Math.round((cpu1 - cpu0) * 1000) / 1000, coreUtilisation: Math.round(((cpu1 - cpu0) / seconds) * 100) / 100, ...mem1 };
} finally {
  server.child.kill('SIGTERM');
  await server.done;
  await rm(dataDir, { recursive: true, force: true });
}
for (const key of ['gapMs', 'skewMs', 'boxscoreMs', 'eventsMs']) for (const k of ['p50', 'p95', 'p99', 'max']) report[key][k] = round(report[key][k]);
const text = JSON.stringify(report);
console.log(text);
if (values.out) await writeFile(values.out, `${text}\n`);
