import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import test from 'node:test';
import { ALL_GATES, GATE_NAMES, routeGates } from './ci_routes.mjs';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
// Routing invariants of the ACTIVE workflow (.github/workflows/ci.yml), which
// was approved for activation. The structural merge-gate guard lives in
// ci_workflow.test.mjs; these cases freeze how a pull request may shrink the
// matrix and model GitHub's `needs` + `if: always()` result propagation. The
// shell cases execute the real `route` step script against a throwaway Git
// repository; they do not execute GitHub Actions itself.
const workflow = readFileSync(path.join(__dirname, '../.github/workflows/ci.yml'), 'utf8');
const checksHeader = workflow.indexOf('\n  checks:');
const routeJob = workflow.slice(workflow.indexOf('\n  route:'), checksHeader);
const checksJob = workflow.slice(checksHeader, workflow.indexOf('\n  g3-report:'));
const checksStrategy = checksJob.slice(0, checksJob.indexOf('    steps:'));
const matrixFor = (gates) => ({ include: gates.map((gate) => ({ gate, name: GATE_NAMES[gate] })) });

test('only pull requests may shrink the matrix, through the route job output', () => {
  assert.match(routeJob, /outputs:\n\s+matrix: \$\{\{ steps\.route\.outputs\.matrix \}\}/);
  assert.match(routeJob, /fetch-depth: 0/);
  assert.match(routeJob, /BASE_SHA: \$\{\{ github\.event\.pull_request\.base\.sha \}\}/);
  // The base revision's router selects the gates; PR code never routes itself.
  assert.match(routeJob, /git show "\$BASE_SHA:scripts\/ci_routes\.mjs" > "\$RUNNER_TEMP\/hoops-ci-routes\.mjs"/);
  assert.match(routeJob, /node "\$RUNNER_TEMP\/hoops-ci-routes\.mjs" "\$BASE_SHA" HEAD >> "\$GITHUB_OUTPUT"/);
  assert.doesNotMatch(routeJob.split('        run: |\n')[1], /\$\{\{/, 'no expression is interpolated into the shell command');
  assert.doesNotMatch(routeJob, /\$\{\{[^}]*\}\}[^"]*"\s*(&&|;|\|)/, 'no expression is interpolated into the shell command');
  assert.match(routeJob, /node-version-file: \.node-version/, 'route uses the pinned Node like every gate');
  assert.match(checksStrategy, /\n    needs: route\n/);
  assert.match(checksStrategy, /matrix: \$\{\{ fromJSON\(needs\.route\.outputs\.matrix\) \}\}/);
  assert.doesNotMatch(checksStrategy, /^\s+(?:gate|include):/m, 'static include would re-add excluded matrix legs');
});

test('every routed leg runs the same gate steps, evidence upload and caches', () => {
  const steps = checksJob.slice(checksJob.indexOf('    steps:'));
  assert.equal((steps.match(/- uses: actions\/checkout@[0-9a-f]{40}[^\n]*# v/g) ?? []).length, 1);
  assert.match(steps, /Swatinem\/rust-cache@[0-9a-f]{40}[^\n]*# v/);
  assert.match(steps, /actions\/setup-node@[0-9a-f]{40}[^\n]*# v[^\n]*\n\s+if: matrix\.gate != 'g0' && matrix\.gate != 'g1' && matrix\.gate != 'g2'/);
  assert.match(steps, /if: matrix\.gate == 'browser'/);
  assert.match(steps, /run: bash scripts\/check\.sh "\$HOOPS_CHECK"/);
  assert.match(steps, /actions\/upload-artifact@[0-9a-f]{40}[^\n]*# v[^\n]*\n\s+if: \$\{\{ !cancelled\(\) && \(matrix\.gate == 'browser' \|\| matrix\.gate == 'wasm'\) \}\}/);
  assert.match(steps, /path: target\/verify\/\$\{\{ matrix\.gate == 'browser' && 'viewer' \|\| 'wasm' \}\}\//);
});

test('shared scripts, the workflow and unknown paths retain all six blocking gates; no test may self-exempt', () => {
  for (const file of [
    'scripts/ci_routes.mjs', 'scripts/ci_routes.test.mjs', 'scripts/ci_workflow.test.mjs', 'scripts/ci_routed_workflow.test.mjs',
    'scripts/check.sh', 'scripts/target_guard.sh', 'scripts/verify_docs.mjs', '.github/workflows/ci.yml', 'scripts/hoops-new-thing.mjs',
  ]) {
    assert.deepEqual(routeGates([file], { event: 'pull_request' }), ALL_GATES, file);
  }
});

// A pull request may only skip a gate when nothing that gate executes changed.
// Walk each gate's commands in scripts/check.sh transitively (npm scripts,
// `node --test` globs, bash/node references and relative imports) and require
// every reached script to be routed to that gate. This is what keeps a script
// such as dev_local.sh, which only the browser gate runs, from being filed as
// lint-only.
const ROOT = path.join(__dirname, '..');
const PKG = JSON.parse(readFileSync(path.join(ROOT, 'package.json'), 'utf8'));
const CHECK_SH = readFileSync(path.join(ROOT, 'scripts/check.sh'), 'utf8');
// A reference is a `scripts/x.mjs` path anywhere in the file (also inside
// `"$root/scripts/x.mjs"`), a quoted relative import (`./x.mjs`) or a quoted bare
// basename (`'x.sh'`) resolved next to its referrer.
const SCRIPT_SUBPATH = /scripts\/[A-Za-z0-9_./-]+\.(?:mjs|sh)/g;
const RELATIVE_SCRIPT = /['"`]\.\.?\/[A-Za-z0-9_./-]*[A-Za-z0-9_-]+\.(?:mjs|sh)['"`]/g;
const BARE_SCRIPT = /['"`]([A-Za-z0-9_-]+\.(?:mjs|sh))['"`]/g;
const GATE_BRANCH = {
  lint: /\n  lint\)\n([\s\S]*?)\n    ;;/,
  wasm: /\n  wasm\)\n([\s\S]*?)\n    ;;/,
  browser: /\n  browser\)\n([\s\S]*?)\n    ;;/,
};

function gateCommands(gate) {
  const branch = CHECK_SH.match(GATE_BRANCH[gate]);
  assert.ok(branch, `scripts/check.sh has a ${gate} branch`);
  return branch[1];
}

function referencedScripts(file) {
  const src = readFileSync(file, 'utf8');
  const dir = path.dirname(file);
  const candidates = new Set();
  for (const match of src.matchAll(SCRIPT_SUBPATH)) candidates.add(path.join(ROOT, match[0]));
  for (const match of src.matchAll(RELATIVE_SCRIPT)) candidates.add(path.normalize(path.join(dir, match[0].slice(1, -1))));
  for (const match of src.matchAll(BARE_SCRIPT)) candidates.add(path.join(dir, match[1]));
  return new Set([...candidates].filter((candidate) => existsSync(candidate)));
}

function scriptsRunBy(commands) {
  const out = new Set();
  for (const match of commands.matchAll(SCRIPT_SUBPATH)) {
    const file = path.join(ROOT, match[0]);
    if (existsSync(file)) out.add(file);
  }
  for (const match of commands.matchAll(/npm run ([\w:-]+)/g)) {
    assert.ok(PKG.scripts[match[1]], `package.json defines ${match[1]}`);
    if (PKG.scripts[match[1]] !== commands) for (const file of scriptsRunBy(PKG.scripts[match[1]])) out.add(file);
  }
  if (/\bnpm test\b/.test(commands) && PKG.scripts.test !== commands) for (const file of scriptsRunBy(PKG.scripts.test)) out.add(file);
  for (const match of commands.matchAll(/node --test (scripts\/\S+)/g)) {
    if (match[1].endsWith('/*.test.mjs')) {
      const dir = path.dirname(path.join(ROOT, match[1]));
      for (const name of readdirSync(dir)) if (name.endsWith('.test.mjs')) out.add(path.join(dir, name));
    }
  }
  return out;
}

function scriptsReachedFrom(gate) {
  const reached = scriptsRunBy(gateCommands(gate));
  const queue = [...reached];
  while (queue.length) {
    const file = queue.pop();
    // scripts/check.sh is the dispatcher every gate enters through (already routed to
    // all gates). Expanding it would pull the other gates' branches into this one.
    if (file === path.join(ROOT, 'scripts/check.sh')) continue;
    for (const next of referencedScripts(file)) if (!reached.has(next)) { reached.add(next); queue.push(next); }
  }
  return [...reached].sort();
}

test('every script a gate executes or imports is routed to that gate (transitively from scripts/check.sh)', () => {
  for (const gate of ['lint', 'wasm', 'browser']) {
    const reached = scriptsReachedFrom(gate);
    assert.ok(reached.length > 2, `${gate} reaches its entry scripts`);
    for (const file of reached) {
      const rel = path.relative(ROOT, file);
      assert.ok(routeGates([rel], { event: 'pull_request' }).includes(gate), `${gate} runs ${rel}, so a PR changing only it must not skip ${gate}`);
    }
  }
  // Regression for the reviewed miss: the browser gate runs dev_local.sh (and it
  // runs cargo_dev.sh), so neither may be filed as lint-only.
  assert.deepEqual(routeGates(['scripts/dev_local.sh'], { event: 'pull_request' }), ['lint', 'browser']);
  assert.deepEqual(routeGates(['scripts/cargo_dev.sh'], { event: 'pull_request' }), ['lint', 'browser']);
  assert.deepEqual(routeGates(['scripts/wasm_step.mjs'], { event: 'pull_request' }), ['lint', 'wasm']);
  assert.ok(scriptsReachedFrom('browser').some((f) => f.endsWith('/dev_local.sh')));
  assert.ok(scriptsReachedFrom('wasm').some((f) => f.endsWith('/wasm_step.mjs')));
});

// Model of GitHub's result propagation for this graph:
//   route ──(default success() condition)──▶ checks ──(always())──▶ required
// `checks.result` is the aggregate of the executed matrix legs and is `skipped`
// when `route` did not succeed; `required` always runs and its `test` is green
// only when both inputs are `success`.
function requiredResult(routeResult, gateResults, scheduled = ALL_GATES) {
  if (routeResult !== 'success') return 'failure';
  return scheduled.length > 0 && scheduled.every((g) => gateResults[g] === 'success') ? 'success' : 'failure';
}

test('a red gate, a failed route or a cancelled route can never produce a green required check', () => {
  assert.equal(requiredResult('success', { lint: 'success', g0: 'success', g1: 'success', g2: 'success', wasm: 'success', browser: 'success' }), 'success');
  assert.equal(requiredResult('success', { lint: 'success', g0: 'success', g1: 'failure' }), 'failure');
  assert.equal(requiredResult('success', { lint: 'success', browser: 'cancelled' }), 'failure');
  assert.equal(requiredResult('failure', {}), 'failure', 'routing failure skips checks');
  assert.equal(requiredResult('cancelled', {}), 'failure');
  assert.equal(requiredResult('skipped', {}), 'failure');
});

test('a reduced matrix is green only when every routed gate ran and passed', () => {
  const docsOnly = routeGates(['docs/TESTING.md'], { event: 'pull_request' });
  assert.deepEqual(docsOnly, ['lint']);
  assert.deepEqual(matrixFor(docsOnly), { include: [{ gate: 'lint', name: GATE_NAMES.lint }] });
  assert.deepEqual(matrixFor([]), { include: [] });
  assert.equal(requiredResult('success', { lint: 'success' }, docsOnly), 'success');
  assert.equal(requiredResult('success', { lint: 'failure' }, docsOnly), 'failure');
  assert.equal(requiredResult('success', {}, docsOnly), 'failure');
  // A push or merge-group run never reduces, so its green required check means all six ran.
  const full = routeGates(['docs/TESTING.md'], { event: 'merge_group' });
  assert.equal(full.length, 6);
});

test('the route step script runs every gate for the merge queue and a base without a router, and routes a real pull request', (t) => {
  const temp = mkdtempSync(path.join(tmpdir(), 'hoops-route-sh-'));
  t.after(() => rmSync(temp, { recursive: true, force: true }));
  const script = routeJob.split('        run: |\n')[1];
  const dir = path.join(temp, 'repo');
  execFileSync('git', ['init', '-q', dir]);
  const git = (...args) => execFileSync('git', args, { cwd: dir, stdio: 'pipe' });
  const commit = () => git('-c', 'user.name=Test', '-c', 'user.email=test@example.com', 'commit', '--allow-empty', '-qm', 'test');
  const run = (event, base, output) => spawnSync('bash', ['--noprofile', '--norc', '-c', script], {
    cwd: dir, stdio: 'pipe',
    env: { ...process.env, BASH_ENV: '', GITHUB_EVENT_NAME: event, BASE_SHA: base, GITHUB_OUTPUT: output, RUNNER_TEMP: temp },
  });
  let sequence = 0;
  const routed = (event, base) => {
    // Each step gets a fresh GITHUB_OUTPUT file on a real runner; the script appends.
    const output = path.join(temp, `matrix-${sequence++}.txt`);
    const result = run(event, base, output);
    assert.equal(result.status, 0, String(result.stderr));
    return readFileSync(output, 'utf8').trim();
  };
  // A base predating the router (initial rollout) and any non-PR event run everything.
  commit();
  assert.equal(routed('merge_group', 'missing-ref'), `matrix=${JSON.stringify(matrixFor(ALL_GATES))}`);
  assert.equal(routed('pull_request', 'HEAD'), `matrix=${JSON.stringify(matrixFor(ALL_GATES))}`);
  // Once the base carries the router, a documentation-only pull request routes to lint ...
  mkdirSync(path.join(dir, 'scripts'), { recursive: true });
  writeFileSync(path.join(dir, 'scripts/ci_routes.mjs'), readFileSync(path.join(__dirname, 'ci_routes.mjs')));
  git('add', '.');
  commit();
  mkdirSync(path.join(dir, 'docs'), { recursive: true });
  writeFileSync(path.join(dir, 'docs/TESTING.md'), 'doc');
  git('add', '.');
  commit();
  assert.equal(routed('pull_request', 'HEAD~1'), `matrix=${JSON.stringify(matrixFor(['lint']))}`);
  // ... a tunables change routes to lint/g0/g1/g2/wasm ...
  mkdirSync(path.join(dir, 'configs/tunables'), { recursive: true });
  writeFileSync(path.join(dir, 'configs/tunables/param_registry.toml'), '# tunable');
  git('add', '.');
  commit();
  assert.equal(routed('pull_request', 'HEAD~1'), `matrix=${JSON.stringify(matrixFor(['lint', 'g0', 'g1', 'g2', 'wasm']))}`);
  // ... while a Rust change in the same shape of pull request still runs all six.
  mkdirSync(path.join(dir, 'crates/hoops-core/src'), { recursive: true });
  writeFileSync(path.join(dir, 'crates/hoops-core/src/lib.rs'), '// rust');
  git('add', '.');
  commit();
  assert.equal(routed('pull_request', 'HEAD~1'), `matrix=${JSON.stringify(matrixFor(ALL_GATES))}`);
  // A base that cannot be verified fails closed instead of emitting any matrix.
  const missing = path.join(temp, 'missing.txt');
  const failed = run('pull_request', 'does-not-exist', missing);
  assert.notEqual(failed.status, 0);
  assert.ok(!existsSync(missing) || readFileSync(missing, 'utf8') === '', 'no matrix is emitted when the base cannot be verified');
});
