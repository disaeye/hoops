#!/usr/bin/env node
// What-If latency attribution probe (measurement only, not a gate).
// Starts an isolated loopback hoops-server, finishes NBA seed 42 and FIBA seed 7
// full-trace matches, then times /whatif and /analytics requests over interleaved
// rounds. `--out DIR` saves every scenario's first response (persisted What-If
// ids masked) and a JSON report for before/after differential comparison.
import { spawn, spawnSync } from 'node:child_process';
import { mkdtemp, mkdir, readFile, rm, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { parseArgs } from 'node:util';

const root = path.resolve(path.dirname(new URL(import.meta.url).pathname), '..');
const { values } = parseArgs({
  options: {
    server: { type: 'string', default: path.join(root, 'target/release/hoops-server') },
    rounds: { type: 'string', default: '3' },
    out: { type: 'string' },
    label: { type: 'string', default: 'whatif-probe' },
    matches: { type: 'string', default: 'nba,fiba' },
    scenarios: { type: 'string', default: 'v1-full,v2-full,v4-full,v1-horizon2000,v1-branch1,v1-override,v1-persist' },
    'drop-index': { type: 'boolean', default: false },
    'compare-modes': { type: 'boolean', default: false },
  },
});
const rounds = Number(values.rounds);
if (!Number.isInteger(rounds) || rounds < 1) throw new Error('--rounds must be a positive integer');

const hz = Number(spawnSync('getconf', ['CLK_TCK'], { encoding: 'utf8' }).stdout.trim());
const readCpu = async (pid) => {
  const fields = (await readFile(`/proc/${pid}/stat`, 'utf8')).split(')')[1].trim().split(/\s+/);
  return (Number(fields[11]) + Number(fields[12])) / hz;
};

async function startServer(binary, dataDir) {
  const child = spawn(binary, ['--bind', '127.0.0.1:0', '--data-dir', dataDir, '--configs-dir', path.join(root, 'configs'), '--viewer-dir', path.join(root, 'viewer')], { cwd: root, stdio: ['ignore', 'pipe', 'pipe'] });
  let output = '';
  child.stdout.on('data', (bytes) => { output += bytes; });
  child.stderr.on('data', (bytes) => { output += bytes; });
  const done = new Promise((resolve) => { child.once('close', (code, signal) => resolve({ code, signal })); });
  const deadline = Date.now() + 15_000;
  while (Date.now() < deadline) {
    const addr = output.match(/hoops-server listening on (http:\/\/127\.0\.0\.1:\d+)/)?.[1];
    if (addr) return { child, done, addr, output: () => output };
    if (child.exitCode !== null) throw new Error(`server exited: ${output}`);
    await new Promise((resolve) => setTimeout(resolve, 20));
  }
  child.kill('SIGKILL');
  throw new Error('server did not listen');
}

const median = (xs) => { const s = [...xs].sort((a, b) => a - b); return s.length ? s[Math.floor(s.length / 2)] : null; };
const round = (x) => (x == null ? null : Math.round(x * 100) / 100);

const matches = [
  { name: 'nba', body: { mode: 'full_trace', rule_id: 'nba', home_team_id: 'boston_five_out', away_team_id: 'mile_high_hub', seed: 42 }, branch: 15000, horizon: 2000 },
  { name: 'fiba', body: { mode: 'full_trace', rule_id: 'fiba', home_team_id: 'boston_five_out', away_team_id: 'mile_high_hub', seed: 7 }, branch: 12000, horizon: 2000 },
].filter((m) => values.matches.split(',').includes(m.name));

const dataDir = await mkdtemp(path.join(os.tmpdir(), 'hoops-whatif-probe-'));
const server = await startServer(values.server, dataDir);
const report = { label: values.label, server: values.server, rounds, started: new Date().toISOString(), matches: {}, scenarios: {} };
try {
  const api = async (route, options = {}) => {
    const response = await fetch(`${server.addr}/api/v1${route}`, { signal: AbortSignal.timeout(120_000), ...options });
    const text = await response.text();
    if (!response.ok) throw new Error(`${route}: ${response.status} ${text.slice(0, 200)}`);
    return text;
  };
  const post = (body) => ({ method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body) });
  const token = JSON.parse(await api('/auth/demo-token', post({ role: 'home', sub: 'whatif-probe' }))).token;
  const auth = { authorization: `Bearer ${token}` };

  for (const m of matches) {
    const created = JSON.parse(await api('/simulations', { ...post(m.body), headers: { 'content-type': 'application/json', ...auth } }));
    const simId = created.sim_id;
    const start = Date.now();
    for (;;) {
      const sim = JSON.parse(await api(`/simulations/${simId}`, { headers: auth }));
      if (sim.lifecycle === 'finished') break;
      if (sim.lifecycle === 'aborted') throw new Error(`match aborted: ${JSON.stringify(sim)}`);
      if (Date.now() - start > 180_000) throw new Error('match did not finish');
      await new Promise((resolve) => setTimeout(resolve, 200));
    }
    const sim = JSON.parse(await api(`/simulations/${simId}`, { headers: auth }));
    report.matches[m.name] = { sim_id: simId, last_tick: sim.last_tick, finish_wall_ms: Date.now() - start, summary: sim };
    if (values['drop-index']) {
      // Force the lazy path: the first What-If rebuilds the index from the replay.
      const { readdir, rm: remove } = await import('node:fs/promises');
      for (const dir of await readdir(dataDir, { recursive: true, withFileTypes: true })) {
        if (dir.isFile() && dir.name.endsWith('.hckp')) await remove(path.join(dir.parentPath, dir.name));
      }
    }
    const baseScenarios = {
      'v1-full': { branch_tick: m.branch, seed_variants: 1 },
      'v2-full': { branch_tick: m.branch, seed_variants: 2 },
      'v4-full': { branch_tick: m.branch, seed_variants: 4 },
      'v1-horizon2000': { branch_tick: m.branch, seed_variants: 1, horizon_ticks: m.branch + m.horizon },
      'v1-branch1': { branch_tick: 1, seed_variants: 1 },
      'v1-override': { branch_tick: m.branch, seed_variants: 1, override_commands: [{ apply_at_tick: m.branch + 100, cmd: 'set_offensive_play', play_id: 'horns_flare', force_immediate: true }] },
      'v1-persist': { branch_tick: m.branch, seed_variants: 1, persist_counterfactual_replay: true },
    };
    const requestedScenarios = values.scenarios.split(',').filter(Boolean);
    const unknownScenarios = requestedScenarios.filter((name) => !(name in baseScenarios));
    if (unknownScenarios.length) throw new Error(`unknown scenarios: ${unknownScenarios.join(',')}`);
    const scenarios = Object.fromEntries(requestedScenarios.map((name) => [name, baseScenarios[name]]));
    const samples = Object.fromEntries(Object.keys(scenarios).map((k) => [k, { wall_ms: [], cpu_s: [] }]));
    samples['get-analytics'] = { wall_ms: [], cpu_s: [] };
    for (let r = 0; r < rounds; r++) {
      for (const [name, body] of Object.entries(scenarios)) {
        if (values['compare-modes']) {
          const desired = name.startsWith('old/') ? 'old' : 'indexed';
          await api('/debug/whatif-mode', { ...post({ mode: desired }), headers: { 'content-type': 'application/json', ...auth } });
        }
        const cpu0 = await readCpu(server.child.pid);
        const t0 = performance.now();
        const text = await api(`/simulations/${simId}/whatif`, { ...post(body), headers: { 'content-type': 'application/json', ...auth } });
        samples[name].wall_ms.push(performance.now() - t0);
        samples[name].cpu_s.push(await readCpu(server.child.pid) - cpu0);
        if (r === 0) {
          const json = JSON.parse(text);
          const counterfactualId = json.counterfactual_sim_id;
          if (json.counterfactual_sim_id) json.counterfactual_sim_id = '<uuid>';
          (report.scenarios[`${m.name}/${name}`] ??= {}).response = json;
          if (name === 'v1-persist' && values.out) {
            // Hash the persisted counterfactual artifacts on disk for byte-level A/B.
            const { createHash } = await import('node:crypto');
            const dir = path.join(dataDir, 'archives', counterfactualId ?? '');
            const files = {};
            for (const file of ['epoch_1_gen_0.hframes.zst', 'epoch_1.hreplay', 'epoch_1_gen_0.hdbg.bundle']) {
              try { const bytes = await readFile(path.join(dir, file)); files[file] = { bytes: bytes.length, sha256: createHash('sha256').update(bytes).digest('hex') }; } catch { files[file] = null; }
            }
            report.scenarios[`${m.name}/persist-artifacts`] ??= { files };
          }
          if (values.out) { await mkdir(values.out, { recursive: true }); await writeFile(path.join(values.out, `${m.name}.${name}.json`), JSON.stringify(json, null, 1)); }
        }
      }
      {
        const cpu0 = await readCpu(server.child.pid);
        const t0 = performance.now();
        const text = await api(`/simulations/${simId}/analytics`, { headers: auth });
        samples['get-analytics'].wall_ms.push(performance.now() - t0);
        samples['get-analytics'].cpu_s.push(await readCpu(server.child.pid) - cpu0);
        if (r === 0 && values.out) { await mkdir(values.out, { recursive: true }); await writeFile(path.join(values.out, `${m.name}.analytics.json`), text); }
      }
    }
    for (const [name, s] of Object.entries(samples)) {
      if (name === 'get-analytics') report.scenarios[`${m.name}/get-analytics`] = {};
      report.scenarios[`${m.name}/${name}`] = { ...(report.scenarios[`${m.name}/${name}`] ?? {}), wall_ms: s.wall_ms.map(round), wall_ms_median: round(median(s.wall_ms)), cpu_s_median: round(median(s.cpu_s)), bytes: report.scenarios[`${m.name}/${name}`]?.response ? JSON.stringify(report.scenarios[`${m.name}/${name}`].response).length : undefined };
      delete report.scenarios[`${m.name}/${name}`].response;
    }
  }
} finally {
  if (values.out) { await mkdir(values.out, { recursive: true }); await writeFile(path.join(values.out, 'server.log'), server.output()); }
  server.child.kill('SIGTERM');
  await Promise.race([server.done, new Promise((resolve) => setTimeout(resolve, 2000))]);
  if (server.child.exitCode === null) server.child.kill('SIGKILL');
  await rm(dataDir, { recursive: true, force: true });
}
const text = JSON.stringify(report, null, 1);
if (values.out) { await mkdir(values.out, { recursive: true }); await writeFile(path.join(values.out, 'report.json'), text); }
console.log(text);
