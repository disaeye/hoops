#!/usr/bin/env node
// Build-time matrix in a scratch copy of the workspace. Measures, per variant, a cold
// dev build, a hot no-op rebuild, a one-line change in hoops-core, a one-line change in
// hoops-server, one integration-test binary rebuild, and the link pass of each native
// binary and of the hoops-core cdylib. The working tree and its target/ are untouched.
//
//   HOOPS_BUILD_MATRIX_DIR=~/.cache node scripts/build_matrix.mjs [--keep] [variant ...]
// Variants: base lld line lld+line rlib (default: base). Results are appended, as JSON
// lines, to the scratch directory named on stdout. Use a disk-backed directory.
// RUSTC_BOOTSTRAP is used only for the isolated rustc link timing probes; it is
// not needed by the development build or ordinary benchmark runs.
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(__dirname, '..');
const args = process.argv.slice(2);
const keep = args.includes('--keep');
const variants = args.filter((a) => !a.startsWith('--'));
const supported = new Set(['base', 'lld', 'line', 'lld+line', 'rlib']);
if (args.some((a) => a !== '--keep' && !supported.has(a))) {
  console.error('Usage: node scripts/build_matrix.mjs [--keep] [base|lld|line|lld+line|rlib ...]');
  process.exit(2);
}
if (process.env.RUSTFLAGS || process.env.CARGO_ENCODED_RUSTFLAGS || process.env.CARGO_BUILD_TARGET) {
  console.error('build_matrix.mjs: unset custom Rust flags and build target for a comparable matrix');
  process.exit(2);
}
const rustc = spawnSync('rustc', ['-vV'], { cwd: root, encoding: 'utf8' });
const sysroot = spawnSync('rustc', ['--print', 'sysroot'], { cwd: root, encoding: 'utf8' });
const host = rustc.stdout?.match(/^host: (.*)$/m)?.[1];
if (rustc.status !== 0 || sysroot.status !== 0 || !host || !/^(aarch64|x86_64)-unknown-linux-gnu$/.test(host)) {
  throw new Error('build_matrix.mjs: pinned Rust toolchain and a GNU/Linux host required');
}
const gccLld = path.join(sysroot.stdout.trim(), 'lib/rustlib', host, 'bin/gcc-ld');
if (variants.some((v) => v.includes('lld')) && !fs.existsSync(path.join(gccLld, 'ld.lld'))) {
  throw new Error('build_matrix.mjs: toolchain ld.lld not available');
}
const scratchParent = path.resolve(process.env.HOOPS_BUILD_MATRIX_DIR ?? path.join(os.homedir(), '.cache'));
fs.mkdirSync(scratchParent, { recursive: true });
const scratch = fs.mkdtempSync(path.join(scratchParent, 'hoops-build-matrix-'));
const results = path.join(scratch, 'results.jsonl');

const COPY = ['crates', 'configs', 'viewer', 'Cargo.toml', 'Cargo.lock', 'rust-toolchain.toml', 'package.json', '.node-version'];
const LINK_TARGETS = [['hoops-server', 'hoops-server'], ['hoops-cli', 'hoops-cli'], ['hoops-core', null]];

function copyWorkspace(dir) {
  fs.mkdirSync(dir, { recursive: true });
  for (const name of COPY) fs.cpSync(path.join(root, name), path.join(dir, name), { recursive: true });
}

function applyVariant(dir, variant) {
  const config = [];
  if (variant.includes('lld')) {
    config.push(`[target.${host}]\nrustflags = ["-C", "link-arg=-fuse-ld=lld"]\n`);
  }
  if (variant.includes('line')) config.push('[profile.dev]\ndebug = "line-tables-only"\n');
  if (config.length) {
    fs.mkdirSync(path.join(dir, '.cargo'));
    fs.writeFileSync(path.join(dir, '.cargo/config.toml'), config.join('\n'));
  }
  if (variant === 'rlib') {
    const manifest = path.join(dir, 'crates/hoops-core/Cargo.toml');
    fs.writeFileSync(manifest, fs.readFileSync(manifest, 'utf8').replace('crate-type = ["rlib", "cdylib"]', 'crate-type = ["rlib"]'));
  }
}

function cargo(dir, target, argv, extraEnv = {}) {
  const started = process.hrtime.bigint();
  const out = spawnSync('cargo', argv, {
    cwd: dir, encoding: 'utf8', maxBuffer: 1 << 28,
    env: { ...process.env, CARGO_TARGET_DIR: target, PATH: `${gccLld}:${process.env.PATH}`, ...extraEnv },
  });
  const wall = Number(process.hrtime.bigint() - started) / 1e9;
  if (out.status !== 0) throw new Error(`cargo ${argv.join(' ')} exited ${out.status}\n${out.stderr.slice(-4000)}`);
  return { wall, stderr: out.stderr };
}

function disk(target) {
  return Number(spawnSync('du', ['-sk', target], { encoding: 'utf8' }).stdout.split('\t')[0]) * 1024;
}

function appendLine(file, tag) {
  fs.appendFileSync(file, `\n// build-matrix ${tag} ${Date.now()}\n`);
}

function linkPass(dir, target, [pkg, bin]) {
  const argv = ['rustc', '--locked', '-p', pkg, ...(bin ? ['--bin', bin] : []), '--', '-Ztime-passes'];
  const { stderr } = cargo(dir, target, argv, { RUSTC_BOOTSTRAP: '1' });
  const pass = [...stderr.matchAll(/^time:\s+([\d.]+);.*\tlink$/gm)].map((m) => Number(m[1]));
  if (pass.length !== 1) throw new Error(`expected one link pass for ${pkg}: ${pass}`);
  return pass[0];
}

function measure(variant) {
  const dir = fs.mkdtempSync(path.join(scratch, `${variant}-`));
  const repo = path.join(dir, 'repo');
  const target = path.join(dir, 'target');
  copyWorkspace(repo);
  applyVariant(repo, variant);
  const build = ['build', '--locked', '--offline', '-p', 'hoops-cli', '-p', 'hoops-server'];
  const test = ['test', '--locked', '--offline', '-p', 'hoops-server', '--test', 'server_integration', '--no-run'];
  const record = { variant, host, rustc: rustc.stdout.trim(), cpus: os.availableParallelism(), load: os.loadavg()[0], started: new Date().toISOString(),
    cold: 0, disk_after_cold: 0, hot: 0, core_line: 0, downstream_line: 0, first_test: 0, single_test: 0, disk_final: 0, link: {}, binary_bytes: {} };
  record.cold = cargo(repo, target, build).wall;
  record.disk_after_cold = disk(target);
  record.hot = cargo(repo, target, build).wall;
  appendLine(path.join(repo, 'crates/hoops-core/src/hash.rs'), 'core');
  record.core_line = cargo(repo, target, build).wall;
  appendLine(path.join(repo, 'crates/hoops-server/src/config.rs'), 'downstream');
  record.downstream_line = cargo(repo, target, build).wall;
  record.first_test = cargo(repo, target, test).wall;
  appendLine(path.join(repo, 'crates/hoops-server/tests/server_integration.rs'), 'test');
  record.single_test = cargo(repo, target, test).wall;
  record.disk_final = disk(target);
  record.link = Object.fromEntries(LINK_TARGETS.map((t) => [t[0], linkPass(repo, target, t)]));
  record.binary_bytes = Object.fromEntries([
    ['hoops-server', path.join(target, 'debug/hoops-server')],
    ['hoops-cli', path.join(target, 'debug/hoops-cli')],
    ['libhoops_core.so', path.join(target, 'debug/libhoops_core.so')],
  ].map(([name, p]) => [name, fs.existsSync(p) ? fs.statSync(p).size : null]));
  fs.appendFileSync(results, `${JSON.stringify(record)}\n`);
  if (!keep) fs.rmSync(dir, { recursive: true, force: true });
  const s = (n) => `${n.toFixed(2)}s`;
  console.log(`${variant}: cold ${s(record.cold)} hot ${s(record.hot)} core ${s(record.core_line)} downstream ${s(record.downstream_line)} test ${s(record.single_test)} link ${Object.entries(record.link).map(([k, v]) => `${k} ${s(v)}`).join(', ')} disk ${(record.disk_final / 2 ** 30).toFixed(2)}GiB`);
}

console.log(scratch);
for (const variant of (variants.length ? variants : ['base'])) measure(variant);
