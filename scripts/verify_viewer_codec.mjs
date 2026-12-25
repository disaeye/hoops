import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import assert from 'node:assert/strict';
import { zstdDecompressSync } from 'node:zlib';

import {
  DecodeError,
  decodeHps1Header,
  decodePublicFrameV1,
  decodeSoaZstdArchive, decodeCoachCompositePacket, decodeSidecarBundle } from '../viewer/codec.js';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(__dirname, '..');
const FIXTURES = path.join(ROOT, 'crates/hoops-output/tests/fixtures');

// 1. Verify golden PublicFrameV1 (124 B) matches Rust JSON output bit-identically
const frameBin = fs.readFileSync(path.join(FIXTURES, 'frame_v1_golden.bin'));
const frameJson = JSON.parse(fs.readFileSync(path.join(FIXTURES, 'frame_v1_golden.json'), 'utf8'));
const decodedFrame = decodePublicFrameV1(frameBin, 30, { expectEof: true });
assert.deepEqual(decodedFrame, frameJson, 'PublicFrameV1 JS decode mismatch vs golden JSON');

// 2. Verify golden SoADeltaZstd600 archive (.hframes.zst) matches Rust JSON output bit-identically
const arcBin = fs.readFileSync(path.join(FIXTURES, 'archive_soa_zstd_v1_golden.hframes.zst'));
const arcJson = JSON.parse(fs.readFileSync(path.join(FIXTURES, 'archive_soa_zstd_v1_golden.json'), 'utf8'));
const decodedArc = decodeSoaZstdArchive(arcBin, {
  decompressZstd: (payload) => zstdDecompressSync(payload),
});
// Rust keeps physical data in wire units in a separate table; the Viewer
// projects it onto roster entries for rendering. Verify every projected field.
const { roster_physical: physical = [], ...expectedHeader } = arcJson.header;
const byRoster = new Map(physical.map(entry => [entry.roster_idx, entry]));
expectedHeader.roster = expectedHeader.roster.map(entry => {
  const profile = byRoster.get(entry.roster_idx);
  if (!profile) return entry;
  byRoster.delete(entry.roster_idx);
  return {
    ...entry,
    height_cm: profile.height_cm,
    weight_kg: profile.weight_kg_x10 / 10,
    torso_depth_m: profile.torso_depth_mm / 1000,
    shoulder_half_m: profile.shoulder_half_mm / 1000,
    screen_half_m: profile.screen_half_mm / 1000,
  };
});
assert.equal(byRoster.size, 0, 'physical profiles refer to known roster entries');
assert.deepEqual(decodedArc.header, expectedHeader, 'HPS1 header mismatch');
assert.deepEqual(decodedArc.frames, arcJson.frames, 'Archive SoA frames mismatch');
assert.deepEqual(decodedArc.events, arcJson.events, 'Archive SoA events mismatch');

// 2b. Version-2 archive golden: own-side coach sidecars (ARCH §10.5)
const v2Bin = fs.readFileSync(path.join(FIXTURES, 'archive_soa_zstd_v2_golden.hframes.zst'));
const v2Json = JSON.parse(fs.readFileSync(path.join(FIXTURES, 'archive_soa_zstd_v2_golden.json'), 'utf8'));
const decodedV2 = decodeSoaZstdArchive(v2Bin, {
  decompressZstd: (payload) => zstdDecompressSync(payload),
});
assert.equal(v2Json.chunk_version, 2);
assert.equal(decodedV2.frames.length, v2Json.frame_count, 'v2 frame count');
assert.equal(decodedV2.events.length, v2Json.event_count, 'v2 event count');
assert.equal(decodedV2.sidecars.length, v2Json.sidecar_count, 'v2 sidecar count');
for (let i = 0; i < v2Json.sidecars.length; i += 1) {
  const ref = v2Json.sidecars[i];
  const got = decodedV2.sidecars[i];
  for (const key of ['side', 'tick', 'handler_slot', 'decision_action', 'handler_epv_centi', 'pass1_slot', 'pass1_intercept_permille']) {
    assert.equal(got[key], ref[key], `sidecar ${i} field ${key}`);
  }
}
assert.equal(decodedV2.sidecars[0].side, 0, 'home records precede away records inside a chunk');
// Re-encode a decoded record and round-trip it through the composite and bundle decoders.
function encodeSidecar(sc) {
  const b = new Uint8Array(45);
  const dv = new DataView(b.buffer);
  dv.setUint32(0, sc.tick, true);
  b[4] = sc.side;
  dv.setInt8(5, sc.handler_slot);
  b[6] = sc.decision_action;
  dv.setInt16(7, sc.handler_epv_centi, true);
  b[9] = sc.pass1_slot;
  dv.setInt16(10, sc.pass1_value_centi, true);
  dv.setUint16(12, sc.pass1_intercept_permille, true);
  b[14] = sc.pass2_slot;
  dv.setInt16(15, sc.pass2_value_centi, true);
  dv.setUint16(17, sc.pass2_intercept_permille, true);
  b.set(sc.matchups, 19);
  b[24] = sc.screen_ready_ticks;
  b[25] = sc.switch_iso_ticks_left;
  b[26] = sc.observed_coverage;
  b[27] = sc.play_phase_idx;
  dv.setUint32(28, sc.possession_id, true);
  dv.setUint32(32, sc.decision_tick, true);
  return b;
}
const sample = decodedV2.sidecars[0];
const frameBytes = fs.readFileSync(path.join(FIXTURES, 'frame_v1_golden.bin'));
const composite = new Uint8Array(1 + 45 + frameBytes.length);
composite[0] = 0x03;
composite.set(encodeSidecar(sample), 1);
composite.set(frameBytes, 46);
const decodedComposite = decodeCoachCompositePacket(composite);
assert.equal(decodedComposite.sidecar.tick, sample.tick, 'composite sidecar tick');
assert.equal(decodedComposite.frameBytes.length, 124, 'composite frame bytes');
const bundle = new Uint8Array(8 + 45 * 2);
bundle.set([0x53, 0x43, 0x44, 0x31], 0); // "SCD1"
new DataView(bundle.buffer).setUint32(4, 2, true);
bundle.set(encodeSidecar(sample), 8);
bundle.set(encodeSidecar(decodedV2.sidecars[decodedV2.sidecars.length - 1]), 53);
const decodedBundle = decodeSidecarBundle(bundle);
assert.equal(decodedBundle.length, 2);
assert.equal(decodedBundle[1].side, 1, 'bundle keeps the away record');
// Negative: non-zero reserved byte and truncated composite are rejected.
const badComposite = Uint8Array.from(composite);
badComposite[1 + 36] = 1;
assert.throws(() => decodeCoachCompositePacket(badComposite), (e) => e instanceof DecodeError && e.code === 'NonZeroPadding');
assert.throws(() => decodeCoachCompositePacket(composite.subarray(0, 169)), (e) => e instanceof DecodeError && e.code === 'InvalidMagic');
const badBundle = Uint8Array.from(bundle);
badBundle[7] = 9;
assert.throws(() => decodeSidecarBundle(badBundle), (e) => e instanceof DecodeError && e.code === 'UnexpectedEof');

// 3. Negative corruption checks (strict canonical safety invariants)
const badMagic = Uint8Array.from(frameBin);
assert.throws(
  () => decodeHps1Header(badMagic),
  (e) => e instanceof DecodeError && e.code === 'InvalidMagic',
);

const badFlags = Uint8Array.from(frameBin);
badFlags[23] |= 0x80; // ball_flags bit7 MUST be 0
assert.throws(
  () => decodePublicFrameV1(badFlags, 30),
  (e) => e instanceof DecodeError && e.code === 'NonZeroPadding',
);

const badRoster = Uint8Array.from(frameBin);
badRoster[24] = 29; // slot 0 roster_idx = 29 >= roster_count 10
assert.throws(
  () => decodePublicFrameV1(badRoster, 10),
  (e) => e instanceof DecodeError && e.code === 'InvalidRosterIndex',
);

const badEmpty = Uint8Array.from(frameBin);
badEmpty[24] = 0xff; // Empty slot marker with dirty x_mm != 0
badEmpty[25] = 0x01;
assert.throws(
  () => decodePublicFrameV1(badEmpty, 30),
  (e) => e instanceof DecodeError && e.code === 'InvalidEmptySlot',
);

assert.throws(
  () => decodePublicFrameV1(frameBin.subarray(0, 123), 30),
  (e) => e instanceof DecodeError && e.code === 'UnexpectedEof',
);

const withTrailing = new Uint8Array(frameBin.length + 1);
withTrailing.set(frameBin);
assert.throws(
  () => decodePublicFrameV1(withTrailing, 30, { expectEof: true }),
  (e) => e instanceof DecodeError && e.code === 'TrailingBytes',
);

// Extract raw HPS1 slice from archive and inject private play_dict entry into PublicOnly header
const dv = new DataView(arcBin.buffer, arcBin.byteOffset, arcBin.byteLength);
const hdrLen = dv.getUint32(8, true);
const pubHdrBytes = arcBin.subarray(12, 12 + hdrLen);
// Two empty u32 dictionary counts are followed by the v2 physical table.
const physicalBytes = expectedHeader.format_version === 2 ? 1 + physical.length * 11 : 0;
const dictOffset = pubHdrBytes.length - physicalBytes - 8;
assert.deepEqual([...pubHdrBytes.subarray(dictOffset, dictOffset + 8)], Array(8).fill(0));
for (const offset of [dictOffset, dictOffset + 4]) {
  const entryBytes = 2 + 4 + 3; // u16 key + u32 length + "pnr"
  const mutatedHdr = new Uint8Array(pubHdrBytes.length + entryBytes);
  mutatedHdr.set(pubHdrBytes.subarray(0, offset));
  mutatedHdr.set(pubHdrBytes.subarray(offset + 4), offset + 4 + entryBytes);
  const mDv = new DataView(mutatedHdr.buffer);
  mDv.setUint32(offset, 1, true);
  mDv.setUint16(offset + 4, 0, true);
  mDv.setUint32(offset + 6, 3, true);
  mutatedHdr.set([0x70, 0x6e, 0x72], offset + 10);
  assert.throws(
    () => decodeHps1Header(mutatedHdr),
    (e) => e instanceof DecodeError && e.code === 'PrivateDictInPublicStream',
  );
}

console.log(
  `PASS verify_viewer_codec: frame_v1 (124B) + archive_soa_zstd v1 (${decodedArc.frames.length} frames, ${decodedArc.events.length} events) match golden JSON; archive v2 sidecars ${decodedV2.sidecars.length} match golden JSON; 0x03 composite + SCD1 bundle round-trip; all negative corruption vectors rejected cleanly.`,
);
