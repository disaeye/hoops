import assert from 'node:assert/strict';
import { test } from 'node:test';
import { createReplayCommandDriver, lastHashes } from './wasm_step.mjs';

function fakeExports(statuses, reject = 0) {
  const memory = new WebAssembly.Memory({ initial: 1 });
  const replayed = [];
  const exports = {
    hoops_wasm_alloc: () => 8,
    hoops_wasm_dealloc: () => {},
    hoops_engine_step: () => statuses.shift() ?? 1,
    hoops_engine_replay_anchored_command: (_handle, ptr, len) => {
      replayed.push([...new Uint8Array(memory.buffer, ptr, len)]);
      return reject;
    },
    hoops_engine_last_hashes_ptr: () => 0,
  };
  return { exports, memory, replayed };
}

const journal = [
  { tick: 5, bytes: Uint8Array.of(11, 12, 13) },
  { tick: 5, bytes: Uint8Array.of(21, 22) },
];

test('WASM replays every accepted input at the corresponding pause, in order', () => {
  const { exports, memory, replayed } = fakeExports([1, 2, 2, 1, 3]);
  const driver = createReplayCommandDriver(exports, memory, 1, journal);
  assert.equal(driver.step(4), 1);
  assert.deepEqual(replayed, []);
  assert.equal(driver.step(5), 1);
  assert.deepEqual(replayed, [[11, 12, 13], [21, 22]]);
  assert.equal(driver.step(6), 3);
  assert.equal(lastHashes(exports, memory, 1), null);
  driver.dispose();
});

test('missing, extra, and rejected inputs fail the replay', () => {
  for (const [statuses, commands, reject, diagnostic] of [
    [[2], [], 0, /missing journal command/],
    [[2], journal, 0, /missing journal command/],
    [[1], journal, 0, /unconsumed command/],
    [[2], journal, 7, /anchored command rejected/],
  ]) {
    const { exports, memory } = fakeExports(statuses, reject);
    const driver = createReplayCommandDriver(exports, memory, 1, commands);
    const tick = statuses[0] === 2 && commands.length && !reject ? 4 : 5;
    assert.throws(() => driver.step(tick), diagnostic);
    driver.dispose();
  }
});
