// Shared WASM step driver for the parity verifiers. One step advances to the next
// completed tick; a PostWhistle pause is resolved the way the native batch driver
// does (CloseChallengeWindow / ConfirmChallengeGrant as System commands), with the
// client_request_id taken from a running ingress sequence that must match the one
// the native driver used. Scratch buffers are allocated once, so the tick loop of
// the production verifier stays allocation-free.

export const POST_WHISTLE_LOOP_CAP = 48;

export function createSystemCommandDriver(exports, memory, handle, nextIngressSeq = 1n) {
  const winLenPtr = exports.hoops_wasm_alloc(4);
  const sysInPtr = exports.hoops_wasm_alloc(25);
  const sysOutPtr = exports.hoops_wasm_alloc(256);
  const sysBuf = new Uint8Array(25);
  const sv = new DataView(sysBuf.buffer);
  const driver = {
    nextIngressSeq: nextIngressSeq,
    /** Returns the status of the step that completed the next tick. */
    step() {
      let status = exports.hoops_engine_step(handle);
      let windowSteps = 0;
      while (status === 2) {
        if (++windowSteps > POST_WHISTLE_LOOP_CAP) throw new Error('post-whistle loop failed to resolve');
        const winPtr = exports.hoops_engine_active_window_ptr(handle, winLenPtr);
        const winLen = new DataView(memory.buffer, winLenPtr, 4).getUint32(0, true);
        if (winLen !== 32) throw new Error(`unexpected challenge window size ${winLen}`);
        const wv = new DataView(memory.buffer, winPtr, winLen);
        const rulingId = wv.getBigUint64(0, true);
        const windowEpoch = wv.getUint32(16, true);
        const reqSeq = wv.getUint32(20, true);
        const wState = new Uint8Array(memory.buffer, winPtr, winLen)[26];
        sv.setBigUint64(0, driver.nextIngressSeq++, true);
        sysBuf[8] = 0; // apply_at_tick = None
        sysBuf[9] = 1; // PostWhistle
        sysBuf[10] = 2; // System
        sysBuf[11] = 1; // CommandPayload::System
        sysBuf[12] = wState === 1 ? 0 : 1; // Confirm(0) or Close(1)
        sv.setBigUint64(13, rulingId, true);
        sv.setUint32(21, wState === 1 ? reqSeq : windowEpoch, true);
        new Uint8Array(memory.buffer, sysInPtr, sysBuf.length).set(sysBuf);
        const rc = exports.hoops_engine_enqueue_command(handle, sysInPtr, sysBuf.length, sysOutPtr, 256);
        if (rc !== 0) throw new Error(`system command rejected (rc=${rc >>> 0}) at a post-whistle pause`);
        status = exports.hoops_engine_step(handle);
      }
      return status;
    },
    dispose() {
      exports.hoops_wasm_dealloc(winLenPtr, 4);
      exports.hoops_wasm_dealloc(sysInPtr, 25);
      exports.hoops_wasm_dealloc(sysOutPtr, 256);
    },
  };
  return driver;
}

/** Read the engine's last (state, event, rolling) hashes, `3 * 32` bytes. */
export function lastHashes(exports, memory, handle) {
  const ptr = exports.hoops_engine_last_hashes_ptr(handle);
  if (ptr === 0) return null;
  return Buffer.from(memory.buffer, ptr, 96);
}
