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
  for (const match of cleaned.matchAll(re)) {
    const rawTarget = match[1].trim();
    if (!rawTarget || /^(https?:|mailto:|#)/i.test(rawTarget)) continue;
    const target = rawTarget.split('#')[0];
    if (target) links.push(target);
  }
  return links;
}

// Check file targets only; Markdown anchor spelling is intentionally not frozen.
const docFiles = fs.readdirSync(DOCS_DIR).filter((file) => file.endsWith('.md')).sort();
assert.ok(docFiles.includes('README.md'), 'docs/README.md is missing');
const readme = readText('docs/README.md');
for (const file of docFiles) {
  const content = readText(`docs/${file}`);
  if (file !== 'README.md') {
    assert.ok(readme.includes(file), `docs/README.md must index docs/${file}`);
  }
  for (const target of extractRelativeLinks(content)) {
    const resolved = path.resolve(DOCS_DIR, target);
    assert.ok(fs.existsSync(resolved), `Broken link in docs/${file}: (${target}) -> ${path.relative(ROOT, resolved)}`);
  }
}

// The documented compiler channel must match the toolchain installed by CI.
const toolchain = readText('rust-toolchain.toml');
const channelMatch = toolchain.match(/channel\s*=\s*"([^"]+)"/);
assert.ok(channelMatch, 'Unable to parse channel from rust-toolchain.toml');
assert.ok(
  readText('docs/ARCHITECTURE.md').includes(`channel = "${channelMatch[1]}"`),
  `docs/ARCHITECTURE.md must match rust-toolchain.toml channel = "${channelMatch[1]}"`,
);

// Frozen wire constants and production WASM exports are protocol contracts.
const wireDoc = readText('docs/WIRE_PROTOCOL.md');
const tunablesRs = readText('crates/hoops-spec/src/tunables.rs');
const enumsRs = readText('crates/hoops-spec/src/enums.rs');
const framesRs = readText('crates/hoops-core/src/wire_schema_v1/frames.rs');
const sidecarRs = readText('crates/hoops-core/src/wire_schema_v1/sidecar.rs');
const wasmAbiRs = readText('crates/hoops-core/src/wasm_abi.rs');

function matchConst(source, pattern, label) {
  const match = source.match(pattern);
  assert.ok(match, `Could not find ${label} in source`);
  return match[1];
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
const productionAbi = wasmAbiRs.replace(
  /#\[cfg\(feature = "[^"]+"\)\]\s*#\[no_mangle\]\s*pub\s+(?:unsafe\s+)?extern\s+"C"\s+fn\s+[a-zA-Z0-9_]+/g,
  '',
);
const wasmExports = productionAbi.match(/pub\s+(?:unsafe\s+)?extern\s+"C"\s+fn\s+([a-zA-Z0-9_]+)/g) || [];

for (const [token, description] of [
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
  assert.ok(wireDoc.includes(token), `docs/WIRE_PROTOCOL.md missing or stale ${description} (expected "${token}")`);
}
for (const exportLine of wasmExports) {
  const name = exportLine.split(/\s+/).pop();
  assert.ok(wireDoc.includes(name), `docs/WIRE_PROTOCOL.md missing WASM export: ${name}`);
}

console.log(`verify_docs.mjs passed (${docFiles.length} docs checked, ${wasmExports.length} WASM exports verified).`);
