#!/usr/bin/env node
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const DOCS_DIR = path.join(ROOT, 'docs');

function readText(relPath) {
  return fs.readFileSync(path.join(ROOT, relPath), 'utf8');
}

function stripFencedCode(md) {
  return md.replace(/^```[\s\S]*?^```/gm, '');
}

function extractRelativeLinks(md) {
  const cleaned = stripFencedCode(md).replace(/`[^`]*`/g, '');
  const links = [];
  const re = /(?<!!)\[[^\]]*\]\(([^)]+)\)/g;
  for (const m of cleaned.matchAll(re)) {
    const rawTarget = m[1].trim();
    if (!rawTarget || /^(https?:|mailto:|#)/i.test(rawTarget)) continue;
    const withoutHash = rawTarget.split('#')[0];
    if (withoutHash) links.push(withoutHash);
  }
  return links;
}

// 1. Deleted legacy docs must stay gone and unreferenced
for (const retired of [
  'BASELINE_HANDOFF.md',
  'IMPLEMENTATION_PLAN.md',
  'BASKETBALL_CAPABILITIES.md',
  'COURT_NAVIGATION.md',
  'FILMROOM_FIX_PLAN.md',
  'FILMROOM_REGRESSION.md',
  'FIX_PLAN.md',
  'ROOT_CAUSE_ISS-012.md',
]) {
  const retiredPath = path.join(DOCS_DIR, retired);
  assert.equal(fs.existsSync(retiredPath), false, `Retired doc must not exist: docs/${retired}`);
  for (const entry of fs.readdirSync(DOCS_DIR)) {
    if (!entry.endsWith('.md')) continue;
    const body = readText(path.join('docs', entry));
    assert.equal(
      body.includes(retired),
      false,
      `docs/${entry} contains stale reference to ${retired}`,
    );
  }
  for (const relSrc of [
    'crates/hoops-core/src/engine/offense.rs',
    'crates/hoops-core/tests/m3_m4_rules_rotation.rs',
    'crates/hoops-output/src/player_cards.rs',
  ]) {
    const srcBody = readText(relSrc);
    assert.equal(
      srcBody.includes(retired),
      false,
      `${relSrc} still references retired doc ${retired}`,
    );
  }
}

// 2. All relative markdown links in docs/*.md must resolve on disk
const docFiles = fs.readdirSync(DOCS_DIR).filter((f) => f.endsWith('.md')).sort();
assert.ok(docFiles.includes('README.md'), 'docs/README.md is missing');
for (const file of docFiles) {
  const absDoc = path.join(DOCS_DIR, file);
  const content = fs.readFileSync(absDoc, 'utf8');
  if (file !== 'README.md') {
    assert.ok(
      readText('docs/README.md').includes(file),
      `docs/README.md must index docs/${file}`,
    );
  }
  for (const target of extractRelativeLinks(content)) {
    const resolved = path.resolve(DOCS_DIR, target);
    assert.ok(
      fs.existsSync(resolved),
      `Broken link in docs/${file}: (${target}) -> ${path.relative(ROOT, resolved)}`,
    );
  }
}

// 3. Toolchain & config invariants -> docs/ARCHITECTURE.md
const toolchain = readText('rust-toolchain.toml');
const channelMatch = toolchain.match(/channel\s*=\s*"([^"]+)"/);
assert.ok(channelMatch, 'Unable to parse channel from rust-toolchain.toml');
const archDoc = readText('docs/ARCHITECTURE.md');
assert.ok(
  archDoc.includes(`channel = "${channelMatch[1]}"`),
  `docs/ARCHITECTURE.md must match rust-toolchain.toml channel = "${channelMatch[1]}"`,
);

const compilerRs = readText('crates/hoops-config/src/compiler.rs');
assert.ok(compilerRs.includes('base_scheme > 3'), 'Expected base_scheme 0..=3 check in compiler.rs');
assert.ok(archDoc.includes('0..=3'), 'docs/ARCHITECTURE.md must document base_scheme range 0..=3');

// 4. Frozen wire constants & WASM exports -> docs/WIRE_PROTOCOL.md
const wireDoc = readText('docs/WIRE_PROTOCOL.md');
const tunablesRs = readText('crates/hoops-core/src/wire_schema_v1/tunables.rs');
const enumsRs = readText('crates/hoops-core/src/wire_schema_v1/enums.rs');
const framesRs = readText('crates/hoops-core/src/wire_schema_v1/frames.rs');
const sidecarRs = readText('crates/hoops-core/src/wire_schema_v1/sidecar.rs');
const wasmAbiRs = readText('crates/hoops-core/src/wasm_abi.rs');

function matchConst(src, pattern, label) {
  const m = src.match(pattern);
  assert.ok(m, `Could not find ${label} in source`);
  return m[1];
}

const wireV2 = matchConst(tunablesRs, /pub const WIRE_V2:\s*u16\s*=\s*(\d+);/, 'WIRE_V2');
const fieldCount = matchConst(tunablesRs, /pub const FIELD_COUNT:\s*usize\s*=\s*(\d+);/, 'FIELD_COUNT');
const scalarCount = matchConst(tunablesRs, /pub const SCALAR_COUNT:\s*usize\s*=\s*(\d+);/, 'SCALAR_COUNT');
const publicBytes = matchConst(framesRs, /pub const PUBLIC_FRAME_BYTES:\s*usize\s*=\s*(\d+);/, 'PUBLIC_FRAME_BYTES');
const debugBytes = matchConst(framesRs, /pub const DEBUG_FRAME_BYTES:\s*usize\s*=\s*(\d+);/, 'DEBUG_FRAME_BYTES');
const sidecarBytes = matchConst(sidecarRs, /pub const SELF_COACH_SIDECAR_BYTES:\s*usize\s*=\s*(\d+);/, 'SELF_COACH_SIDECAR_BYTES');
const ruleCount = matchConst(enumsRs, /impl RuleCode[\s\S]*?pub const COUNT:\s*usize\s*=\s*(\d+);/, 'RuleCode::COUNT');
const rejectCount = matchConst(enumsRs, /impl CommandRejectReason[\s\S]*?pub const COUNT:\s*usize\s*=\s*(\d+);/, 'CommandRejectReason::COUNT');
const abortCount = matchConst(enumsRs, /impl CommandAbortReason[\s\S]*?pub const COUNT:\s*usize\s*=\s*(\d+);/, 'CommandAbortReason::COUNT');
const wasmExports = wasmAbiRs.match(/pub\s+(?:unsafe\s+)?extern\s+"C"\s+fn\s+([a-zA-Z0-9_]+)/g) || [];

for (const [token, desc] of [
  [`WIRE_V2 = ${wireV2}`, 'WIRE_V2'],
  [`FIELD_COUNT = ${fieldCount}`, 'EngineTunables::FIELD_COUNT'],
  [`SCALAR_COUNT = ${scalarCount}`, 'EngineTunables::SCALAR_COUNT'],
  [`${publicBytes} B`, 'PUBLIC_FRAME_BYTES'],
  [`${debugBytes} B`, 'DEBUG_FRAME_BYTES'],
  [`${sidecarBytes} B`, 'SELF_COACH_SIDECAR_BYTES'],
  [`RuleCode::COUNT = ${ruleCount}`, 'RuleCode::COUNT'],
  [`CommandRejectReason::COUNT = ${rejectCount}`, 'CommandRejectReason::COUNT'],
  [`CommandAbortReason::COUNT = ${abortCount}`, 'CommandAbortReason::COUNT'],
  [`共 **${wasmExports.length}** 个`, 'WASM ABI export count'],
]) {
  assert.ok(wireDoc.includes(token), `docs/WIRE_PROTOCOL.md missing or stale ${desc} (expected "${token}")`);
}

for (const exportLine of wasmExports) {
  const fnName = exportLine.split(/\s+/).pop();
  assert.ok(wireDoc.includes(fnName), `docs/WIRE_PROTOCOL.md missing WASM export: ${fnName}`);
}

// 5. Calibration guardrails -> docs/TESTING.md
const calibrateRs = readText('crates/hoops-audit/src/calibrate.rs');
const testingDoc = readText('docs/TESTING.md');
assert.ok(
  calibrateRs.includes('"avg_tpa_share",\n            report.avg_tpa_share,\n            0.36,\n            0.44') ||
    /avg_tpa_share[\s\S]{0,80}0\.36[\s\S]{0,30}0\.44/.test(calibrateRs),
  'Unexpected avg_tpa_share range in calibrate.rs; update verify_docs.mjs and docs/TESTING.md',
);
assert.ok(
  /ast_pct[\s\S]{0,60}0\.60[\s\S]{0,30}0\.66/.test(calibrateRs),
  'Unexpected ast_pct range in calibrate.rs; update verify_docs.mjs and docs/TESTING.md',
);
assert.ok(testingDoc.includes('avg_tpa_share [0.36, 0.44]'), 'docs/TESTING.md missing NBA avg_tpa_share [0.36, 0.44]');
assert.ok(testingDoc.includes('ast_pct [0.60, 0.66]'), 'docs/TESTING.md missing NBA ast_pct [0.60, 0.66]');

// 6. Viewer UI labels & toggles -> docs/VIEWER.md
const viewerHtml = readText('viewer/index.html');
const viewerDoc = readText('docs/VIEWER.md');
for (const label of ['对局列表', '临场执教', '文字战报', 'lyr-cone', 'lyr-screen', 'lyr-matchup', 'lyr-trail', 'lyr-gravity', 'lyr-pass']) {
  assert.ok(viewerHtml.includes(label), `viewer/index.html missing expected label/id: ${label}`);
  assert.ok(viewerDoc.includes(label), `docs/VIEWER.md missing UI label/id: ${label}`);
}

console.log(`verify_docs.mjs passed (${docFiles.length} docs checked, ${wasmExports.length} WASM exports verified).`);
