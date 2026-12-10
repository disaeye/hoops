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
  'BASKETBALL_LOGIC_ARCHITECTURE_AUDIT.md',
  'DECISION_AND_POSSESSION_DESIGN.md',
  'DECISION_CALLSITE_AUDIT.md',
  'DECISION_DELIVERY_STATUS.md',
  'DECISION_DEFERRED_ISSUES.md',
  'FULL_GAME_ROOT_CAUSE_AUDIT.md',
  'START_PLAY_HANDOFF_CASES.md',
  'CLUTCH_PROCESS_CASE.md',
  'HOLD_COMMITMENT_CASES.md',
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
    'crates/hoops-core/src/engine/clutch_probe.rs',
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

// 3. Toolchain, MDA structure & config invariants -> docs/ARCHITECTURE.md
const toolchain = readText('rust-toolchain.toml');
const channelMatch = toolchain.match(/channel\s*=\s*"([^"]+)"/);
assert.ok(channelMatch, 'Unable to parse channel from rust-toolchain.toml');
const archDoc = readText('docs/ARCHITECTURE.md');
assert.ok(
  archDoc.includes(`channel = "${channelMatch[1]}"`),
  `docs/ARCHITECTURE.md must match rust-toolchain.toml channel = "${channelMatch[1]}"`,
);
for (const mdaHeading of ['## 1. CIM', '## 2. PIM', '## 3. PSM']) {
  assert.ok(archDoc.includes(mdaHeading), `docs/ARCHITECTURE.md missing MDA layer heading: ${mdaHeading}`);
}

const compilerRs = readText('crates/hoops-config/src/compiler.rs');
assert.ok(compilerRs.includes('base_scheme > 3'), 'Expected base_scheme 0..=3 check in compiler.rs');
assert.ok(archDoc.includes('0..=3'), 'docs/ARCHITECTURE.md must document base_scheme range 0..=3');

// 4. Frozen wire constants & WASM exports -> docs/WIRE_PROTOCOL.md
const wireDoc = readText('docs/WIRE_PROTOCOL.md');
const tunablesRs = readText('crates/hoops-spec/src/tunables.rs');
const enumsRs = readText('crates/hoops-spec/src/enums.rs');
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
// Only the frozen production export set is documented; exports gated behind an
// optional feature (the companion verifier) are excluded from the count.
const productionAbiRs = wasmAbiRs.replace(
  /#\[cfg\(feature = "[^"]+"\)\]\s*#\[no_mangle\]\s*pub\s+(?:unsafe\s+)?extern\s+"C"\s+fn\s+[a-zA-Z0-9_]+/g,
  '',
);
const wasmExports = productionAbiRs.match(/pub\s+(?:unsafe\s+)?extern\s+"C"\s+fn\s+([a-zA-Z0-9_]+)/g) || [];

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
  calibrateRs.includes('avg_tpa_share') && calibrateRs.includes('ast_pct'),
  'crates/hoops-audit/src/calibrate.rs missing realism metric definitions',
);
assert.ok(
  testingDoc.includes('## 性能、校准和夹具维护') && testingDoc.includes('calibrate.rs'),
  'docs/TESTING.md missing calibration/maintenance documentation section',
);

// 6. Viewer UI labels & toggles -> docs/VIEWER.md
const viewerHtml = readText('viewer/index.html');
const viewerDoc = readText('docs/VIEWER.md');
for (const label of ['对局列表', '临场执教', '文字战报', 'lyr-cone', 'lyr-screen', 'lyr-matchup', 'lyr-trail', 'lyr-gravity', 'lyr-pass']) {
  assert.ok(viewerHtml.includes(label), `viewer/index.html missing expected label/id: ${label}`);
  assert.ok(viewerDoc.includes(label), `docs/VIEWER.md missing UI label/id: ${label}`);
}

// 7. Basketball logic contract, M1-M4 evolution plan, validation order & unified issue ledger
const planDoc = 'BASKETBALL_REALISM_PLAN.md';
const processRef = 'TESTING.md#比赛过程验收';
const issueRef = 'CODE_ISSUES.md#比赛链索引';

function requireLink(file, content, target) {
  const links = stripFencedCode(content).replace(/`[^`]*`/g, '');
  assert.ok(links.includes(`](${target})`), `docs/${file} must link to ${target}`);
  const [targetFile, anchor] = target.split('#');
  if (anchor) {
    const headings = stripFencedCode(readText(`docs/${targetFile}`)).split('\n');
    assert.ok(headings.some((line) => /^#{1,6}\s/.test(line) && line.replace(/^#+\s+/, '') === anchor),
      `docs/${targetFile} missing contract heading: ${anchor}`);
  }
}

function headingSection(file, content, heading) {
  const lines = stripFencedCode(content).split('\n');
  const start = lines.indexOf(heading);
  assert.notEqual(start, -1, `docs/${file} missing contract heading: ${heading}`);
  const end = lines.findIndex((line, i) => i > start && /^#{1,2} /.test(line));
  return lines.slice(start + 1, end === -1 ? undefined : end).join('\n');
}

for (const [file, targets] of [
  ['README.md', [planDoc, 'ARCHITECTURE.md#比赛逻辑合同', processRef, issueRef]],
  ['ARCHITECTURE.md', [planDoc, 'WIRE_PROTOCOL.md', 'POSSESSION_RULES_AUDIT.md', 'VIEWER.md', issueRef]],
  ['BASKETBALL_REALISM_PLAN.md', [processRef, issueRef]],
  ['TESTING.md', [planDoc, 'ARCHITECTURE.md#比赛逻辑合同', 'POSSESSION_RULES_AUDIT.md', 'SLICE_GOLDEN.md']],
  ['CODE_ISSUES.md', [planDoc, processRef]],
  ['VIEWER.md', ['WIRE_PROTOCOL.md#权威比赛投影', issueRef]],
  ['WIRE_PROTOCOL.md', ['VIEWER.md#权威比赛状态的展示边界', planDoc]],
]) {
  const doc = readText(`docs/${file}`);
  for (const target of targets) requireLink(file, doc, target);
}

const owners = headingSection('ARCHITECTURE.md', archDoc, '### 配置所有权');
assert.ok(owners.includes(`${fieldCount} 字段 / ${scalarCount} 标量`) && owners.includes('不再追加'),
  'ARCHITECTURE.md must retain the EngineTunables ownership and frozen layout boundary');
headingSection('ARCHITECTURE.md', archDoc, '### 比赛逻辑合同');

const realismPlan = readText(`docs/${planDoc}`);
for (const milestone of ['### M1', '### M2', '### M3', '### M4']) {
  assert.ok(realismPlan.includes(milestone), `docs/${planDoc} missing milestone heading: ${milestone}`);
}

const process = headingSection('TESTING.md', testingDoc, '## 比赛过程验收');
for (const [index, label] of ['独立规则判例', '策略单因素反事实', '因果切片复盘', '整场与多种子'].entries()) {
  assert.ok(process.includes(`${index + 1}. **${label}**`), `TESTING.md missing or reordered process layer: ${label}`);
}

const issuesDoc = readText('docs/CODE_ISSUES.md');
const issIds = [...issuesDoc.matchAll(/^\| `(ISS-\d{3})` \|/gm)].map((m) => m[1]);
const decIds = [...issuesDoc.matchAll(/^\| `(DEC-\d{3})` \|/gm)].map((m) => m[1]);
const knownIds = new Set([...issIds, ...decIds]);
const issueIndex = headingSection('CODE_ISSUES.md', issuesDoc, '## 比赛链索引');
for (const milestone of ['`M1`', '`M2`', '`M3`', '`M4`']) {
  assert.ok(issueIndex.includes(`| ${milestone} `), `CODE_ISSUES.md missing milestone index row: ${milestone}`);
}
const indexedIds = new Set([...issueIndex.matchAll(/\b(?:ISS|DEC)-\d{3}\b/g)].map((m) => m[0]));
for (const id of knownIds) {
  assert.ok(indexedIds.has(id), `CODE_ISSUES.md game chain index is missing ${id}`);
}
for (const id of indexedIds) {
  assert.ok(knownIds.has(id), `CODE_ISSUES.md game chain index points to unknown id ${id}`);
}

// 8. Target budget & artifact guard stays present, complete and referenced.
const guardDoc = readText('scripts/target_guard.sh');
for (const token of ['report|check', 'clean-expired', '.active', 'total_hard']) {
  assert.ok(guardDoc.includes(token), `scripts/target_guard.sh missing budget/cleanup contract: ${token}`);
}
for (const token of ['target_guard.sh', 'target_guard.sh check', '12/16', '.keep`/`.active']) {
  assert.ok(testingDoc.includes(token), `docs/TESTING.md missing artifact-budget contract: ${token}`);
}
const checkScript = readText('scripts/check.sh');
assert.ok(
  checkScript.includes('target_guard.sh') && checkScript.includes('check') && checkScript.includes('trap finish_guard EXIT'),
  'scripts/check.sh must guard validation entry and exit',
);

// 9. Task execution protocol stays present, complete and referenced.
const protocolDoc = 'EXECUTION_PROTOCOL.md';
const protocol = readText(`docs/${protocolDoc}`);
for (const [file, content] of [['README.md', readText('docs/README.md')], ['TESTING.md', testingDoc]]) {
  requireLink(file, content, protocolDoc);
}
for (const [heading, token] of [
  ['## 1. 适用范围', '不改变任何运行时行为'],
  ['## 2. 每个任务的固定前置动作', '单条判定命令'],
  ['## 3. 编译与验证顺序（硬约束）', '--no-run'],
  ['## 4. 红灯上限与降级路径', '两次红灯上限'],
  ['## 5. 与验证门禁的关系', '不豁免'],
]) {
  const section = headingSection(protocolDoc, protocol, heading);
  assert.ok(section.includes(token), `docs/${protocolDoc} section ${heading} missing required rule: ${token}`);
}

console.log(`verify_docs.mjs passed (${docFiles.length} docs checked, ${wasmExports.length} WASM exports verified).`);
