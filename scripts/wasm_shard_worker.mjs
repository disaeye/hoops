// Shard worker for `verify_wasm_shards.mjs`: restores the companion verifier WASM
// from a native checkpoint at an anchor tick and checks every following tick of
// its segment against the native HTR1 (state, event and rolling hashes). Runs in
// a worker thread so shards execute in parallel.
import { parentPort, workerData } from 'node:worker_threads';
import { HTR_HEADER_BYTES, HTR_RECORD_BYTES } from './wasm_trace.mjs';
import { createSystemCommandDriver, lastHashes } from './wasm_step.mjs';

const VERIFIER_EXPORTS = [
  'memory',
  'hoops_wasm_abi_version',
  'hoops_wasm_alloc',
  'hoops_wasm_dealloc',
  'hoops_engine_from_manifest',
  'hoops_engine_from_checkpoint',
  'hoops_engine_destroy',
  'hoops_engine_enqueue_command',
  'hoops_engine_replay_anchored_command',
  'hoops_engine_step',
  'hoops_engine_last_public_frame_ptr',
  'hoops_engine_last_debug_frame_ptr',
  'hoops_engine_last_events_ptr',
  'hoops_engine_active_window_ptr',
  'hoops_engine_last_hashes_ptr',
  'hoops_engine_capture_checkpoint_ptr',
];

try {
  const { module, specBytes, checkpointBytes, htrBytes, anchor, end, nextIngressSeq } = workerData;
  // Structured clone delivers a plain Uint8Array; wrap it without copying.
  const htr = Buffer.from(htrBytes.buffer, htrBytes.byteOffset, htrBytes.byteLength);
  const { exports: ex } = await WebAssembly.instantiate(module, {});
  const exportList = WebAssembly.Module.exports(module).map(({ name, kind }) => `${name}:${kind}`).sort();
  if (JSON.stringify(exportList) !== JSON.stringify(VERIFIER_EXPORTS.map((n) => `${n}:${n === 'memory' ? 'memory' : 'function'}`).sort())) {
    throw new Error(`verifier export set changed: ${exportList.join(',')}`);
  }
  const mem = ex.memory;
  const copy = (bytes) => {
    const ptr = ex.hoops_wasm_alloc(bytes.length);
    new Uint8Array(mem.buffer, ptr, bytes.length).set(bytes);
    return ptr;
  };
  const specPtr = copy(specBytes);
  const ckptPtr = copy(checkpointBytes);
  const handle = ex.hoops_engine_from_checkpoint(specPtr, specBytes.length, ckptPtr, checkpointBytes.length);
  ex.hoops_wasm_dealloc(specPtr, specBytes.length);
  ex.hoops_wasm_dealloc(ckptPtr, checkpointBytes.length);
  if (handle === 0) throw new Error(`restore failed at anchor ${anchor}`);
  const pagesAfterRestore = mem.buffer.byteLength / 65536;
  if (pagesAfterRestore > 64) throw new Error(`pages after restore ${pagesAfterRestore} > 64`);

  const driver = createSystemCommandDriver(ex, mem, handle, nextIngressSeq);
  const capture = () => {
    const lenPtr = ex.hoops_wasm_alloc(4);
    const ptr = ex.hoops_engine_capture_checkpoint_ptr(handle, lenPtr);
    const len = new DataView(mem.buffer, lenPtr, 4).getUint32(0, true);
    const bytes = Buffer.from(mem.buffer, ptr, len);
    ex.hoops_wasm_dealloc(lenPtr, 4);
    return bytes;
  };
  const debugCaptures = workerData.debug ? { afterRestore: capture() } : null;
  let mismatch = null;
  let lastStatus = null;
  let firstTick = null;
  for (let t = anchor; t <= end && !mismatch; t++) {
    lastStatus = driver.step();
    if (firstTick === null) {
      // Read the completed tick back from the engine's last public frame, not from the loop.
      const framePtr = ex.hoops_engine_last_public_frame_ptr(handle);
      firstTick = framePtr === 0 ? null : new DataView(mem.buffer, framePtr, 4).getUint32(0, true);
    }
    if (workerData.debug && t === anchor) debugCaptures.afterFirstStep = capture();
    const offset = HTR_HEADER_BYTES + t * HTR_RECORD_BYTES + 4;
    const native = htr.subarray(offset, offset + 96);
    const wasm = lastHashes(ex, mem, handle);
    if (wasm === null || !native.equals(wasm)) mismatch = { tick: t, native: native.toString('hex'), wasm: wasm?.toString('hex') ?? null };
  }
  const finalPages = mem.buffer.byteLength / 65536;
  driver.dispose();
  ex.hoops_engine_destroy(handle);
  parentPort.postMessage({
    anchor, end, compared: Math.max(0, end - anchor + 1), mismatch, lastStatus, firstTick,
    pagesAfterRestore, finalPages, grewAfterRestore: finalPages !== pagesAfterRestore,
    finalIngressSeq: driver.nextIngressSeq,
    debugCaptures,
  });
} catch (error) {
  parentPort.postMessage({ error: String(error?.stack ?? error) });
}
