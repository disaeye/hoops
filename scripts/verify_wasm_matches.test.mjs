import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { spawnSync } from 'node:child_process';
import test from 'node:test';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const script = path.join(__dirname, 'verify_wasm_matches.sh');

function runMatches(args, { failNative = '', failWasm = '' } = {}) {
  const target = mkdtempSync(path.join(tmpdir(), 'hoops wasm gate '));
  const release = path.join(target, 'release');
  const out = path.join(target, 'verify', 'wasm');
  try {
    mkdirSync(release);
    mkdirSync(out, { recursive: true });
    for (const kind of ['spec.bin', 'native.htr', 'commands.json']) {
      writeFileSync(path.join(out, `nba.${kind}`), 'stale');
    }
    writeFileSync(path.join(release, 'hoops-cli'), `#!/usr/bin/env bash
set -eu
[[ $# == 14 && $1 == trace-hashes && $2 == --rule && $4 == --seed && $6 == --ticks && $7 == 200000 && $8 == --require-finished && $9 == --out-spec && \${11} == --out-htr && \${13} == --out-commands ]]
case "$3:$5" in nba:42|fiba:7) ;; *) exit 61 ;; esac
if [[ $3 == "$FAIL_NATIVE" ]]; then echo "native error: $3" >&2; exit 42; fi
printf 'spec:%s' "$3" > "\${10}"
printf 'htr:%s' "$3" > "\${12}"
printf 'commands:%s' "$3" > "\${14}"
`, { mode: 0o755 });
    writeFileSync(path.join(release, 'node'), `#!/usr/bin/env bash
set -eu
[[ $# == 8 && $7 == --commands && $1 == scripts/verify_wasm.mjs && $4 == --require-finished && $5 == --wasm && $6 == "$CARGO_TARGET_DIR/wasm32-unknown-unknown/release/hoops_core.wasm" ]]
rule=\${2##*/}; rule=\${rule%.spec.bin}
[[ $(<"$2") == "spec:$rule" && $(<"$3") == "htr:$rule" && $(<"$8") == "commands:$rule" ]]
if [[ $rule == "$FAIL_WASM" ]]; then echo "WASM error: $rule" >&2; exit 43; fi
echo "verified: $rule"
`, { mode: 0o755 });
    const result = spawnSync('bash', [script, ...args], {
      encoding: 'utf8', timeout: 5000,
      env: { ...process.env, CARGO_TARGET_DIR: target, PATH: `${release}:${process.env.PATH}`, FAIL_NATIVE: failNative, FAIL_WASM: failWasm },
    });
    assert.equal(result.error, undefined, result.error?.message);
    const file = (name) => {
      try { return readFileSync(path.join(out, name), 'utf8'); } catch (error) {
        if (error.code !== 'ENOENT') throw error;
        return null;
      }
    };
    return { ...result, nba: file('nba.log'), fiba: file('fiba.log'), nbaSpec: file('nba.spec.bin'), nbaHtr: file('nba.native.htr'), nbaJournal: file('nba.commands.json') };
  } finally {
    rmSync(target, { recursive: true, force: true });
  }
}

test('WASM match runner verifies both complete references in either mode', () => {
  for (const args of [[], ['--serial']]) {
    const r = runMatches(args);
    assert.equal(r.status, 0, r.stdout + r.stderr);
    assert.match(r.nba, /verified: nba/);
    assert.match(r.fiba, /verified: fiba/);
  }
});

test('native failure clears stale files, skips that verifier and still waits for the other match', () => {
  const r = runMatches([], { failNative: 'nba' });
  assert.equal(r.status, 42, r.stdout + r.stderr);
  assert.match(r.nba, /native error: nba/);
  assert.doesNotMatch(r.nba, /Verify full match/);
  assert.equal(r.nbaSpec, null);
  assert.equal(r.nbaHtr, null);
  assert.equal(r.nbaJournal, null);
  assert.match(r.fiba, /verified: fiba/);
});

test('WASM failure of the second match fails the runner and keeps both logs', () => {
  const r = runMatches([], { failWasm: 'fiba' });
  assert.equal(r.status, 43, r.stdout + r.stderr);
  assert.match(r.nba, /verified: nba/);
  assert.match(r.fiba, /WASM error: fiba/);
  assert.match(r.stdout, /fiba: exit 43/);
});
