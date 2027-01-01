#!/usr/bin/env node
// Sharded WASM parity check with the companion verifier build
// (`cargo build --release -p hoops-core --target wasm32-unknown-unknown --features wasm-verify`
// in a separate CARGO_TARGET_DIR). It restores the verifier from native anchors
// written by `hoops-cli trace-hashes --out-checkpoints DIR --checkpoint-every N`
// and checks every tick of every segment in parallel worker threads against the
// same native HTR1 the production `verify_wasm.mjs` checks continuously. The
// production full-match gate stays authoritative; this is an opt-in, faster check.
//
//   node scripts/verify_wasm_shards.mjs SPEC HTR --wasm VERIFIER.wasm --anchors DIR --commands journal.json [--workers N]
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { Worker } from 'node:worker_threads';
import { parseArgs } from 'node:util';
import { validateCommandJournal, validateNativeTrace } from './wasm_trace.mjs';

const { values, positionals } = parseArgs({
  options: { commands: { type: 'string' }, wasm: { type: 'string' }, anchors: { type: 'string' }, workers: { type: 'string', default: '4' }, debug: { type: 'boolean', default: false }, 'dump-dir': { type: 'string' } },
  allowPositionals: true,
});
assert(positionals.length === 2 && values.wasm && values.anchors && values.commands, 'usage: verify_wasm_shards.mjs SPEC HTR --wasm VERIFIER.wasm --anchors DIR --commands journal.json [--workers N]');
const workers = Number(values.workers);
assert(Number.isInteger(workers) && workers > 0, '--workers must be a positive integer');

const specBytes = fs.readFileSync(positionals[0]);
const htrBytes = fs.readFileSync(positionals[1]);
const tickCount = validateNativeTrace(htrBytes, specBytes);
const journal = validateCommandJournal(JSON.parse(fs.readFileSync(values.commands, 'utf8')), htrBytes, tickCount);
const manifest = JSON.parse(fs.readFileSync(path.join(values.anchors, 'anchors.json'), 'utf8'));
assert.equal(manifest.format, 'hoops-trace-anchors-v1');
assert.equal(manifest.tick_count, tickCount, 'anchors were produced for a different trace');
assert.equal(manifest.init_spec_sha256, createHash('sha256').update(specBytes).digest('hex'), 'anchors belong to a different init spec');
const lastTick = tickCount - 1;
// Construction emits tick 0 itself; an anchor is the state right before its tick runs.
const anchors = manifest.anchors
  .filter((a) => a.tick >= 1 && a.tick <= lastTick)
  .sort((a, b) => a.tick - b.tick);
assert.equal(anchors[0]?.tick, 1, 'the first anchor must be the state before tick 1');
for (let i = 1; i < anchors.length; i++) assert(anchors[i].tick > anchors[i - 1].tick, 'anchors must be strictly increasing');

const module = await WebAssembly.compile(fs.readFileSync(values.wasm));
assert.deepEqual(WebAssembly.Module.imports(module), [], 'verifier WASM must not require imports');

// Shard i restores before tick `anchor` and checks every tick up to the next anchor.
const segments = anchors.map((a, i) => ({
  anchor: a.tick,
  end: (i + 1 < anchors.length ? anchors[i + 1].tick : tickCount) - 1,
  checkpointBytes: fs.readFileSync(path.join(values.anchors, a.file)),
  nextIngressSeq: a.next_ingress_seq,
  sha256: a.sha256,
  bytes: a.bytes,
}));
for (const s of segments) {
  assert.equal(s.nextIngressSeq, 1 + journal.filter(({ tick }) => tick < s.anchor).length, `anchor ${s.anchor}: command sequence mismatch`);
  assert.equal(s.checkpointBytes.length, s.bytes, `anchor ${s.anchor}: checkpoint length changed`);
  assert.equal(createHash('sha256').update(s.checkpointBytes).digest('hex'), s.sha256, `anchor ${s.anchor}: checkpoint digest mismatch`);
}

const started = performance.now();
const results = [];
let next = 0;
const runSegment = (segment) => new Promise((resolve, reject) => {
  const worker = new Worker(new URL('./wasm_shard_worker.mjs', import.meta.url), {
    workerData: { module, specBytes, htrBytes: htrBytes.slice(), checkpointBytes: segment.checkpointBytes, anchor: segment.anchor, end: segment.end, journal: journal.filter(({ tick }) => tick >= segment.anchor && tick <= segment.end), debug: values.debug },
  });
  worker.once('message', (message) => { worker.terminate(); resolve({ segment, message }); });
  worker.once('error', reject);
});
await Promise.all(Array.from({ length: Math.min(workers, segments.length) }, async () => {
  while (next < segments.length) results.push(await runSegment(segments[next++]));
}));
const elapsed = performance.now() - started;

for (const { segment, message } of results.sort((a, b) => a.segment.anchor - b.segment.anchor)) {
  if (message.debugCaptures && values['dump-dir']) {
    // Structured clone delivers Uint8Array; wrap for byte comparison and files.
    const afterRestore = Buffer.from(message.debugCaptures.afterRestore);
    const afterFirstStep = message.debugCaptures.afterFirstStep ? Buffer.from(message.debugCaptures.afterFirstStep) : null;
    fs.mkdirSync(values['dump-dir'], { recursive: true });
    fs.writeFileSync(path.join(values['dump-dir'], `${segment.anchor}.after-restore.ckpt`), afterRestore);
    if (afterFirstStep) fs.writeFileSync(path.join(values['dump-dir'], `${segment.anchor}.after-first-step.ckpt`), afterFirstStep);
    console.log(`debug anchor ${segment.anchor}: after-restore capture equals input: ${afterRestore.equals(segment.checkpointBytes)} (${afterRestore.length} vs ${segment.checkpointBytes.length} bytes)`);
  }
  assert.equal(message.mismatch, null, `anchor ${segment.anchor}: hash mismatch at tick ${message.mismatch?.tick} native=${message.mismatch?.native} wasm=${message.mismatch?.wasm}`);
  assert.equal(message.grewAfterRestore, false, `anchor ${segment.anchor}: memory grew after restore (${message.pagesAfterRestore} -> ${message.finalPages} pages)`);
  assert.ok(message.pagesAfterRestore <= 64, `anchor ${segment.anchor}: ${message.pagesAfterRestore} pages after restore`);
  // A shard that is not the last one must stop on a Finished tick only at the last trace tick.
  if (segment.end < lastTick) assert.notEqual(message.lastStatus, 3, `anchor ${segment.anchor}: match finished before the segment end`);
  assert.equal(message.firstTick, segment.anchor, `anchor ${segment.anchor}: the first step must complete tick ${segment.anchor}`);
  console.log(`shard (${segment.anchor}, ${segment.end}]: ${message.compared} ticks match; pages after restore ${message.pagesAfterRestore}, end ${message.finalPages}`);
}
const compared = results.reduce((n, r) => n + r.message.compared, 0);
assert.equal(compared, lastTick, 'every trace tick after an anchor is checked exactly once');
console.log(`PASS verify_wasm_shards: ${segments.length} shards, ${compared} ticks match Native at every tick 1..${lastTick} across restored anchors [${segments.map((s) => s.anchor).join(', ')}]; ${workers} workers, ${(elapsed / 1000).toFixed(2)}s.`);
