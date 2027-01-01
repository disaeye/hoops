// Replay the same accepted inputs that drove the native trace. Each batch input
// arrived while stepping was paused, then the engine was stepped again.
import assert from 'node:assert/strict';

export function createReplayCommandDriver(exports, memory, handle, journal) {
  const capacity = Math.max(1, ...journal.map(({ bytes }) => bytes.length));
  const ptr = exports.hoops_wasm_alloc(capacity);
  let index = 0;
  return {
    step(tick) {
      let status = exports.hoops_engine_step(handle);
      while (status === 2) {
        const command = journal[index++];
        assert.equal(command?.tick, tick, `missing journal command at paused tick ${tick}`);
        const { bytes } = command;
        new Uint8Array(memory.buffer, ptr, bytes.length).set(bytes);
        const rc = exports.hoops_engine_replay_anchored_command(handle, ptr, bytes.length);
        assert.equal(rc, 0, `anchored command rejected at tick ${tick} (rc=${rc >>> 0})`);
        status = exports.hoops_engine_step(handle);
      }
      assert(journal[index] === undefined || journal[index].tick > tick, `unconsumed command at tick ${tick}`);
      return status;
    },
    dispose() {
      exports.hoops_wasm_dealloc(ptr, capacity);
    },
  };
}

/** Read the engine's last (state, event, rolling) hashes, `3 * 32` bytes. */
export function lastHashes(exports, memory, handle) {
  const ptr = exports.hoops_engine_last_hashes_ptr(handle);
  if (ptr === 0) return null;
  return Buffer.from(memory.buffer, ptr, 96);
}
