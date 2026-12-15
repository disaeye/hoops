import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import test from 'node:test';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
// Structural guard for the merge gate. It freezes what makes the four checks
// binding: triggers, the frozen gate set, the required aggregation and the
// evidence upload. Timing, caching and the pull-request routing job may
// change; these may not. Routing invariants live in ci_routed_workflow.test.mjs.
const workflow = readFileSync(path.join(__dirname, '../.github/workflows/ci.yml'), 'utf8');

const GATE_NAMES = {
  lint: 'Format, Clippy and JS',
  rust: 'Rust workspace tests',
  wasm: 'NBA and FIBA native/WASM parity',
  browser: 'Chromium viewer regression',
};

const requiredJob = workflow.slice(workflow.indexOf('\n  required:'));

test('every push, pull request and merge-queue run can execute all four gates', () => {
  const triggers = workflow.slice(0, workflow.indexOf('\npermissions:'));
  assert.match(triggers, /\n\s+pull_request:\s*\n/);
  assert.match(triggers, /\n\s+push:\s*\n\s+branches: \[main\]/);
  assert.match(triggers, /\n\s+merge_group:/);
  assert.doesNotMatch(triggers, /paths-ignore|paths:/, 'no path filter may skip gates');
  assert.match(workflow, /fail-fast: false/);
  // The full matrix is what non-PR events, unknown paths and a base without a
  // router run; it must stay the frozen four gates in their fixed order.
  const fullMatrix = workflow.match(/matrix=(\{"include":\[.*\]\})'/)?.[1];
  assert.ok(fullMatrix, 'the route step carries the full four-gate fallback matrix');
  assert.deepEqual(
    JSON.parse(fullMatrix).include.map(({ gate, name }) => [gate, name]),
    Object.entries(GATE_NAMES),
  );
  assert.match(workflow, /run: bash scripts\/check\.sh "\$HOOPS_CHECK"/);
  assert.doesNotMatch(workflow, /continue-on-error/);
});

test('the required check aggregates routing and every executed matrix job unconditionally', () => {
  assert.match(requiredJob, /name: Quality gates required/);
  assert.equal((requiredJob.match(/\n    needs: \[route, checks\]\n/g) ?? []).length, 1, 'exactly one routing input and one aggregation input');
  assert.match(requiredJob, /if: \$\{\{ always\(\) \}\}/);
  assert.match(requiredJob, /ROUTE: \$\{\{ needs\.route\.result \}\}/);
  assert.match(requiredJob, /RESULT: \$\{\{ needs\.checks\.result \}\}/);
  assert.match(requiredJob, /run: test "\$ROUTE" = success && test "\$RESULT" = success/);
});

test('evidence and caches are configured without weakening the gates', () => {
  assert.match(workflow, /actions\/upload-artifact@[0-9a-f]{40}[^\n]*# v6\.0\.0/);
  assert.match(workflow, /retention-days: 7/);
  const cache = workflow.slice(workflow.indexOf('Swatinem/rust-cache'), workflow.indexOf('setup-node', workflow.indexOf('Swatinem/rust-cache')));
  assert.match(cache, /key: \$\{\{ matrix\.gate \}\}/);
  assert.match(cache, /save-if: \$\{\{ github\.event_name == 'push' && github\.ref == 'refs\/heads\/main' \}\}/);
  assert.match(cache, /cache-on-failure: true/);
  // Measured on hosted runners (run 48462987203): cargo rebuilds path crates
  // after checkout regardless of the cache, so caching them only grows the cache.
  assert.doesNotMatch(cache, /cache-workspace-crates:\s*true/);
});
