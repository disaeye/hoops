import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { cp, mkdir, mkdtemp, readFile, realpath, rename, rm, symlink, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import test from 'node:test';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(__dirname, '..');
const configuredTarget = process.env.CARGO_TARGET_DIR ?? 'target';
const releaseTarget = path.resolve(root, configuredTarget);
const binary = process.env.HOOPS_TEST_SERVER ?? path.join(releaseTarget, 'release/hoops-server');

async function start(command, args, cwd) {
  const child = spawn(command, args, { cwd, stdio: ['ignore', 'pipe', 'pipe'] });
  let output = '';
  let errors = '';
  const done = new Promise((resolve, reject) => {
    child.once('error', reject);
    child.once('close', (code, signal) => resolve({ code, signal }));
  });
  child.stdout.on('data', (bytes) => { output += bytes; });
  child.stderr.on('data', (bytes) => { errors += bytes; });
  const deadline = Date.now() + 20_000;
  while (Date.now() < deadline) {
    const addr = output.match(/hoops-server listening on (http:\/\/127\.0\.0\.1:\d+)/)?.[1];
    if (addr) return { child, done, addr, get output() { return output; }, get errors() { return errors; } };
    if (child.exitCode !== null || child.signalCode !== null) throw new Error(`server exited: ${errors}\n${output}`);
    await new Promise((resolve) => setTimeout(resolve, 20));
  }
  child.kill('SIGKILL');
  throw new Error(`server did not listen: ${errors}\n${output}`);
}

async function stop(server) {
  if (server.child.exitCode === null && server.child.signalCode === null) server.child.kill('SIGTERM');
  await server.done;
}

async function waitUntil(description, condition, timeout = 10_000) {
  const end = Date.now() + timeout;
  while (Date.now() < end) {
    if (await condition()) return;
    await new Promise((resolve) => setTimeout(resolve, 20));
  }
  assert.fail(`timed out waiting for ${description}`);
}

async function api(addr, route, options) {
  const response = await fetch(`${addr}/api/v1${route}`, { signal: AbortSignal.timeout(5000), ...options });
  const body = await response.json();
  return { status: response.status, body };
}

const quarter = (catalog) => catalog.body.rules.find(({ rule_id }) => rule_id === 'nba').quarter_sec;

test('dev entry serves current viewer files and reloads only validated configs on SIGHUP', { skip: process.platform !== 'linux', timeout: 45_000 }, async () => {
  const dir = await mkdtemp(path.join(os.tmpdir(), 'hoops-dev-e2e-'));
  let server;
  try {
    await mkdir(path.join(dir, 'scripts'));
    await cp(path.join(root, 'scripts/dev_local.sh'), path.join(dir, 'scripts/dev_local.sh'));
    const oldConfigs = path.join(dir, 'configs-original');
    const newConfigs = path.join(dir, 'configs-new');
    const configsLink = path.join(dir, 'configs');
    await cp(path.join(root, 'configs'), oldConfigs, { recursive: true });
    await symlink(oldConfigs, configsLink);
    const older = path.join(dir, 'viewer-original');
    const newer = path.join(dir, 'viewer-new');
    const link = path.join(dir, 'viewer');
    await cp(path.join(root, 'viewer'), older, { recursive: true });
    await writeFile(path.join(older, 'dev-test-probe.txt'), 'first viewer');
    await symlink(older, link);
    await mkdir(path.join(dir, 'data/hoops-server'), { recursive: true });
    await writeFile(path.join(dir, 'data/hoops-server/unchanged'), 'deployment data');
    server = await start('bash', ['scripts/dev_local.sh', '--port', '0', '--binary', await realpath(binary)], dir);
    assert.match(server.errors, new RegExp(`Dev PID ${server.child.pid}\\b`));
    const isolated = server.errors.match(/isolated data: (.*)/)?.[1];
    assert.ok(isolated);
    assert.ok((await realpath(isolated)).startsWith(`${await realpath(path.join(dir, 'data/hoops-dev-sessions'))}/`));
    assert.equal(await readFile(path.join(dir, 'data/hoops-server/unchanged'), 'utf8'), 'deployment data');

    assert.equal(await (await fetch(`${server.addr}/dev-test-probe.txt`)).text(), 'first viewer');
    await writeFile(path.join(older, 'dev-test-probe.txt'), 'second viewer');
    assert.equal(await (await fetch(`${server.addr}/dev-test-probe.txt`)).text(), 'second viewer');
    // A replacement release directory can be switched and rolled back atomically.
    await cp(older, newer, { recursive: true });
    await writeFile(path.join(newer, 'dev-test-probe.txt'), 'third viewer');
    const switchTo = async (destination, target) => {
      const next = `${destination}.next`;
      await symlink(target, next);
      await rename(next, destination);
    };
    await switchTo(link, newer);
    assert.equal(await (await fetch(`${server.addr}/dev-test-probe.txt`)).text(), 'third viewer');
    await switchTo(link, older);
    assert.equal(await (await fetch(`${server.addr}/dev-test-probe.txt`)).text(), 'second viewer');
    const post = { method: 'POST', headers: { 'content-type': 'application/json' }, body: '{}' };
    // The static-file fallback rejects POST with 405; there is no reload API.
    assert.equal((await fetch(`${server.addr}/api/v1/dev/reload-configs`, post)).status, 405);
    assert.equal(quarter(await api(server.addr, '/catalog')), 720);
    const token = (await api(server.addr, '/auth/demo-token', post)).body.token;
    const create = async () => {
      const response = await api(server.addr, '/simulations', {
        method: 'POST', headers: { 'content-type': 'application/json', authorization: `Bearer ${token}` }, body: '{"mode":"live"}',
      });
      assert.equal(response.status, 201);
      return response.body.sim_id;
    };
    const oldId = await create();
    const oldSpec = await readFile(path.join(isolated, 'wal/sims', oldId, 'init_spec_v2.bin'));
    const rules = path.join(oldConfigs, 'rules/nba.toml');
    const original = await readFile(rules, 'utf8');
    const updated = original.replace('quarter_sec = 720', 'quarter_sec = 600');
    assert.notEqual(original, updated);

    await writeFile(rules, 'invalid = [');
    server.child.kill('SIGHUP');
    await waitUntil('invalid config rejection', () => server.output.includes('development configuration unchanged'));
    assert.equal(quarter(await api(server.addr, '/catalog')), 720);
    await writeFile(rules, original);
    await cp(oldConfigs, newConfigs, { recursive: true });
    await writeFile(path.join(newConfigs, 'rules/nba.toml'), updated);
    await switchTo(configsLink, newConfigs);
    server.child.kill('SIGHUP');
    await waitUntil('new configuration', async () => quarter(await api(server.addr, '/catalog')) === 600);
    const newId = await create();
    const newSpec = await readFile(path.join(isolated, 'wal/sims', newId, 'init_spec_v2.bin'));
    assert.notDeepEqual(newSpec, oldSpec);
    assert.deepEqual(await readFile(path.join(isolated, 'wal/sims', oldId, 'init_spec_v2.bin')), oldSpec);

    await switchTo(configsLink, oldConfigs);
    server.child.kill('SIGHUP');
    await waitUntil('rollback to previous config', async () => quarter(await api(server.addr, '/catalog')) === 720);
    const rollbackId = await create();
    assert.deepEqual(await readFile(path.join(isolated, 'wal/sims', rollbackId, 'init_spec_v2.bin')), oldSpec);
    assert.deepEqual(await readFile(path.join(isolated, 'wal/sims', newId, 'init_spec_v2.bin')), newSpec);
  } finally {
    if (server) await stop(server);
    await rm(dir, { recursive: true, force: true });
  }
});

test('dev entry rejects invalid ports and unsupported arguments before launching', { timeout: 5000 }, async () => {
  const { spawnSync } = await import('node:child_process');
  for (const args of [['--port'], ['--port', '65536'], ['--port', 'x'], ['--unknown']]) {
    const child = spawnSync('bash', [path.join(root, 'scripts/dev_local.sh'), ...args], { encoding: 'utf8' });
    assert.equal(child.status, 2, `${args}: ${child.stderr}`);
  }
});
