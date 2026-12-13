import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { test } from 'node:test';
import { ALL_GATES, GATES, routeGates } from './ci_routes.mjs';

const NAMES = {
  'js-docs': 'JS, docs and static protocol checks',
  'rust-lint': 'Rust format and Clippy',
  'rust-fast': 'Rust fast tests',
  'rust-full': 'Rust Tier 2 tests',
  wasm: 'Native/WASM parity',
  browser: 'Chromium viewer regression',
};
const matrix = (gates) => ({ include: gates.map((gate) => ({ gate, name: NAMES[gate] })) });

const pr = { event: 'pull_request' };

test('on pull requests, recognised documentation, viewer and script changes reduce only to gates that cover them', () => {
  assert.deepEqual(routeGates(['docs/ARCHITECTURE.md', 'README.md'], pr), ['js-docs']);
  assert.deepEqual(routeGates(['viewer/app.js', 'viewer/styles.css'], pr), ['js-docs', 'browser']);
  assert.deepEqual(routeGates(['scripts/verify_wasm.mjs', 'scripts/wasm_trace.test.mjs'], pr), ['js-docs', 'wasm']);
  assert.deepEqual(routeGates(['scripts/test_viewer_browser.mjs', 'scripts/verify_viewer_p22.mjs'], pr), ['js-docs', 'browser']);
  assert.deepEqual(routeGates(['scripts/live_ws_probe.mjs', 'scripts/sim_reference.sh', 'scripts/test_fast.test.mjs'], pr), ['js-docs']);
  // Scripts are routed by every gate that executes them, not by their name.
  assert.deepEqual(routeGates(['scripts/dev_local.sh', 'scripts/cargo_dev.sh'], pr), ['js-docs', 'browser']);
  assert.deepEqual(routeGates(['scripts/wasm_step.mjs'], pr), ['js-docs', 'wasm']);
  // No Rust source changed in this combination, so the Rust gates may be skipped.
  assert.deepEqual(routeGates(['docs/VIEWER.md', 'viewer/codec.js', 'scripts/verify_wasm_matches.sh'], pr), ['js-docs', 'wasm', 'browser']);
  assert.deepEqual(routeGates([], pr), ALL_GATES, 'no recognised paths means nothing to prove: run everything');
});

test('unknown paths, shared infrastructure and everything under crates/configs always run all six gates', () => {
  for (const changedPath of [
    'Cargo.lock', 'Cargo.toml', 'rust-toolchain.toml', 'package.json', '.node-version',
    '.github/workflows/ci.yml', '.github/dependabot.yml', 'scripts/check.sh',
    'scripts/target_guard.sh', 'scripts/verify_docs.mjs', 'scripts/ci_routes.mjs',
    'scripts/ci_routes.test.mjs', 'scripts/ci_workflow.test.mjs', 'scripts/ci_routed_workflow.test.mjs',
    'scripts/telemetry_report.mjs', 'configs/benchmarks/telemetry_baseline.json',
    'new-top-level-directory/file.rs', ' Cargo.toml',
  ]) {
    assert.deepEqual(routeGates([changedPath], pr), ALL_GATES, changedPath);
    assert.deepEqual(routeGates(['docs/TESTING.md', changedPath], pr), ALL_GATES, `mixed with ${changedPath}`);
  }
  assert.deepEqual(routeGates(['scripts/telemetry_report.mjs', 'configs/benchmarks/telemetry_baseline.json'], pr), ALL_GATES);
  assert.deepEqual(routeGates(['configs/rules/nba.toml'], pr), ALL_GATES);
});

test('only pull requests may reduce the gate set; merge groups and other events always run everything', () => {
  for (const event of ['merge_group', 'push', 'workflow_dispatch', undefined]) {
    assert.deepEqual(routeGates(['docs/TESTING.md'], { event }), ALL_GATES, String(event));
  }
  assert.deepEqual(routeGates(['docs/TESTING.md'], { event: 'pull_request' }), ['js-docs']);
});

test('six-gate route categories cover representative paths and preserve fail-closed routing', () => {
  assert.deepEqual(routeGates(['docs/TESTING.md'], pr), ['js-docs']);
  assert.deepEqual(routeGates(['scripts/dev_local.sh'], pr), ['js-docs', 'browser']);
  assert.deepEqual(routeGates(['scripts/wasm_step.mjs'], pr), ['js-docs', 'wasm']);
  assert.deepEqual(routeGates(['crates/hoops-core/src/engine/mod.rs'], pr), ['rust-lint', 'rust-fast']);
  assert.deepEqual(routeGates(['crates/hoops-core/src/wire_schema_v1/frames.rs'], pr), ['js-docs', 'rust-lint', 'rust-fast', 'rust-full', 'wasm']);
  assert.deepEqual(routeGates(['crates/hoops-server/src/lib.rs'], pr), ALL_GATES);
  assert.deepEqual(routeGates(['README.md', 'new/unknown.file'], pr), ALL_GATES);
});


test('the gate list is the frozen six-gate matrix in its fixed order', () => {
  assert.deepEqual(GATES, ['js-docs', 'rust-lint', 'rust-fast', 'rust-full', 'wasm', 'browser']);
  assert(Object.isFrozen(ALL_GATES));
});

test('the CLI reports gates for a real commit range and the active workflow invokes it from the base revision', () => {
  const active = readFileSync(path.join(import.meta.dirname, '../.github/workflows/ci.yml'), 'utf8');
  assert.match(active, /git show "\$BASE_SHA:scripts\/ci_routes\.mjs" > "\$RUNNER_TEMP\/hoops-ci-routes\.mjs"/, 'routing is wired into the active workflow');
  assert.match(active, /node "\$RUNNER_TEMP\/hoops-ci-routes\.mjs" "\$BASE_SHA" HEAD/, 'the base revision router, not PR code, selects the gates');
  assert.match(active, /needs: \[route, checks\]/, 'the required check aggregates routing');
  let range;
  try {
    execFileSync('git', ['rev-parse', '--verify', 'HEAD~1'], { stdio: 'ignore' });
    range = ['HEAD~1', 'HEAD'];
  } catch {
    range = ['HEAD', 'HEAD']; // shallow checkout: an empty diff still routes to every gate
  }
  const out = execFileSync(process.execPath, ['scripts/ci_routes.mjs', ...range], { encoding: 'utf8', env: { ...process.env, GITHUB_EVENT_NAME: 'pull_request' } });
  assert.match(out, /^matrix=\{/);
  const routed = JSON.parse(out.slice('matrix='.length));
  assert.deepEqual(routed, matrix(routed.include.map((job) => job.gate)));
});

test('only explicit pull_request requires refs; invalid refs cannot yield a matrix', () => {
  const cli = (event, ...args) => spawnSync(process.execPath, ['scripts/ci_routes.mjs', ...args], { encoding: 'utf8', env: { ...process.env, GITHUB_EVENT_NAME: event } });
  const noRef = cli('pull_request');
  assert.equal(noRef.status, 2);
  assert.match(noRef.stderr, /usage: GITHUB_EVENT_NAME=pull_request node scripts\/ci_routes\.mjs/);
  const badRef = cli('pull_request', 'does-not-exist', 'HEAD');
  assert.equal(badRef.status, 2);
  assert.equal(badRef.stdout, '');
  assert.match(badRef.stderr, /CI routing failed closed; no matrix emitted/);
  for (const event of ['push', 'merge_group', 'workflow_dispatch', '']) {
    const full = cli(event);
    assert.equal(full.status, 0, event);
    assert.equal(full.stdout.trim(), `matrix=${JSON.stringify(matrix(ALL_GATES))}`);
  }
});

test('the git diff sees both sides of a rename and literal unusual paths', (t) => {
  const dir = mkdtempSync(path.join(tmpdir(), 'hoops-ci-routes-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const git = (...args) => execFileSync('git', args, { cwd: dir, stdio: 'pipe' });
  const commit = () => git('-c', 'user.name=Test', '-c', 'user.email=test@example.com', 'commit', '-qm', 'test');
  const call = () => JSON.parse(execFileSync(process.execPath, [path.join(import.meta.dirname, 'ci_routes.mjs'), 'HEAD~1', 'HEAD'], {
    cwd: dir, encoding: 'utf8', env: { ...process.env, GITHUB_EVENT_NAME: 'pull_request' },
  }).slice('matrix='.length));
  const badRepository = spawnSync(process.execPath, [path.join(import.meta.dirname, 'ci_routes.mjs'), 'HEAD', 'HEAD'], {
    cwd: dir, encoding: 'utf8', env: { ...process.env, GITHUB_EVENT_NAME: 'pull_request' },
  });
  assert.equal(badRepository.status, 2);
  assert.equal(badRepository.stdout, '');
  assert.match(badRepository.stderr, /CI routing failed closed; no matrix emitted/);
  git('init', '-q');
  writeFileSync(path.join(dir, 'toolchain.toml'), 'test');
  git('add', '.');
  commit();
  git('mv', 'toolchain.toml', 'renamed.md');
  commit();
  assert.deepEqual(call(), matrix(ALL_GATES));
  writeFileSync(path.join(dir, 'quoted-测试.md'), 'doc');
  git('add', '.');
  commit();
  assert.deepEqual(call(), matrix(['js-docs']));
});
