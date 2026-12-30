import assert from 'node:assert/strict';
import { courtGeometry } from '../viewer/court.js';
import {
  ACTION_IDS,
  BALL_RADIUS,
  BallCoupler,
  PUBLIC_FLAGS,
  PlayerMotionTracker,
  classifyShotArcStyle,
  computeBallKinematics,
  resolveEngineDribbleHand,
  computePlayerPose,
  evaluateDribbleWave,
  extractWireBall,
  lerpAngle,
  resolveVisualSeparation,
  solveTwoBoneArmIK,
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
const wFloor = evaluateDribbleWave(0.5, 0.25);
const wApex = evaluateDribbleWave(0.0, 0.25);
assert.equal(wFloor.bounce01, 0, 'Dribble wave must touch exact floor (bounce01===0) at phase 0.5');
assert.equal(wApex.bounce01, 1, 'Dribble wave must reach palm apex (bounce01===1) at phase 0.0');
assert.ok(wApex.handFollow01 > wFloor.handFollow01 + 0.4, 'Dribbling hand must travel down on push and rise to apex');
const poseDrib = computePlayerPose(
  0,
  { ...pWireBase, visible_action: ACTION_IDS.DRIBBLE, vx_dm_s: 12 },
  { ...pWireBase, visible_action: ACTION_IDS.DRIBBLE, vx_dm_s: 12 },
  0.5,
  { ownerSlot: 0, ballZ: 0.6, isDribble: true, phase: 1, clockSec: 1.0 },
);
assert.equal(poseDrib.ballControl.mode, 'dribble', 'Active DRIBBLE must emit dribble ballControl mode');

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

// 12. M13 Variable-Tempo Dribble Cadence: slow hesitation (hang-time) vs rapid burst/crossover, zero phase snap
const trackerTempo = new PlayerMotionTracker();
const slowP = { ...pWireBase, roster_idx: 1, visible_action: ACTION_IDS.DRIBBLE, vx_dm_s: 8, vy_dm_s: 0 };
const fastP = { ...pWireBase, roster_idx: 1, visible_action: ACTION_IDS.DRIVE, vx_dm_s: 52, vy_dm_s: 0 };
let prevPhase = -1;
let slowFreq = 0;
let fastFreq = 0;
for (let k = 0; k < 25; k++) {
  const c = 1.0 + k * 0.05;
  const pose = computePlayerPose(1, slowP, slowP, 0.0, { ownerSlot: 1, isDribble: true, phase: 1, clockSec: c, tracker: trackerTempo });
  slowFreq = pose.ballControl.dribbleFreq;
  const curPhase = trackerTempo.slots[1].dribblePhase;
  if (prevPhase >= 0) {
    assert.ok(curPhase >= prevPhase && curPhase - prevPhase < 0.25, 'Dribble phase must advance monotonically without snapping');
  }
  prevPhase = curPhase;
}
for (let k = 0; k < 25; k++) {
  const c = 2.25 + k * 0.05;
  const pose = computePlayerPose(1, fastP, fastP, 0.0, { ownerSlot: 1, isDribble: true, phase: 1, clockSec: c, tracker: trackerTempo });
  fastFreq = pose.ballControl.dribbleFreq;
  const curPhase = trackerTempo.slots[1].dribblePhase;
  assert.ok(curPhase >= prevPhase && curPhase - prevPhase < 0.30, 'Tempo shift from slow to fast must preserve phase continuity');
  prevPhase = curPhase;
}
assert.ok(fastFreq > slowFreq + 0.8, `Fast drive cadence (${fastFreq.toFixed(2)}Hz) must clearly exceed slow hesi (${slowFreq.toFixed(2)}Hz)`);
// Higher hangBias produces longer palm dwell at u = 0.20 (near apex)
assert.ok(
  evaluateDribbleWave(0.20, 0.44).bounce01 > evaluateDribbleWave(0.20, 0.08).bounce01 + 0.05,
  'Slow hesitation hangBias must hold ball higher near apex than rapid pound dribble',
);

// 13. M13 2-Bone Analytical Arm IK: exact segment lengths & zero NaN on extreme targets
const sh = { x: 0, y: 0.64, z: 0.28 };
const tgt = { x: 0.35, y: 0.90, z: 0.20 };
const L1 = 0.32;
const L2 = 0.30;
const elbow = solveTwoBoneArmIK(sh, tgt, L1, L2, { x: -0.4, y: -0.3, z: 0.85 });
const d1 = Math.hypot(elbow.x - sh.x, elbow.y - sh.y, elbow.z - sh.z);
const d2 = Math.hypot(tgt.x - elbow.x, tgt.y - elbow.y, tgt.z - elbow.z);
assert.ok(Math.abs(d1 - L1) < 1e-5, `Upper arm length mismatch: ${d1} vs ${L1}`);
assert.ok(Math.abs(d2 - L2) < 1e-5, `Forearm length mismatch: ${d2} vs ${L2}`);
const elbowFar = solveTwoBoneArmIK(sh, { x: 5.0, y: 5.0, z: 5.0 }, L1, L2, { x: 0, y: -1, z: 1 });
assert.ok(Number.isFinite(elbowFar.x) && Number.isFinite(elbowFar.y) && Number.isFinite(elbowFar.z), 'Over-extended IK must remain finite');

// 14. M13 World-Space Ball Reach IK on Rebound (hands aim at actual world ball side)
const pRebReach = { ...pWireBase, roster_idx: 4, x_mm: 5000, y_mm: 0, facing_bin: 0, visible_action: ACTION_IDS.REBOUND, public_flags: PUBLIC_FLAGS.AIRBORNE };
const poseRebLeft = computePlayerPose(4, pRebReach, pRebReach, 0.5, { ownerSlot: -1, ballX: 5.6, ballY: 0.5, ballZ: 2.3, phase: 1, clockSec: 5.0 });
const poseRebRight = computePlayerPose(4, pRebReach, pRebReach, 0.5, { ownerSlot: -1, ballX: 5.6, ballY: -0.5, ballZ: 2.3, phase: 1, clockSec: 5.0 });
assert.ok(poseRebRight.rightHand.z > poseRebLeft.rightHand.z + 0.3, 'Rebound Reach IK must steer hands toward actual ball lateral position');

// 15. M13 BallCoupler: Hand-Socket Attachment, Chest Clearance & Smooth Release Blend
const coupler = new BallCoupler();
const mockSockets = {
  right: { x: 2.20, y: 1.55, z: 0.14 },
  left: { x: 2.20, y: 1.55, z: -0.14 },
  torso: { x: 2.00, y: 1.10, z: 0.00 },
  forward: { x: 1, y: 0, z: 0 },
};
const heldPose = { slot: 0, isOwner: true, technique: 'pump_fake_or_prep', ballControl: { mode: 'two_hand', bounce01: 1, dribbleHandBlend: 1, dribbleFreq: 0 } };
const heldBall = coupler.update({ x: 2.0, y: 0.0, z: 1.0, inFlight: false, spinRate: 1 }, heldPose, mockSockets, 0.05);
const heldX = heldBall.x;
assert.equal(heldBall.coupled, true);
assert.ok(heldX - mockSockets.torso.x >= 0.305, `Two-hand held ball must maintain chest clearance (>=0.31m), got ${heldX - mockSockets.torso.x}`);
// Transition to ShotFlight must smoothly blend from hand socket (no instant jump to raw flight x=3.2)
const rel1 = coupler.update({ x: 3.2, y: 0.0, z: 2.6, inFlight: true, spinRate: 10 }, null, null, 0.02);
assert.equal(rel1.coupled, false);
assert.ok(rel1.x > heldX && rel1.x < 3.0, `Release frame must smoothly blend from socket (${heldX}) toward flight (3.2), got ${rel1.x}`);

// 16. M13 Elliptical Visual Separation prevents player-player torso & ring interpenetration
const overlapPoses = [
  { slot: 0, x: 0.0, y: 0.0, z: 0.0, facing: 0 },
  { slot: 1, x: 0.25, y: 0.0, z: 0.0, facing: Math.PI },
];
resolveVisualSeparation(overlapPoses, [1.0, 1.0]);
const sepDist = Math.hypot(overlapPoses[1].x - overlapPoses[0].x, overlapPoses[1].y - overlapPoses[0].y);
assert.ok(sepDist >= 0.48, `Visual separation must push overlapping chest-to-chest players apart (>=0.48m), got ${sepDist}`);

// 17. M14 No-Traveling Rule: moving ball-handler without GATHERED never cradles ball in two_hand mode
const pRetreat = { ...pWireBase, roster_idx: 2, x_mm: 5000, y_mm: 0, vx_dm_s: -25, vy_dm_s: 0, visible_action: ACTION_IDS.DRIVE, public_flags: 0 };
const poseRetreat = computePlayerPose(2, pRetreat, pRetreat, 0.5, { ownerSlot: 2, isDribble: true, rimX: 12.73, phase: 1, clockSec: 12.0 });
assert.equal(poseRetreat.technique, 'retreat_dribble', 'Ungathered retreating drive must resolve retreat_dribble, not two-hand step_back_gather');
assert.equal(poseRetreat.ballControl.mode, 'dribble', 'Retreating drive must stay in live dribble mode');

const pCatchRun = { ...pWireBase, roster_idx: 2, x_mm: 4000, y_mm: 0, vx_dm_s: 36, vy_dm_s: 0, visible_action: ACTION_IDS.CATCH, public_flags: 0 };
const poseCatchRun = computePlayerPose(2, pCatchRun, pCatchRun, 0.5, { ownerSlot: 2, isDribble: false, rimX: 12.73, phase: 1, clockSec: 12.1 });
assert.equal(poseCatchRun.ballControl.mode, 'dribble', 'Fast-moving ball-handler in CATCH must dribble instead of cradling while running');

const pSprintOwner = { ...pWireBase, roster_idx: 2, x_mm: 4000, y_mm: 0, vx_dm_s: 45, vy_dm_s: 0, visible_action: ACTION_IDS.SPRINT, public_flags: 0 };
const poseSprintOwner = computePlayerPose(2, pSprintOwner, pSprintOwner, 0.5, { ownerSlot: 2, isDribble: false, rimX: 12.73, phase: 1, clockSec: 12.2 });
assert.equal(poseSprintOwner.ballControl.mode, 'dribble', 'Sprinting ball-handler must dribble instead of traveling');

// 18. M14 Continuous Stride Phase & Push-Dribble Forward Lead
const trackerStride = new PlayerMotionTracker();
let prevStride = -1;
for (let k = 0; k < 20; k++) {
  const vxDm = k < 10 ? 15 : 48;
  const pMove = { ...pWireBase, roster_idx: 3, visible_action: ACTION_IDS.SPRINT, vx_dm_s: vxDm, vy_dm_s: 0 };
  const pose = computePlayerPose(3, pMove, pMove, 0.0, { ownerSlot: -1, phase: 1, clockSec: 1.0 + k * 0.05, tracker: trackerStride });
  if (prevStride >= 0) {
    assert.ok(pose.stridePhase >= prevStride && pose.stridePhase - prevStride < 0.9, 'Stride phase must advance smoothly without snapping on speed jump');
  }
  prevStride = pose.stridePhase;
}
const couplerLead = new BallCoupler();
const slowDribBall = couplerLead.update(
  { x: 2.0, y: 0.0, z: 0.6, inFlight: false, spinRate: 4 },
  { slot: 0, isOwner: true, speed: 0.5, technique: 'hesitation_dribble', ballControl: { mode: 'dribble', bounce01: 0.5, dribbleHandBlend: 1, dribbleFreq: 1.4 } },
  mockSockets,
  0.05,
);
const slowX = slowDribBall.x;
const fastDribBall = couplerLead.update(
  { x: 2.0, y: 0.0, z: 0.6, inFlight: false, spinRate: 8 },
  { slot: 0, isOwner: true, speed: 5.0, technique: 'speed_burst_drive', ballControl: { mode: 'dribble', bounce01: 0.5, dribbleHandBlend: 1, dribbleFreq: 3.0 } },
  mockSockets,
  0.05,
);
assert.ok(fastDribBall.x > slowX + 0.10, `Fast burst dribble (${fastDribBall.x}) must push ball further ahead than slow dribble (${slowX})`);

// P2 #4 coverage: stridePhase dt=0 idempotency, seek reset, and PASS follow-through
const pIdleMove = { ...pWireBase, roster_idx: 3, visible_action: ACTION_IDS.SPRINT, vx_dm_s: 30, vy_dm_s: 0 };
const spBefore = computePlayerPose(3, pIdleMove, pIdleMove, 0.0, { ownerSlot: -1, phase: 1, clockSec: 2.0, tracker: trackerStride }).stridePhase;
const spSame = computePlayerPose(3, pIdleMove, pIdleMove, 0.0, { ownerSlot: -1, phase: 1, clockSec: 2.0, tracker: trackerStride }).stridePhase;
assert.equal(spSame, spBefore, 'stridePhase must be idempotent when dt === 0');
const spSeek = computePlayerPose(3, pIdleMove, pIdleMove, 0.0, { ownerSlot: -1, phase: 1, clockSec: 0.5, tracker: trackerStride }).stridePhase;
assert.ok(spSeek >= 0 && spSeek < Math.PI * 2, 'stridePhase must reset cleanly on backward seek');

const trackerPass = new PlayerMotionTracker();
const pPass = { ...pWireBase, roster_idx: 6, visible_action: ACTION_IDS.PASS, vx_dm_s: 0, vy_dm_s: 0 };
const pAfterPass = { ...pWireBase, roster_idx: 6, visible_action: ACTION_IDS.IDLE, vx_dm_s: 0, vy_dm_s: 0 };
computePlayerPose(6, pPass, pPass, 0.0, { ownerSlot: 6, phase: 1, clockSec: 5.0, tracker: trackerPass });
const posePassFollow = computePlayerPose(6, pAfterPass, pAfterPass, 0.0, { ownerSlot: -1, phase: 1, clockSec: 5.1, tracker: trackerPass });
assert.ok(posePassFollow.rightHand.x > 0.35, `Pass follow-through must hold extended arm right after release, got ${posePassFollow.rightHand.x}`);

// 19. Engine-authoritative 3D left/right dribble hand & crossover centerline tracking (180-deg symmetric)
assert.equal(resolveEngineDribbleHand(4.0, 0.0, 0.0, 4.35, -0.24), 1, 'facing +x, ball at -y is right hand (+1)');
assert.equal(resolveEngineDribbleHand(4.0, 0.0, 0.0, 4.35, 0.24), -1, 'facing +x, ball at +y is left hand (-1)');
assert.equal(resolveEngineDribbleHand(4.0, 0.0, 0.0, 4.35, 0.0), 0, 'facing +x, ball at centerline is crossover transit (0)');
assert.equal(resolveEngineDribbleHand(-4.0, 0.0, Math.PI, -4.35, 0.24), 1, '180-deg away: right hand invariant');
assert.equal(resolveEngineDribbleHand(-4.0, 0.0, Math.PI, -4.35, -0.24), -1, '180-deg away: left hand invariant');

const trackerHand = new PlayerMotionTracker();
const pDrib = { ...pWireBase, roster_idx: 2, x_mm: 4000, y_mm: 0, vx_dm_s: 25, vy_dm_s: 0, facing_bin: 0, visible_action: ACTION_IDS.DRIVE, public_flags: PUBLIC_FLAGS.HAS_BALL };
const poseEngineLeft = computePlayerPose(2, pDrib, pDrib, 0.0, {
  ownerSlot: 2, isDribble: true, ballX: 4.35, ballY: 0.24, ballZ: 0.72, phase: 1, clockSec: 1.0, tracker: trackerHand,
});
assert.ok(poseEngineLeft.ballControl.dribbleHandBlend < -0.5, `Engine left-hand ball must drive left-hand 3D blend, got ${poseEngineLeft.ballControl.dribbleHandBlend}`);
const poseEngineCross = computePlayerPose(2, pDrib, pDrib, 0.0, {
  ownerSlot: 2, isDribble: true, ballX: 4.35, ballY: 0.0, ballZ: 0.50, phase: 1, clockSec: 1.1, tracker: trackerHand,
});
assert.ok(Math.abs(poseEngineCross.ballControl.dribbleHandBlend) < Math.abs(poseEngineLeft.ballControl.dribbleHandBlend), 'Centerline transit must sweep dribbleHandBlend toward 0');
const poseEngineRight = computePlayerPose(2, pDrib, pDrib, 0.0, {
  ownerSlot: 2, isDribble: true, ballX: 4.35, ballY: -0.24, ballZ: 0.72, phase: 1, clockSec: 1.2, tracker: trackerHand,
});
assert.ok(poseEngineRight.ballControl.dribbleHandBlend > poseEngineCross.ballControl.dribbleHandBlend, 'Engine right-hand ball must sweep dribbleHandBlend toward +1');

console.log('test_viewer3d_kinematics.mjs: ALL PASS (19/19 two-layer, M13/M14 hand-ball coupling, no-traveling, cadence, stride, IK & engine dribble-hand groups)');
