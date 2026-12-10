import assert from 'node:assert/strict';
import { test } from 'node:test';
import { createSystemCommandDriver, lastHashes, POST_WHISTLE_LOOP_CAP } from './wasm_step.mjs';

// Minimal fake of the production export surface used by the driver: alloc returns
// distinct offsets into one memory page, step follows a scripted status list and
// enqueue records the exact command bytes.
function fakeExports(statuses, window = { rulingId: 7n, windowEpoch: 3, reqSeq: 5, state: 0 }) {
  const memory = new WebAssembly.Memory({ initial: 1 });
  let next = 8;
  const enqueued = [];
  const exports = {
    hoops_wasm_alloc: (len) => { const p = next; next += len + 8; return p; },
    hoops_wasm_dealloc: () => {},
    hoops_engine_step: () => statuses.shift() ?? 1,
    hoops_engine_active_window_ptr: (_handle, lenPtr) => {
      new DataView(memory.buffer).setUint32(lenPtr, 32, true);
      const w = new DataView(memory.buffer, 512, 32);
      w.setBigUint64(0, window.rulingId, true);
      w.setUint32(16, window.windowEpoch, true);
      w.setUint32(20, window.reqSeq, true);
      new Uint8Array(memory.buffer, 512, 32)[26] = window.state;
      return 512;
    },
    // Copy: the scratch buffer is reused for the next command.
    hoops_engine_enqueue_command: (_h, inPtr, inLen, _out, _cap) => { enqueued.push(Buffer.from(new Uint8Array(memory.buffer, inPtr, inLen))); return 0; },
    hoops_engine_last_hashes_ptr: () => 0,
  };
  return { exports, memory, enqueued };
}

test('a PostWhistle pause is closed with the System command encoding the native driver uses', () => {
  const { exports, memory, enqueued } = fakeExports([2, 2, 1]);
  const driver = createSystemCommandDriver(exports, memory, 1, 18n);
  assert.equal(driver.step(), 1);
  assert.equal(driver.nextIngressSeq, 20n);
  assert.deepEqual([...enqueued[0]], [18, 0, 0, 0, 0, 0, 0, 0, 0, 1, 2, 1, 1, 7, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0]);
  assert.deepEqual([...enqueued[1]], [19, 0, 0, 0, 0, 0, 0, 0, 0, 1, 2, 1, 1, 7, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0]);
  driver.dispose();
});

test('a pending grant is confirmed with its request sequence, and an unresolvable window fails loudly', () => {
  const { exports, memory, enqueued } = fakeExports([2, 1], { rulingId: 1n, windowEpoch: 9, reqSeq: 4, state: 1 });
  const driver = createSystemCommandDriver(exports, memory, 1, 3n);
  assert.equal(driver.step(), 1);
  const command = [...enqueued[0]];
  assert.equal(command[12], 0, 'Confirm(0)');
  assert.equal(command[21], 4, 'request sequence for a pending grant');
  const stuck = fakeExports(Array(POST_WHISTLE_LOOP_CAP + 2).fill(2));
  const loop = createSystemCommandDriver(stuck.exports, stuck.memory, 1);
  assert.throws(() => loop.step(), /post-whistle loop failed to resolve/);
  assert.equal(stuck.enqueued.length, POST_WHISTLE_LOOP_CAP);
  assert.equal(lastHashes(exports, memory, 1), null, 'a zero hash pointer reads as absent');
});
