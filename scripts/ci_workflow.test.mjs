import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import test from 'node:test';

const workflow = readFileSync(path.join(import.meta.dirname, '../.github/workflows/ci.yml'), 'utf8');
const requiredJob = workflow.slice(workflow.indexOf('\n  required:'));

test('the merge gate runs on PRs, main pushes and merge queue events', () => {
  const triggers = workflow.slice(0, workflow.indexOf('\npermissions:'));
  assert.match(triggers, /\n\s+pull_request:\s*\n/);
  assert.match(triggers, /\n\s+push:\s*\n\s+branches: \[main\]/);
  assert.match(triggers, /\n\s+merge_group:/);
  assert.doesNotMatch(triggers, /paths-ignore|paths:/, 'no path filter may skip the workflow');
  assert.doesNotMatch(workflow, /continue-on-error:\s*true/);
});

test('the required check fails closed on route or matrix failure, skip or cancellation', () => {
  assert.match(requiredJob, /if: \$\{\{ always\(\) \}\}/);
  assert.match(requiredJob, /needs: \[route, checks\]/);
  assert.match(requiredJob, /ROUTE: \$\{\{ needs\.route\.result \}\}/);
  assert.match(requiredJob, /RESULT: \$\{\{ needs\.checks\.result \}\}/);
  assert.match(requiredJob, /run: test "\$ROUTE" = success && test "\$RESULT" = success/);
});

// Model the shell condition used by the required job, including non-success states.
function requiredResult(route, checks) {
  return route === 'success' && checks === 'success' ? 0 : 1;
}

test('only successful routing and checks produce a successful required result', () => {
  assert.equal(requiredResult('success', 'success'), 0);
  for (const route of ['failure', 'cancelled', 'skipped']) assert.equal(requiredResult(route, 'success'), 1);
  for (const checks of ['failure', 'cancelled', 'skipped']) assert.equal(requiredResult('success', checks), 1);
});
