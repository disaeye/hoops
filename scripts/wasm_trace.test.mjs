import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import test from 'node:test';
import { assertStepStatus, validateNativeTrace } from './wasm_trace.mjs';

const spec = Buffer.from('fixture');
function fixture() {
  const trace = Buffer.alloc(280);
  trace.write('HTR1');
  trace.writeUInt16LE(1, 4);
  trace.writeUInt32LE(2, 12);
  createHash('sha256').update(spec).digest().copy(trace, 16);
  trace.writeUInt32LE(1, 180);
  return trace;
}

test('HTR1 accepts a bound, contiguous trace from tick zero', () => {
  assert.equal(validateNativeTrace(fixture(), spec), 2);
});

for (const [label, corrupt, diagnostic] of [
  ['short header', (t) => t.subarray(0, 79), /incomplete HTR1 header/],
  ['wrong magic', (t) => (t[0] = 0, t), /invalid trace magic/],
  ['wrong version', (t) => (t[4] = 2, t), /unsupported HTR1 version/],
  ['reserved bytes', (t) => (t[6] = 1, t), /nonzero HTR1 reserved/],
  ['shifted start', (t) => (t[8] = 1, t), /starting at tick 0/],
  ['empty trace', (t) => (t[12] = 0, t.subarray(0, 80)), /include tick 0/],
  ['truncated record', (t) => t.subarray(0, -1), /incorrect HTR1 length/],
  ['trailing bytes', (t) => Buffer.concat([t, Buffer.alloc(1)]), /incorrect HTR1 length/],
  ['wrong spec digest', (t) => (t[16] ^= 1, t), /spec digest mismatch/],
  ['non-contiguous records', (t) => (t[180] = 0, t), /tick sequence mismatch at 1/],
]) {
  test(`HTR1 rejects ${label}`, () => assert.throws(() => validateNativeTrace(corrupt(fixture()), spec), diagnostic));
}

test('WASM parity requires progress, rejects abortion and early finish, and can require final finish', () => {
  assertStepStatus(1, 1, 2, true);
  assertStepStatus(1, 2, 2, false);
  assertStepStatus(3, 2, 2, true);
  for (const status of [0, 2, 3, 4]) {
    assert.throws(() => assertStepStatus(status, 1, 2, true), /unexpected WASM status/);
  }
  assert.throws(() => assertStepStatus(4, 2, 2, false), /unexpected WASM status/);
  assert.throws(() => assertStepStatus(1, 2, 2, true), /expected WASM finished/);
});
