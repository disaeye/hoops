import assert from 'node:assert/strict';
import { courtGeometry } from '../viewer/court.js';
import {
  ACTION_IDS,
  PUBLIC_FLAGS,
  PlayerMotionTracker,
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

// 5. True Airborne Jump Discipline (public_flags & 0x04)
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

// 5a. Grounded JUMP_SHOT (PumpFake / GroundPrep) MUST NOT float
const poseGroundedShot = computePlayerPose(0, pWireBase, pWireBase, 0.5, {
  ownerSlot: 0, ballZ: 1.5, phase: 1, clockSec: 1.0, rimX: 12.73,
});
assert.equal(poseGroundedShot.z, 0, 'Grounded JumpShot/PumpFake must stay on floor (z===0)');
assert.equal(poseGroundedShot.technique, 'pump_fake_or_prep');

// 5b. Airborne JUMP_SHOT (public_flags & 0x04) elevates cleanly
const pAirShot = { ...pWireBase, public_flags: PUBLIC_FLAGS.AIRBORNE };
const poseAirShot = computePlayerPose(0, pAirShot, pAirShot, 0.5, {
  ownerSlot: 0, ballZ: 2.2, phase: 1, clockSec: 1.0, rimX: 12.73,
});
assert.ok(poseAirShot.z >= 0.30 && poseAirShot.rightHand.y > 1.9, 'Airborne JumpShot must elevate jumpZ and shooting hand');

// 5c. Grounded CONTEST must NOT float; airborne REBOUND MUST jump!
const pGroundedContest = { ...pWireBase, roster_idx: 15, visible_action: ACTION_IDS.CONTEST, public_flags: 0 };
const poseGroundedContest = computePlayerPose(5, pGroundedContest, pGroundedContest, 0.5, { ownerSlot: 0, phase: 1, clockSec: 1.0 });
assert.equal(poseGroundedContest.z, 0, 'Standing hand-up contest must stay grounded');
assert.equal(poseGroundedContest.technique, 'standing_contest');

const pAirRebound = { ...pWireBase, roster_idx: 4, visible_action: ACTION_IDS.REBOUND, public_flags: PUBLIC_FLAGS.AIRBORNE };
const poseAirRebound = computePlayerPose(4, pAirRebound, pAirRebound, 0.5, { ownerSlot: -1, phase: 1, clockSec: 1.0 });
assert.ok(poseAirRebound.z >= 0.45 && poseAirRebound.rightHand.y > 2.0, 'Airborne ReboundJump must elevate jumpZ and snatch hands');
assert.equal(poseAirRebound.technique, 'two_hand_snatch');

// 6. Distinct Defensive Actions (DefSlide vs Closeout vs BoxOut vs NavScreen)
const poseSlide = computePlayerPose(
  5,
  { ...pWireBase, roster_idx: 15, visible_action: ACTION_IDS.DEF_SLIDE, facing_bin: 128 },
  { ...pWireBase, roster_idx: 15, visible_action: ACTION_IDS.DEF_SLIDE, facing_bin: 128 },
  0.5,
  { ownerSlot: 0, ballZ: 0.8, phase: 1, clockSec: 1.0 },
);
const poseCloseout = computePlayerPose(
  5,
  { ...pWireBase, roster_idx: 15, visible_action: ACTION_IDS.CLOSEOUT, vx_dm_s: 30, facing_bin: 128 },
  { ...pWireBase, roster_idx: 15, visible_action: ACTION_IDS.CLOSEOUT, vx_dm_s: 30, facing_bin: 128 },
  0.5,
  { ownerSlot: 0, ballZ: 0.8, phase: 1, clockSec: 1.0 },
);
const poseBoxOut = computePlayerPose(
  5,
  { ...pWireBase, roster_idx: 15, visible_action: ACTION_IDS.BOX_OUT, facing_bin: 128 },
  { ...pWireBase, roster_idx: 15, visible_action: ACTION_IDS.BOX_OUT, facing_bin: 128 },
  0.5,
  { ownerSlot: 0, ballZ: 0.8, phase: 1, clockSec: 1.0 },
);
const poseNav = computePlayerPose(
  5,
  { ...pWireBase, roster_idx: 15, visible_action: ACTION_IDS.NAV_SCREEN, vx_dm_s: 35, facing_bin: 128 },
  { ...pWireBase, roster_idx: 15, visible_action: ACTION_IDS.NAV_SCREEN, vx_dm_s: 35, facing_bin: 128 },
  0.5,
  { ownerSlot: 0, ballZ: 0.8, phase: 1, clockSec: 1.0 },
);
assert.ok(Math.abs(poseSlide.facing - Math.PI) < 1e-6, 'facing_bin=128 must map to PI');
assert.equal(poseSlide.technique, 'mirror_slide');
assert.equal(poseCloseout.technique, 'closeout_chop');
assert.equal(poseBoxOut.technique, 'seal_boxout');
assert.equal(poseNav.technique, 'skinny_fight_over');
assert.ok(poseCloseout.rightHand.y > poseSlide.rightHand.y + 0.4, 'Closeout must raise high contest hand above DefSlide');
assert.ok(poseBoxOut.rightHand.x < 0 && poseBoxOut.leftHand.x < 0, 'BoxOut must spread elbows backward');
assert.ok(Math.abs(poseNav.torsoTwist) > 0.4, 'NavScreen must twist torso sideways to squeeze skinny');

// 7. Layer-2 Micro-Techniques: Passes, Crossover, EuroStep, Dunks, Layups
const poseBouncePass = computePlayerPose(
  0,
  { ...pWireBase, visible_action: ACTION_IDS.PASS },
  { ...pWireBase, visible_action: ACTION_IDS.PASS },
  0.5,
  { ownerSlot: -1, ballZ: 0.55, ballVx: 8, ballVy: 0, ballVz: -3.2, phase: 1, clockSec: 1.0 },
);
assert.equal(poseBouncePass.technique, 'bounce_pass');

const poseBehindBack = computePlayerPose(
  0,
  { ...pWireBase, visible_action: ACTION_IDS.PASS, facing_bin: 0 },
  { ...pWireBase, visible_action: ACTION_IDS.PASS, facing_bin: 0 },
  0.5,
  { ownerSlot: -1, ballZ: 1.1, ballVx: -6, ballVy: 1, ballVz: 0.4, phase: 1, clockSec: 1.0 },
);
assert.equal(poseBehindBack.technique, 'behind_the_back_pass');

const poseNoLook = computePlayerPose(
  0,
  { ...pWireBase, visible_action: ACTION_IDS.PASS, facing_bin: 0 },
  { ...pWireBase, visible_action: ACTION_IDS.PASS, facing_bin: 0 },
  0.5,
  { ownerSlot: -1, ballZ: 1.2, ballVx: 1, ballVy: 7, ballVz: 0.5, phase: 1, clockSec: 1.0 },
);
assert.equal(poseNoLook.technique, 'no_look_pass');

const poseEuro = computePlayerPose(
  0,
  { ...pWireBase, x_mm: 10500, y_mm: 500, visible_action: ACTION_IDS.DRIVE, vx_dm_s: 30, vy_dm_s: 22 },
  { ...pWireBase, x_mm: 10800, y_mm: 700, visible_action: ACTION_IDS.DRIVE, vx_dm_s: 30, vy_dm_s: 22 },
  0.5,
  { ownerSlot: 0, ballZ: 0.9, rimX: 12.73, phase: 1, clockSec: 1.0 },
);
assert.equal(poseEuro.technique, 'euro_step');

const poseCross = computePlayerPose(
  0,
  { ...pWireBase, x_mm: 5500, y_mm: 500, visible_action: ACTION_IDS.DRIBBLE, vx_dm_s: 20, vy_dm_s: 18 },
  { ...pWireBase, x_mm: 5700, y_mm: 680, visible_action: ACTION_IDS.DRIBBLE, vx_dm_s: 20, vy_dm_s: 18 },
  0.5,
  { ownerSlot: 0, ballZ: 0.65, isDribble: true, rimX: 12.73, phase: 1, clockSec: 1.0 },
);
assert.equal(poseCross.technique, 'crossover');

const poseTomahawk = computePlayerPose(
  0,
  { ...pWireBase, x_mm: 12000, y_mm: 0, visible_action: ACTION_IDS.DUNK, vx_dm_s: 38, public_flags: PUBLIC_FLAGS.AIRBORNE },
  { ...pWireBase, x_mm: 12300, y_mm: 0, visible_action: ACTION_IDS.DUNK, vx_dm_s: 38, public_flags: PUBLIC_FLAGS.AIRBORNE },
  0.5,
  { ownerSlot: 0, ballZ: 2.9, rimX: 12.73, phase: 1, clockSec: 1.0 },
);
assert.equal(poseTomahawk.technique, 'one_hand_tomahawk');
assert.ok(poseTomahawk.z > 0.55);

// 8. Dribbling hand tracks physical bounce Z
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

// 9. Same-slot substitution must NOT lerp across the court between distinct roster_idx players
const tracker = new PlayerMotionTracker();
const subOut = { ...pWireBase, roster_idx: 2, x_mm: -8000, y_mm: 3000 };
const subIn = { ...pWireBase, roster_idx: 7, x_mm: 6000, y_mm: -4000 };
const poseSub = computePlayerPose(2, subOut, subIn, 0.5, { ownerSlot: 0, ballZ: 0.9, phase: 1, clockSec: 2.0, tracker });
assert.equal(poseSub.x, -8.0, 'Same-slot substitution must hold outgoing player position during tick boundary');
assert.equal(poseSub.y, 3.0, 'Same-slot substitution must not lerp y across court');

// 10. Round-1 regression: multi-tick REBOUND -> DUNK yields putback_dunk via lastDistinctAction,
// and takeoff tick passes aligned airborne flag into resolveMicroTechnique
const trackerPutback = new PlayerMotionTracker();
const pReb = { ...pWireBase, roster_idx: 4, x_mm: 12100, y_mm: 200, visible_action: ACTION_IDS.REBOUND, public_flags: PUBLIC_FLAGS.AIRBORNE };
computePlayerPose(4, pReb, pReb, 0.5, { ownerSlot: 4, ballZ: 2.8, rimX: 12.73, phase: 1, clockSec: 10.0, tracker: trackerPutback });
computePlayerPose(4, pReb, pReb, 0.5, { ownerSlot: 4, ballZ: 2.6, rimX: 12.73, phase: 1, clockSec: 10.1, tracker: trackerPutback });
const pDunkTakeoff = { ...pWireBase, roster_idx: 4, x_mm: 12200, y_mm: 150, visible_action: ACTION_IDS.DUNK, public_flags: PUBLIC_FLAGS.AIRBORNE };
const posePutback = computePlayerPose(4, pDunkTakeoff, pDunkTakeoff, 0.5, { ownerSlot: 4, ballZ: 2.9, rimX: 12.73, phase: 1, clockSec: 10.2, tracker: trackerPutback });
assert.equal(posePutback.technique, 'putback_dunk', 'Multi-tick REBOUND -> DUNK must resolve putback_dunk via lastDistinctAction');

const pGroundLayup = { ...pWireBase, roster_idx: 5, x_mm: 11800, y_mm: 300, visible_action: ACTION_IDS.LAYUP, vx_dm_s: 42, public_flags: 0 };
const pAirLayup = { ...pGroundLayup, public_flags: PUBLIC_FLAGS.AIRBORNE };
const poseTakeoffLayup = computePlayerPose(5, pGroundLayup, pAirLayup, 0.5, { ownerSlot: 5, ballZ: 2.4, rimX: 12.73, phase: 1, clockSec: 11.0 });
assert.ok(poseTakeoffLayup.z > 0.1, 'Takeoff transition tick must already lift above floor');
assert.notEqual(poseTakeoffLayup.technique, 'euro_step_layup', 'Airborne takeoff tick must resolve airborne layup finish, not grounded euro-step');

// 11. Round-2 regression: C0 continuity at takeoff -> full airborne tick boundary (0 pop)
const trackerC0 = new PlayerMotionTracker();
const pG = { ...pWireBase, roster_idx: 8, x_mm: 11200, y_mm: 0, visible_action: ACTION_IDS.DUNK, public_flags: 0 };
const pA = { ...pG, public_flags: PUBLIC_FLAGS.AIRBORNE };
const zTakeoffEnd = computePlayerPose(8, pG, pA, 1.0, { ownerSlot: 8, ballZ: 2.5, rimX: 12.73, phase: 1, clockSec: 20.099, tracker: trackerC0 }).z;
const zMidStart = computePlayerPose(8, pA, pA, 0.0, { ownerSlot: 8, ballZ: 2.6, rimX: 12.73, phase: 1, clockSec: 20.100, tracker: trackerC0 }).z;
assert.ok(Math.abs(zMidStart - zTakeoffEnd) < 1e-4, `Takeoff->midflight C0 continuity violated: ${zTakeoffEnd} vs ${zMidStart}`);
// Advance 2 midflight ticks, then verify midflight -> landing boundary C0 continuity (0 snap)
computePlayerPose(8, pA, pA, 0.5, { ownerSlot: 8, ballZ: 2.9, rimX: 12.73, phase: 1, clockSec: 20.150, tracker: trackerC0 });
const zMidEnd = computePlayerPose(8, pA, pA, 1.0, { ownerSlot: 8, ballZ: 2.8, rimX: 12.73, phase: 1, clockSec: 20.300, tracker: trackerC0 }).z;
const zLandStart = computePlayerPose(8, pA, pG, 0.0, { ownerSlot: 8, ballZ: 2.7, rimX: 12.73, phase: 1, clockSec: 20.300, tracker: trackerC0 }).z;
const zLandEnd = computePlayerPose(8, pA, pG, 1.0, { ownerSlot: 8, ballZ: 1.5, rimX: 12.73, phase: 1, clockSec: 20.400, tracker: trackerC0 }).z;
assert.ok(Math.abs(zLandStart - zMidEnd) < 1e-4, `Midflight->landing C0 continuity violated: ${zMidEnd} vs ${zLandStart}`);
assert.equal(zLandEnd, 0, 'Landing end must touch floor cleanly (z===0)');
// Verify DRIVE (grounded) -> DUNK (airborne) action change on takeoff still preserves exact C0 continuity
const trackerDriveDunk = new PlayerMotionTracker();
const pDriveG = { ...pWireBase, roster_idx: 9, x_mm: 11200, y_mm: 0, visible_action: ACTION_IDS.DRIVE, public_flags: 0 };
const pDunkA = { ...pDriveG, visible_action: ACTION_IDS.DUNK, public_flags: PUBLIC_FLAGS.AIRBORNE };
const zDriveTakeoffEnd = computePlayerPose(9, pDriveG, pDunkA, 1.0, { ownerSlot: 9, ballZ: 2.5, rimX: 12.73, phase: 1, clockSec: 30.099, tracker: trackerDriveDunk }).z;
const zDunkMidStart = computePlayerPose(9, pDunkA, pDunkA, 0.0, { ownerSlot: 9, ballZ: 2.6, rimX: 12.73, phase: 1, clockSec: 30.100, tracker: trackerDriveDunk }).z;
assert.ok(Math.abs(zDunkMidStart - zDriveTakeoffEnd) < 1e-4, `DRIVE->DUNK takeoff C0 continuity violated: ${zDriveTakeoffEnd} vs ${zDunkMidStart}`);

console.log('test_viewer3d_kinematics.mjs: ALL PASS (11/11 two-layer & true-airborne groups)');
