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

export function assertStepStatus(status, tick, lastTick, requireFinished) {
  if (tick === lastTick && requireFinished) {
    assert.equal(status, 3, `expected WASM finished at tick ${tick}, got status ${status}`);
  } else {
    assert(status === 1 || (tick === lastTick && status === 3), `unexpected WASM status ${status} at tick ${tick}`);
  }
}
