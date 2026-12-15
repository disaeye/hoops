import assert from 'node:assert/strict';
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { spawnSync } from 'node:child_process';
import test from 'node:test';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const script = path.join(__dirname, 'test_fast.sh');

function runFast(args, { stdout = '', code = 0, fastDev = '0' } = {}) {
  const dir = mkdtempSync(path.join(tmpdir(), 'hoops-fast-test-'));
  const fakeCargo = path.join(dir, 'cargo');
  const calls = path.join(dir, 'calls');
  try {
    writeFileSync(fakeCargo, `#!/usr/bin/env bash\nprintf '%s\\n' "$@" > "$CALLS"\nprintf '%s' "$FAKE_STDOUT"\nexit "$FAKE_STATUS"\n`, { mode: 0o755 });
    const result = spawnSync('bash', [script, ...args], {
      encoding: 'utf8',
      timeout: 5000,
      env: {
        ...process.env,
        PATH: `${dir}:${process.env.PATH}`,
        CALLS: calls,
        FAKE_STDOUT: stdout,
        FAKE_STATUS: String(code),
        HOOPS_FAST_DEV: fastDev,
        RUSTFLAGS: '',
        CARGO_ENCODED_RUSTFLAGS: '',
        CARGO_BUILD_TARGET: '',
      },
    });
    assert.equal(result.error, undefined, result.error?.message);
    let argv = null;
    try { argv = readFileSync(calls, 'utf8').trimEnd().split('\n'); } catch (e) {
      if (e.code !== 'ENOENT') throw e;
    }
    return { ...result, argv };
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

const pass = '\nrunning 1 test\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n';

test('fast runner rejects a target shared by two selected packages', () => {
  const metadata = spawnSync('cargo', ['metadata', '--locked', '--offline', '--no-deps', '--format-version', '1'], {
    encoding: 'utf8', timeout: 5000,
  });
  assert.equal(metadata.status, 0, metadata.stderr);
  const packages = JSON.parse(metadata.stdout).packages;
  const seen = new Map();
  for (const pkg of packages) {
    for (const target of pkg.targets.filter((t) => t.kind.includes('test'))) {
      assert.equal(seen.has(target.name), false, `duplicate test target ${target.name}: ${seen.get(target.name)} and ${pkg.name}`);
      seen.set(target.name, pkg.name);
    }
  }
});

test('fast runner aligns workspace integration features and forwards exact filters', () => {
  const samples = [
    ['hoops-core', 'on_ball_policies'],
    ['hoops-config', 'playbook_responsibility'],
    ['hoops-output', 'output_tests'],
    ['hoops-audit', 'slice_golden'],
    ['hoops-server', 'server_integration'],
    ['hoops-cli', 'gates'],
  ];
  for (const [pkg, target] of samples) {
    const r = runFast(['--package', pkg, '--target', target, 'my_test', '--', '--exact'], { stdout: pass });
    assert.equal(r.status, 0, `${pkg}/${target}: ${r.stderr}`);
    const expected = ['test', '--locked', '--package', pkg];
    for (const selected of ['hoops-core', 'hoops-audit', 'hoops-server']) {
      if (selected !== pkg) expected.push('--package', selected);
    }
    expected.push('--test', target, 'my_test', '--', '--exact');
    assert.deepEqual(r.argv, expected);
  }
});

test('fast runner keeps library tests scoped to the requested package', () => {
  const r = runFast(['--package', 'hoops-server', '--target', 'lib', 'wal::tests::a', '--', '--exact'], { stdout: pass });
  assert.equal(r.status, 0, r.stderr);
  assert.deepEqual(r.argv, ['test', '--locked', '--package', 'hoops-server', '--lib', 'wal::tests::a', '--', '--exact']);
});

test('fast runner fails on missing or zero-test summaries and preserves cargo failure', () => {
  for (const stdout of ['', 'running 0 tests\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 1 filtered out; finished in 0.00s\n']) {
    const r = runFast(['--package', 'hoops-core', '--target', 'on_ball_policies', 'typo'], { stdout });
    assert.equal(r.status, 1, r.stdout);
  }
  const failure = runFast(['--package', 'hoops-core', '--target', 'on_ball_policies'], { stdout: 'compile error\n', code: 101 });
  assert.equal(failure.status, 101);
});

const rustHost = spawnSync('rustc', ['-vV'], { encoding: 'utf8' });
const rustSysroot = spawnSync('rustc', ['--print', 'sysroot'], { encoding: 'utf8' });
const rustTarget = rustHost.stdout?.match(/^host: (.*)$/m)?.[1];
const hasDevLld = process.platform === 'linux' && /^(aarch64|x86_64)-unknown-linux-gnu$/.test(rustTarget ?? '')
  && existsSync(path.join(rustSysroot.stdout?.trim() ?? '', 'lib/rustlib', rustTarget, 'bin/gcc-ld/ld.lld'));

test('opt-in native profile preserves exact selection and zero-test/failure guards', { skip: !hasDevLld }, () => {
  const args = ['--package', 'hoops-core', '--target', 'on_ball_policies', 'my_test', '--', '--exact'];
  const r = runFast(args, { stdout: pass, fastDev: '1' });
  assert.equal(r.status, 0, r.stderr);
  assert.deepEqual(r.argv.slice(0, 5), ['--config', 'profile.dev.debug="line-tables-only"', '--config', r.argv[3], 'test']);
  assert.match(r.argv[3], /^target\.(aarch64|x86_64)-unknown-linux-gnu\.rustflags=/);
  assert.deepEqual(r.argv.slice(5), ['--locked', '--package', 'hoops-core', '--package', 'hoops-audit', '--package', 'hoops-server', '--test', 'on_ball_policies', 'my_test', '--', '--exact']);
  assert.equal(runFast(args, { stdout: '', fastDev: '1' }).status, 1);
  assert.equal(runFast(args, { stdout: 'compile error\n', code: 101, fastDev: '1' }).status, 101);
  assert.equal(runFast(args, { stdout: pass, fastDev: 'yes' }).status, 2);
});

test('fast runner rejects malformed or summary-hiding arguments', () => {
  for (const args of [[], ['--package', 'hoops-core', '--target', ''], ['--package', 'hoops-server', '--target', 'on_ball_policies'], ['--package', 'hoops-config', '--target', 'slice_golden'], ['--package', 'hoops-cli', '--target', 'server_integration'], ['--package', 'hoops-core', '--target', '../other'], ['--package', 'hoops-core', '--target', 'lib', '--', '--list'], ['--package', 'hoops-core', '--target', 'lib', 'a', 'b']]) {
    const r = runFast(args);
    assert.equal(r.status, 2, `args=${JSON.stringify(args)} stderr=${r.stderr}`);
    assert.equal(r.argv, null);
  }
});
