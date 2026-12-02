import assert from 'node:assert/strict';
import { test } from 'node:test';
import { decodeGameRecordEventV1 } from '../viewer/codec.js';

function encodedPass(passKind) {
  // The public PassReleased V1 event is a 20-byte header and a 6-byte payload.
  return Uint8Array.of(1, 0, 0, 0, 0, 0, 0, 0, 10, 0, 0, 0, 0x64, 0x19,
    240, 0, 1, 4, 6, 0, 0, 1, passKind, 0, 2, 0);
}

test('viewer preserves V1 pass codes including legacy slot 4 and handoff 5', () => {
  for (let k = 0; k <= 5; ++k) {
    const { payload } = decodeGameRecordEventV1(encodedPass(k), { expectEof: true });
    assert.equal(payload.PassReleased.pass_kind, k);
    assert.equal(payload.PassReleased.flight_ticks, 2);
  }
  assert.throws(() => decodeGameRecordEventV1(encodedPass(6)), { code: 'InvalidEnumValue' });
});
