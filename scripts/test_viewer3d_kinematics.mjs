import assert from 'node:assert/strict';
import { courtGeometry } from '../viewer/court.js';
import {
  ACTION_IDS,
  classifyShotArcStyle,
  computeBallKinematics,
  computePlayerPose,
  extractWireBall,
  lerpAngle,
} from '../viewer/kinematics3d.js';

// 1. courtGeometry('nba', null) contract used by Viewer3D
const nbaGeom = courtGeometry('nba', null);
assert.ok(Number.isFinite(nbaGeom.length) && nbaGeom.length > 25, 'NBA court length must be finite meters');
assert.ok(Number.isFinite(nbaGeom.width) && nbaGeom.width > 14, 'NBA court width must be finite meters');
assert.ok(Number.isFinite(nbaGeom.rim) && Number.isFinite(nbaGeom.three), 'NBA rim & three must be finite');

// 2. Angle wrap-around interpolation
const ang = lerpAngle(Math.PI - 0.1, -Math.PI + 0.1, 0.5);
assert.ok(Math.abs(Math.abs(ang) - Math.PI) < 1e-6, `Expected near +/-PI, got ${ang}`);

// 3. Shot arc style differentiation (Dunk vs Layup vs Floater vs 3PT vs Jumper)
assert.equal(classifyShotArcStyle({ x_m: 12.1, y_m: 0.0, z_m: 3.1 }, { x_m: 12.6, y_m: 0.0, z_m: 3.05 }, 12.73, false), 'dunk');
assert.equal(classifyShotArcStyle({ x_m: 11.2, y_m: 0.5, z_m: 2.5 }, { x_m: 11.5, y_m: 0.4, z_m: 2.75 }, 12.73, false), 'layup');
assert.equal(classifyShotArcStyle({ x_m: 9.8, y_m: 0.2, z_m: 3.6 }, { x_m: 10.2, y_m: 0.1, z_m: 4.15 }, 12.73, false), 'floater');
assert.equal(classifyShotArcStyle({ x_m: 5.2, y_m: 0.0, z_m: 2.6 }, { x_m: 6.0, y_m: 0.0, z_m: 3.1 }, 12.73, true), 'three');
assert.equal(classifyShotArcStyle({ x_m: 8.4, y_m: 1.0, z_m: 2.6 }, { x_m: 8.9, y_m: 0.9, z_m: 2.95 }, 12.73, false), 'jumper');

// 4. Real decodePublicFrameV1 flat wire schema: ball interpolation & parabolic flight lift
const wireFrame0 = {
  tick: 100,
  game_phase: 2,
  possession_side: 0,
  ball_x_mm: 5000,
  ball_y_mm: 0,
  ball_z_mm: 2500,
  ball_state: 3, // ShotFlight
  ball_owner_slot: -1,
};
const wireFrame1 = {
  ...wireFrame0,
  tick: 101,
  ball_x_mm: 6000,
  ball_z_mm: 2500,
};
const b0 = extractWireBall(wireFrame0);
assert.equal(b0.x_m, 5.0);
assert.equal(b0.z_m, 2.5);
const mid = computeBallKinematics(wireFrame0, wireFrame1, 0.5);
assert.ok(mid.z > 2.51, `Parabolic midpoint z (${mid.z}) should rise above linear 2.5`);
assert.equal(mid.inFlight, true);
assert.equal(mid.ownerSlot, -1);

// 5. Real decodePlayerFrameSlotV1 flat wire schema: poses & facing_bin conversion
const pWireBase = {
  roster_idx: 0,
  x_mm: 2000,
  y_mm: 1000,
  vx_dm_s: 20,
  vy_dm_s: 0,
  facing_bin: 0,
  visible_action: ACTION_IDS.JUMP_SHOT,
  public_flags: 0,
};
const poseShot = computePlayerPose(0, pWireBase, pWireBase, 0.5, { ownerSlot: 0, ballZ: 2.2, phase: 1, clockSec: 1.0 });
assert.equal(poseShot.x, 2.0);
assert.equal(poseShot.y, 1.0);
assert.ok(poseShot.z >= 0.35 && poseShot.rightHand.y > 1.9, 'JumpShot must elevate jumpZ and shooting hand');

const poseDef = computePlayerPose(
  5,
  { ...pWireBase, roster_idx: 15, visible_action: ACTION_IDS.DEF_SLIDE, facing_bin: 128 },
  { ...pWireBase, roster_idx: 15, visible_action: ACTION_IDS.DEF_SLIDE, facing_bin: 128 },
  0.5,
  { ownerSlot: 0, ballZ: 0.8, phase: 1, clockSec: 1.0 },
);
assert.ok(Math.abs(poseDef.facing - Math.PI) < 1e-6, 'facing_bin=128 must map to PI');
assert.ok(poseDef.torsoElevation < 0.85, 'Defensive slide must lower torso crouch');
assert.equal(poseDef.isOwner, false);

const poseDribLow = computePlayerPose(
  0,
  { ...pWireBase, visible_action: ACTION_IDS.DRIBBLE },
  { ...pWireBase, visible_action: ACTION_IDS.DRIBBLE },
  0.5,
  { ownerSlot: 0, ballZ: 0.20, isDribble: true, phase: 1, clockSec: 1.0 },
);
const poseDribHigh = computePlayerPose(
  0,
  { ...pWireBase, visible_action: ACTION_IDS.DRIBBLE },
  { ...pWireBase, visible_action: ACTION_IDS.DRIBBLE },
  0.5,
  { ownerSlot: 0, ballZ: 0.95, isDribble: true, phase: 1, clockSec: 1.0 },
);
assert.ok(poseDribHigh.rightHand.y > poseDribLow.rightHand.y + 0.3, 'Dribbling hand must track physical bounce Z');

// 6. Same-slot substitution must NOT lerp across the court between distinct roster_idx players
const subOut = { ...pWireBase, roster_idx: 2, x_mm: -8000, y_mm: 3000 };
const subIn = { ...pWireBase, roster_idx: 7, x_mm: 6000, y_mm: -4000 };
const poseSub = computePlayerPose(2, subOut, subIn, 0.5, { ownerSlot: 0, ballZ: 0.9, phase: 1, clockSec: 2.0 });
assert.equal(poseSub.x, -8.0, 'Same-slot substitution must hold outgoing player position during tick boundary');
assert.equal(poseSub.y, 3.0, 'Same-slot substitution must not lerp y across court');

console.log('test_viewer3d_kinematics.mjs: ALL PASS (6/6 wire-schema groups)');
