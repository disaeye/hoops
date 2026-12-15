import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import test from 'node:test';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const script = path.join(__dirname, 'sim_reference.sh');

function fakeRun(fail = '', code = '2', nonempty = false) {
  const dir = mkdtempSync(path.join(tmpdir(), 'hoops-sim-reference-test-'));
  const fake = path.join(dir, 'fake-cli');
  const out = path.join(dir, 'out');
  try {
    writeFileSync(fake, `#!/usr/bin/env bash
set -eu
printf '%s\n' "$3" >> "$CALLS"
if [[ "$3" == "$FAIL" ]]; then exit "$CODE"; fi
printf '{}\n'
`, { mode: 0o755 });
    if (nonempty) {
      const setup = spawnSync('mkdir', ['-p', out]);
      assert.equal(setup.status, 0);
      writeFileSync(path.join(out, 'stale'), 'stale');
    }
    const result = spawnSync('bash', [script, fake, out], {
      encoding: 'utf8', timeout: 5000,
      env: { ...process.env, FAIL: fail, CODE: code, CALLS: path.join(dir, 'calls') },
    });
    assert.equal(result.error, undefined, result.error?.message);
    let statuses = '';
    try { statuses = readFileSync(path.join(out, 'exit-status.tsv'), 'utf8'); } catch (error) { if (error.code !== 'ENOENT') throw error; }
    return { status: result.status, stderr: result.stderr, statuses };
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

test('reference harness records partial slice-diff and calibration exit codes', () => {
  const slice = fakeRun('slice-diff', '3');
  // The identity comparison is also slice-diff and must succeed; failing it is not ignored.
  assert.equal(slice.status, 3);
  assert.match(slice.statuses, /^nba\.slice-diff\t3$/m);
  const calibration = fakeRun('calibrate', '1');
  assert.equal(calibration.status, 0, calibration.stderr);
  assert.match(calibration.statuses, /^calibrate\t1$/m);
});

test('reference harness fails closed on unexpected errors and stale output', () => {
  const diff = fakeRun('slice-diff', '2');
  assert.equal(diff.status, 2);
  assert.match(diff.stderr, /failed unexpectedly with exit 2/);
  assert.match(diff.statuses, /^nba\.slice-diff\t2$/m);
  const calibration = fakeRun('calibrate', '101');
  assert.equal(calibration.status, 101);
  assert.match(calibration.stderr, /failed unexpectedly with exit 101/);
  const stale = fakeRun('', '0', true);
  assert.equal(stale.status, 2);
  assert.match(stale.stderr, /output directory is not empty/);
});
