import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';

export const HTR_HEADER_BYTES = 80;
export const HTR_RECORD_BYTES = 100;

export function validateNativeTrace(trace, spec) {
  assert(trace.length >= HTR_HEADER_BYTES, 'incomplete HTR1 header');
  assert.equal(trace.toString('ascii', 0, 4), 'HTR1', 'invalid trace magic');
  assert.equal(trace.readUInt16LE(4), 1, 'unsupported HTR1 version');
  assert.equal(trace.readUInt16LE(6), 0, 'nonzero HTR1 reserved bytes');
  assert.equal(trace.readUInt32LE(8), 0, 'parity requires a trace starting at tick 0');
  const count = trace.readUInt32LE(12);
  assert(count > 0, 'HTR1 trace must include tick 0');
  assert.equal(trace.length, HTR_HEADER_BYTES + count * HTR_RECORD_BYTES, 'incorrect HTR1 length');
  assert.deepEqual(trace.subarray(16, 48), createHash('sha256').update(spec).digest(), 'HTR1 spec digest mismatch');
  for (let tick = 0; tick < count; tick++) {
    assert.equal(trace.readUInt32LE(HTR_HEADER_BYTES + tick * HTR_RECORD_BYTES), tick, `HTR1 tick sequence mismatch at ${tick}`);
  }
  return count;
}

/** Decode the batch journal and bind it to HTR1's canonical command-vector digest. */
export function validateCommandJournal(entries, trace, tickCount) {
  assert(Array.isArray(entries), 'expected a command journal array');
  const count = Buffer.alloc(4);
  count.writeUInt32LE(entries.length);
  const digest = createHash('sha256').update(count);
  let previousTick = 0;
  const journal = entries.map((entry, index) => {
    assert(typeof entry === 'string' && /^(?:[0-9a-f]{2})+$/.test(entry), 'invalid command hex');
    const bytes = Buffer.from(entry, 'hex');
    // AnchoredCommand: u64 client request, u32 enqueue tick, phase, optional tick.
    assert(bytes.length >= 29, 'truncated anchored command');
    const tick = bytes.readUInt32LE(8);
    assert(tick >= 1 && tick >= previousTick && tick < tickCount, 'invalid command tick');
    const phase = bytes[12];
    assert.equal(phase, 1, 'batch trace must contain only post-whistle inputs');
    const requestedTickTag = bytes[13];
    assert(requestedTickTag <= 1, 'invalid requested tick tag');
    const resolved = 14 + 4 * requestedTickTag;
    assert.equal(bytes.readUInt32LE(resolved), tick, 'invalid resolved tick');
    assert.equal(bytes[resolved + 4], phase, 'invalid resolved phase');
    assert.equal(bytes.readBigUInt64LE(resolved + 5), BigInt(index + 1), 'non-contiguous ingress sequence');
    previousTick = tick;
    digest.update(bytes);
    return { tick, bytes };
  });
  assert.deepEqual(digest.digest(), trace.subarray(48, 80), 'HTR1 command journal digest mismatch');
  return journal;
}

export function assertStepStatus(status, tick, lastTick, requireFinished) {
  if (tick === lastTick && requireFinished) {
    assert.equal(status, 3, `expected WASM finished at tick ${tick}, got status ${status}`);
  } else {
    assert(status === 1 || (tick === lastTick && status === 3), `unexpected WASM status ${status} at tick ${tick}`);
  }
}
