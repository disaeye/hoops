// 60fps two-layer procedural basketball kinematics & anatomical StylizedJerseyRig (M12).
// Layer 1 (Macro Functional): `visible_action` (20 states) + `public_flags` (7 bits) from HPS1 wire schema.
// Layer 2 (Micro Technique): 35+ deterministic basketball techniques derived from short-window
// trajectory curvature, facing angular velocity, ball 3D arc, rim/defender geometry, and contact flags.
// Pure math helpers have zero DOM/WebGL dependency so they run directly in Node tests.

export const ACTION_IDS = Object.freeze({
  IDLE: 0,
  JOG: 1,
  SPRINT: 2,
  DRIBBLE: 3,
  DRIVE: 4,
  POST_UP: 5,
  SET_SCREEN: 6,
  NAV_SCREEN: 7,
  PASS: 8,
  CATCH: 9,
  JUMP_SHOT: 10,
  LAYUP: 11,
  DUNK: 12,
  DEF_SLIDE: 13,
  CLOSEOUT: 14,
  CONTEST: 15,
  BOX_OUT: 16,
  REBOUND: 17,
  DIVE: 18,
  FALL: 19,
});

export const PUBLIC_FLAGS = Object.freeze({
  BALL_OWNER: 0x01,
  PLANTED_SCREEN: 0x02,
  AIRBORNE: 0x04,
  PAINT_WARN: 0x08,
  FOUL_TROUBLE: 0x10,
  GATHERED: 0x20,
  CONTACT: 0x40,
});

export const BALL_RADIUS = 0.121; // Official NBA basketball radius (24.2cm diameter)

/**
 * Evaluate asymmetric variable-tempo dribble bounce wave.
 * @param {number} phase Continuous accumulated dribble phase (1.0 = one full palm->floor->palm cycle)
 * @param {number} hangBias Apex palm hang-time bias in [0, 0.55] (higher = longer hesitation pause at top)
 * @returns {{ bounce01: number, handFollow01: number, phaseU: number, floorContact: boolean }}
 */
export function evaluateDribbleWave(phase, hangBias = 0.22) {
  const u = ((phase % 1) + 1) % 1;
  // d = 0 at floor impact (u = 0.5), d = 1 at palm apex (u = 0 or 1)
  const d = Math.abs(2 * u - 1);
  const hb = clamp(hangBias, 0, 0.55);
  // Hang-time exponent shaping: low hangBias = crisp rapid pound, high hangBias = pronounced apex dwell
  const dwellExp = lerp(1.25, 2.75, hb / 0.55);
  const bounce01 = clamp(1 - Math.pow(1 - d, dwellExp), 0, 1);
  // Hand stays in upper portion of arc, pushing down and rising to cushion the ball
  const handFollow01 = 0.44 + 0.56 * bounce01;
  return {
    bounce01,
    handFollow01,
    phaseU: u,
    floorContact: d < 0.09,
  };
}

/**
 * Exact 2-bone analytical arm IK (shoulder -> elbow -> hand) using law of cosines.
 * Zero-NaN, clamped to anatomical reach, optional outElbow to avoid allocations.
 */
export function solveTwoBoneArmIK(shoulder, target, upperLen, foreLen, poleDir, outElbow = null) {
  const dx = target.x - shoulder.x;
  const dy = target.y - shoulder.y;
  const dz = target.z - shoulder.z;
  const rawDist = Math.hypot(dx, dy, dz);
  const minD = Math.abs(upperLen - foreLen) + 0.015;
  const maxD = upperLen + foreLen - 0.006;
  const dist = clamp(rawDist, minD, maxD);

  let ux = 0;
  let uy = -1;
  let uz = 0;
  if (rawDist > 1e-5) {
    ux = dx / rawDist;
    uy = dy / rawDist;
    uz = dz / rawDist;
  }

  const cosA = clamp((upperLen * upperLen + dist * dist - foreLen * foreLen) / (2 * upperLen * dist), -1, 1);
  const sinA = Math.sqrt(Math.max(0, 1 - cosA * cosA));

  // Project poleDir perpendicular to shoulder->target axis u
  const pDotU = poleDir.x * ux + poleDir.y * uy + poleDir.z * uz;
  let bx = poleDir.x - pDotU * ux;
  let by = poleDir.y - pDotU * uy;
  let bz = poleDir.z - pDotU * uz;
  let bLen = Math.hypot(bx, by, bz);
  if (bLen < 1e-5) {
    // Fallback perpendicular axis
    const fx = Math.abs(uy) < 0.9 ? 0 : 1;
    const fy = Math.abs(uy) < 0.9 ? 1 : 0;
    const fz = 0;
    bx = uy * fz - uz * fy;
    by = uz * fx - ux * fz;
    bz = ux * fy - uy * fx;
    bLen = Math.hypot(bx, by, bz) || 1;
  }
  bx /= bLen;
  by /= bLen;
  bz /= bLen;

  const ex = shoulder.x + ux * (upperLen * cosA) + bx * (upperLen * sinA);
  const ey = shoulder.y + uy * (upperLen * cosA) + by * (upperLen * sinA);
  const ez = shoulder.z + uz * (upperLen * cosA) + bz * (upperLen * sinA);

  if (outElbow) {
    outElbow.x = ex;
    outElbow.y = ey;
    outElbow.z = ez;
    return outElbow;
  }
  return { x: ex, y: ey, z: ez };
}

/**
 * Read-only visual anti-clipping separation pass across active 3D player poses.
 * Uses oriented elliptical footprints matching PhysicalProfile chest-to-back vs shoulder width.
 */
const _SEP_DISP_X = new Float64Array(16);
const _SEP_DISP_Y = new Float64Array(16);

export function resolveVisualSeparation(poses, slotWidthScales = null) {
  const n = poses.length;
  if (n < 2) return poses;
  const dispX = n <= _SEP_DISP_X.length ? _SEP_DISP_X.fill(0, 0, n) : new Float64Array(n);
  const dispY = n <= _SEP_DISP_Y.length ? _SEP_DISP_Y.fill(0, 0, n) : new Float64Array(n);
  const maxDisp = 0.15;

  for (let pass = 0; pass < 2; pass++) {
    for (let i = 0; i < n; i++) {
      const a = poses[i];
      if (!a) continue;
      const wA = slotWidthScales ? (slotWidthScales[i] ?? 1.0) : 1.0;
      const rxA = 0.255 * wA;
      const rzA = 0.345 * wA;
      const cA = Math.cos(a.facing || 0);
      const sA = Math.sin(a.facing || 0);

      for (let j = i + 1; j < n; j++) {
        const b = poses[j];
        if (!b) continue;
        // Skip vertical separation when one player is high above the other (e.g. dunk over grounded defender)
        if (Math.abs((a.z || 0) - (b.z || 0)) > 0.75) continue;

        const dx = b.x - a.x;
        const dy = b.y - a.y;
        const dist = Math.hypot(dx, dy);
        if (dist > 0.95) continue;

        const nx = dist > 1e-4 ? dx / dist : 1;
        const ny = dist > 1e-4 ? dy / dist : 0;

        const wB = slotWidthScales ? (slotWidthScales[j] ?? 1.0) : 1.0;
        const rxB = 0.255 * wB;
        const rzB = 0.345 * wB;
        const cB = Math.cos(b.facing || 0);
        const sB = Math.sin(b.facing || 0);

        // Oriented ellipse directional support radii along (nx, ny)
        const locAx = nx * cA + ny * sA;
        const locAz = -nx * sA + ny * cA;
        const rA = Math.hypot(rxA * locAx, rzA * locAz);

        const locBx = nx * cB + ny * sB;
        const locBz = -nx * sB + ny * cB;
        const rB = Math.hypot(rxB * locBx, rzB * locBz);

        const minSep = rA + rB;
        if (dist < minSep) {
          const push = (minSep - dist) * 0.52;
          const px = nx * push;
          const py = ny * push;
          // Apply symmetrically within per-player displacement cap
          const newAx = dispX[i] - px;
          const newAy = dispY[i] - py;
          const lenA = Math.hypot(newAx, newAy);
          if (lenA <= maxDisp) {
            a.x -= px;
            a.y -= py;
            dispX[i] = newAx;
            dispY[i] = newAy;
          }
          const newBx = dispX[j] + px;
          const newBy = dispY[j] + py;
          const lenB = Math.hypot(newBx, newBy);
          if (lenB <= maxDisp) {
            b.x += px;
            b.y += py;
            dispX[j] = newBx;
            dispY[j] = newBy;
          }
        }
      }
    }
  }
  return poses;
}

/**
 * Stateful zero-allocation Hand-Ball Socket Coupler with smooth Release & Catch blending.
 * Operates in Three.js world space: (X = simX, Y = simZ, Z = -simY).
 */
export class BallCoupler {
  constructor() {
    this.initialized = false;
    this.wasCoupled = false;
    this.lastOwnerSlot = -1;
    this.lastWorldX = 0;
    this.lastWorldY = BALL_RADIUS;
    this.lastWorldZ = 0;
    this.blendTimer = 0;
    this.blendDur = 0.10;
    this.blendKind = 'none'; // 'release' | 'catch' | 'none'
    this.blendFromX = 0;
    this.blendFromY = BALL_RADIUS;
    this.blendFromZ = 0;
    this.out = { x: 0, y: BALL_RADIUS, z: 0, coupled: false, mode: 'flight', spinRate: 0 };
  }

  reset() {
    this.initialized = false;
    this.wasCoupled = false;
    this.lastOwnerSlot = -1;
    this.blendTimer = 0;
    this.blendKind = 'none';
  }

  update(ballK, ownerPose, ownerSockets, dt = 0) {
    const out = this.out;
    const rawX = ballK.x;
    const rawY = Math.max(BALL_RADIUS, ballK.z);
    const rawZ = -ballK.y;

    const discontinuous = !this.initialized || dt <= 0 || dt > 0.25;
    if (discontinuous) {
      this.blendTimer = 0;
      this.blendKind = 'none';
    }

    const canCouple = Boolean(
      ownerPose &&
      ownerPose.isOwner &&
      ownerSockets &&
      !ballK.inFlight &&
      ownerPose.ballControl &&
      ownerPose.ballControl.mode !== 'none'
    );

    if (canCouple) {
      const bc = ownerPose.ballControl;
      const rH = ownerSockets.right;
      const lH = ownerSockets.left;
      const torso = ownerSockets.torso;
      const fwd = ownerSockets.forward;
      let tx = rawX;
      let ty = rawY;
      let tz = rawZ;

      if (bc.mode === 'dribble') {
        const handT = clamp((bc.dribbleHandBlend + 1) * 0.5, 0, 1);
        const hx = lerp(lH.x, rH.x, handT);
        const hy = lerp(lH.y, rH.y, handT);
        const hz = lerp(lH.z, rH.z, handT);
        const pushLead = ownerPose.technique === 'retreat_dribble' ? 0.055 : clamp((ownerPose.speed || 0) * 0.042, 0.055, 0.22);
        tx = hx + fwd.x * pushLead;
        tz = hz + fwd.z * pushLead;
        // Exact floor (BALL_RADIUS) to active palm contact
        const palmBallY = Math.max(BALL_RADIUS + 0.12, hy - BALL_RADIUS * 0.78);
        ty = lerp(BALL_RADIUS, palmBallY, bc.bounce01);
      } else if (bc.mode === 'two_hand') {
        tx = (lH.x + rH.x) * 0.5 + fwd.x * 0.04;
        ty = (lH.y + rH.y) * 0.5;
        tz = (lH.z + rH.z) * 0.5 + fwd.z * 0.04;
        // Prevent chest clipping for front-held balls
        if (ownerPose.technique !== 'behind_the_back_pass' && torso) {
          const relX = tx - torso.x;
          const relZ = tz - torso.z;
          const fwdProj = relX * fwd.x + relZ * fwd.z;
          const minClear = 0.34;
          if (fwdProj < minClear) {
            const add = minClear - fwdProj;
            tx += fwd.x * add;
            tz += fwd.z * add;
          }
        }
      } else if (bc.mode === 'right_hand') {
        tx = rH.x + fwd.x * 0.045;
        ty = rH.y + 0.06;
        tz = rH.z + fwd.z * 0.045;
      } else if (bc.mode === 'left_hand') {
        tx = lH.x + fwd.x * 0.045;
        ty = lH.y + 0.06;
        tz = lH.z + fwd.z * 0.045;
      }

      ty = Math.max(BALL_RADIUS, ty);

      // Smooth catch blend when transitioning from flight -> held (or owner change)
      if (!discontinuous && (!this.wasCoupled || this.lastOwnerSlot !== ownerPose.slot)) {
        this.blendKind = 'catch';
        this.blendDur = 0.09;
        this.blendTimer = this.blendDur;
        this.blendFromX = this.lastWorldX;
        this.blendFromY = this.lastWorldY;
        this.blendFromZ = this.lastWorldZ;
      }

      if (this.blendKind === 'catch' && this.blendTimer > 0 && !discontinuous) {
        this.blendTimer = Math.max(0, this.blendTimer - dt);
        const u = 1 - this.blendTimer / this.blendDur;
        const ease = u * u * (3 - 2 * u);
        out.x = lerp(this.blendFromX, tx, ease);
        out.y = Math.max(BALL_RADIUS, lerp(this.blendFromY, ty, ease));
        out.z = lerp(this.blendFromZ, tz, ease);
      } else {
        out.x = tx;
        out.y = ty;
        out.z = tz;
      }

      out.coupled = true;
      out.mode = bc.mode;
      out.spinRate = bc.mode === 'dribble' ? clamp((bc.dribbleFreq || 2.0) * 3.8, 4, 14) : 1.0;
      this.wasCoupled = true;
      this.lastOwnerSlot = ownerPose.slot;
    } else {
      // Uncoupled: flight / loose / dead
      if (!discontinuous && this.wasCoupled && ballK.inFlight) {
        this.blendKind = 'release';
        this.blendDur = 0.10;
        this.blendTimer = this.blendDur;
        this.blendFromX = this.lastWorldX;
        this.blendFromY = this.lastWorldY;
        this.blendFromZ = this.lastWorldZ;
      }

      if (this.blendKind === 'release' && this.blendTimer > 0 && !discontinuous) {
        this.blendTimer = Math.max(0, this.blendTimer - dt);
        const u = 1 - this.blendTimer / this.blendDur;
        const ease = 1 - Math.pow(1 - u, 3);
        out.x = lerp(this.blendFromX, rawX, ease);
        out.y = Math.max(BALL_RADIUS, lerp(this.blendFromY, rawY, ease));
        out.z = lerp(this.blendFromZ, rawZ, ease);
      } else {
        out.x = rawX;
        out.y = rawY;
        out.z = rawZ;
      }

      out.coupled = false;
      out.mode = 'flight';
      out.spinRate = ballK.spinRate;
      this.wasCoupled = false;
      this.lastOwnerSlot = -1;
    }

    this.initialized = true;
    this.lastWorldX = out.x;
    this.lastWorldY = out.y;
    this.lastWorldZ = out.z;
    return out;
  }
}


// Position-baseline physical scale hints (PG -> C) when wire header omits explicit height/weight.
const SLOT_BODY_PROFILE = Object.freeze([
  { heightScale: 0.94, widthScale: 0.93 }, // PG
  { heightScale: 0.98, widthScale: 0.97 }, // SG
  { heightScale: 1.01, widthScale: 1.01 }, // SF
  { heightScale: 1.05, widthScale: 1.06 }, // PF
  { heightScale: 1.09, widthScale: 1.12 }, // C
]);

export function lerp(a, b, t) {
  return a + (b - a) * t;
}

export function clamp(v, lo, hi) {
  return Math.max(lo, Math.min(hi, v));
}

export function wrapAnglePi(a) {
  let d = ((a + Math.PI) % (Math.PI * 2)) - Math.PI;
  if (d < -Math.PI) d += Math.PI * 2;
  return d;
}

export function lerpAngle(a, b, t) {
  return a + wrapAnglePi(b - a) * t;
}

/**
 * Normalize a wire `decodePublicFrameV1` frame's ball fields into meters.
 */
/**
 * Project engine-authoritative 3D ball XY onto handler's body-right axis
 * (`right = (sin(facing), -cos(facing))`) to read live dribble hand:
 * `+1` right hand, `-1` left hand, `0` centerline crossover transit, or `null` if unavailable.
 * Strictly invariant under 180-degree court rotation.
 */
export function resolveEngineDribbleHand(px, py, facing, ballX, ballY) {
  if (!Number.isFinite(px) || !Number.isFinite(py) || !Number.isFinite(facing)) return null;
  if (!Number.isFinite(ballX) || !Number.isFinite(ballY)) return null;
  const ballRight = (ballX - px) * Math.sin(facing) - (ballY - py) * Math.cos(facing);
  if (ballRight >= 0.08) return 1;
  if (ballRight <= -0.08) return -1;
  return 0;
}

export function extractWireBall(frame) {
  if (!frame || !Number.isFinite(frame.ball_x_mm)) return null;
  return {
    x_m: frame.ball_x_mm / 1000,
    y_m: frame.ball_y_mm / 1000,
    z_m: frame.ball_z_mm / 1000,
    state: frame.ball_state ?? 0,
    owner_slot: Number.isInteger(frame.ball_owner_slot) ? frame.ball_owner_slot : -1,
  };
}

/**
 * Classify shot trajectory arc style from normalized ball flight kinematics so 3D
 * visual trails & shooting poses differentiate Dunk, Layup, Floater, 3PT, and Jumper.
 */
export function classifyShotArcStyle(ball, nextBall, rimX, isThreeRange) {
  if (!ball) return 'jumper';
  const z = Number.isFinite(ball.z_m) ? ball.z_m : 0;
  const nz = nextBall && Number.isFinite(nextBall.z_m) ? nextBall.z_m : z;
  const vz = (nz - z) * 10;
  const distRim = Math.hypot((ball.x_m || 0) - rimX, ball.y_m || 0);
  if (distRim < 1.35 && z >= 2.65 && vz <= 1.2) return 'dunk';
  if (distRim < 2.65 && z < 3.65 && vz < 3.4) return 'layup';
  if (distRim >= 2.0 && distRim <= 4.8 && (z >= 3.95 || vz >= 4.4)) return 'floater';
  if (isThreeRange || distRim >= 6.6) return 'three';
  return 'jumper';
}

/**
 * Compute smooth 60fps interpolated ball state from `decodePublicFrameV1` frames.
 */
export function computeBallKinematics(firstFrame, nextFrame, alpha) {
  const b0 = extractWireBall(firstFrame);
  if (!b0) {
    return {
      x: 0,
      y: 0,
      z: 0.12,
      vx: 0,
      vy: 0,
      vz: 0,
      speed: 0,
      spinRate: 0,
      inFlight: false,
      isDribble: false,
      state: 0,
      ownerSlot: -1,
    };
  }
  const b1 = extractWireBall(nextFrame) || b0;
  const t = clamp(alpha, 0, 1);
  const x = lerp(b0.x_m, b1.x_m, t);
  const y = lerp(b0.y_m, b1.y_m, t);
  // BallState: 0=Held, 1=Dribble, 2=PassFlight, 3=ShotFlight, 4=Loose, 5=Dead
  const inFlight = b0.state === 2 || b0.state === 3 || b0.state === 4;
  let z = lerp(b0.z_m, b1.z_m, t);
  if (inFlight && b1 !== b0) {
    // Analytic gravity midpoint lift: 0.5 * g * dt^2 * t * (1 - t) for dt = 0.1s
    z += 0.5 * 9.81 * 0.01 * t * (1 - t);
  }
  const vx = (b1.x_m - b0.x_m) * 10;
  const vy = (b1.y_m - b0.y_m) * 10;
  const vz = (b1.z_m - b0.z_m) * 10;
  const speed = Math.hypot(vx, vy, vz);
  const isDribble = b0.state === 1;
  return {
    x,
    y,
    z: Math.max(0.12, z),
    vx,
    vy,
    vz,
    speed,
    spinRate: inFlight ? clamp(speed * 1.4, 4, 18) : isDribble ? 6.5 : 1.2,
    inFlight,
    isDribble,
    state: b0.state,
    ownerSlot: b0.owner_slot,
  };
}

/**
 * Lightweight zero-allocation per-slot motion history tracker for Layer-2 micro-technique
 * resolution and true parabolic airborne tracking across ticks.
 */
export class PlayerMotionTracker {
  constructor() {
    this.slots = [];
    for (let i = 0; i < 10; i++) {
      this.slots.push(this._makeEmpty());
    }
    this.lastClockSec = -1;
  }

  _makeEmpty() {
    return {
      rosterIdx: -1,
      lastTick: -1,
      prevVx: 0,
      prevVy: 0,
      prevLatV: 0,
      prevFacing: 0,
      prevAction: ACTION_IDS.IDLE,
      lastDistinctAction: ACTION_IDS.IDLE,
      prevAirborne: false,
      airborneStartSec: -1,
      lastLandSec: -10,
      lastReleaseSec: -10,
      lastReleaseAction: ACTION_IDS.IDLE,
      latFlipCount: 0,
      latFlipDecaySec: -10,
      dribbleHand: 1, // +1 right, -1 left (last active side)
      dribbleHandTarget: 1, // +1 right, -1 left, 0 centerline crossover transit
      dribbleHandBlend: 1, // smooth [-1, +1] hand crossover blend
      dribblePhase: 0, // continuous phase accumulator (prevents tempo-change snap)
      dribbleFreq: 1.85, // current smoothed dribble cadence (Hz)
      lastDribbleClockSec: -1,
      stridePhase: 0,
      lastStrideClockSec: -1,
      spinAccum: 0,
    };
  }

  reset() {
    for (let i = 0; i < 10; i++) {
      this.slots[i] = this._makeEmpty();
    }
    this.lastClockSec = -1;
  }

  /**
   * Update slot history for the current rendered clockSec (handles seeking/discontinuity cleanly).
   */
  updateSlot(slot, p0, p1, alpha, clockSec, engineDribbleHand = null) {
    if (this.lastClockSec >= 0 && (clockSec < this.lastClockSec - 1e-4 || clockSec - this.lastClockSec > 0.35)) {
      this.reset();
    }
    this.lastClockSec = clockSec;
    const st = this.slots[slot];
    if (!st || !p0 || p0.roster_idx === 0xff) return null;
    if (st.rosterIdx !== p0.roster_idx) {
      this.slots[slot] = this._makeEmpty();
      this.slots[slot].rosterIdx = p0.roster_idx;
    }
    const s = this.slots[slot];
    const next = (p1 && p1.roster_idx !== 0xff && p1.roster_idx === p0.roster_idx) ? p1 : p0;
    const t = clamp(alpha, 0, 1);
    const vx = lerp((p0.vx_dm_s || 0) / 10, (next.vx_dm_s || 0) / 10, t);
    const vy = lerp((p0.vy_dm_s || 0) / 10, (next.vy_dm_s || 0) / 10, t);
    const f0 = ((p0.facing_bin || 0) / 256) * Math.PI * 2;
    const f1 = ((next.facing_bin || 0) / 256) * Math.PI * 2;
    const facing = lerpAngle(f0, f1, t);
    const flags0 = p0.public_flags || 0;
    const airborne0 = (flags0 & PUBLIC_FLAGS.AIRBORNE) !== 0;
    const action = p0.visible_action ?? ACTION_IDS.IDLE;

    // Lateral velocity in player-local frame (+left/-right perpendicular to facing)
    const latV = -Math.sin(facing) * vx + Math.cos(facing) * vy;
    const tickKey = Math.floor(clockSec * 10 + 1e-4);
    if (tickKey !== s.lastTick) {
      const df = wrapAnglePi(facing - s.prevFacing);
      if (Math.abs(df) > 0.45) {
        s.spinAccum = clamp(s.spinAccum + Math.abs(df), 0, Math.PI * 2);
      } else {
        s.spinAccum *= 0.6;
      }

      // Prefer engine-authoritative dribble hand from 3D ball geometry when live dribbling;
      // fall back to lateral-reversal heuristic only when ball coordinates are absent.
      if (engineDribbleHand === 1 || engineDribbleHand === -1) {
        if (engineDribbleHand !== s.dribbleHand) {
          s.latFlipCount = Math.min(3, s.latFlipCount + 1);
          s.latFlipDecaySec = clockSec;
        } else if (clockSec - s.latFlipDecaySec > 0.55) {
          s.latFlipCount = 0;
        }
        s.dribbleHand = engineDribbleHand;
        s.dribbleHandTarget = engineDribbleHand;
      } else if (engineDribbleHand === 0) {
        s.dribbleHandTarget = 0;
        s.latFlipCount = Math.max(1, s.latFlipCount);
        s.latFlipDecaySec = clockSec;
      } else if (Math.abs(latV) > 1.15 && Math.abs(s.prevLatV) > 0.85 && latV * s.prevLatV < 0) {
        s.latFlipCount = Math.min(3, s.latFlipCount + 1);
        s.latFlipDecaySec = clockSec;
        s.dribbleHand = latV >= 0 ? -1 : 1;
        s.dribbleHandTarget = s.dribbleHand;
      } else if (clockSec - s.latFlipDecaySec > 0.55) {
        s.latFlipCount = 0;
        s.dribbleHandTarget = s.dribbleHand;
      }

      // Track shot/pass release follow-through
      const wasRelease =
        s.prevAction === ACTION_IDS.JUMP_SHOT ||
        s.prevAction === ACTION_IDS.PASS ||
        s.prevAction === ACTION_IDS.LAYUP;
      if (wasRelease && action !== s.prevAction) {
        s.lastReleaseSec = clockSec;
        s.lastReleaseAction = s.prevAction;
      }

      s.prevVx = vx;
      s.prevVy = vy;
      s.prevLatV = latV;
      s.prevFacing = facing;
      if (action !== s.prevAction) {
        s.lastDistinctAction = s.prevAction;
      }
      s.prevAction = action;
      s.lastTick = tickKey;
    }

    // Anchor airborneStartSec when airborne0 first becomes true so airborneSec === 0
    // at t = 0 of the first full airborne tick, matching edgeFactor with exact C0 continuity.
    if (airborne0 && !s.prevAirborne) {
      s.airborneStartSec = clockSec - t * 0.1;
    } else if (!airborne0 && s.prevAirborne) {
      s.lastLandSec = clockSec;
      s.airborneStartSec = -1;
    }
    s.prevAirborne = airborne0;

    // Continuous stride phase integration (zero phase snap on speed changes)
    const speedNow = Math.hypot(vx, vy);
    if (s.lastStrideClockSec < 0 || clockSec < s.lastStrideClockSec - 1e-4 || clockSec - s.lastStrideClockSec > 0.35) {
      s.stridePhase = (slot * 1.7) % (Math.PI * 2);
      s.lastStrideClockSec = clockSec;
    } else {
      const dtS = clamp(clockSec - s.lastStrideClockSec, 0, 0.25);
      if (dtS > 1e-6) {
        if (speedNow > 0.25 && !airborne0) {
          s.stridePhase += (2.8 + speedNow * 2.15) * dtS;
        }
        s.lastStrideClockSec = clockSec;
      }
    }

    return {
      airborneSec: airborne0 && s.airborneStartSec >= 0 ? Math.max(0, clockSec - s.airborneStartSec) : -1,
      stridePhase: s.stridePhase,
      landDecay: clamp(1 - (clockSec - s.lastLandSec) / 0.18, 0, 1),
      releaseDecay: clamp(1 - (clockSec - s.lastReleaseSec) / 0.24, 0, 1),
      lastReleaseAction: s.lastReleaseAction,
      latFlipCount: s.latFlipCount,
      dribbleHand: s.dribbleHand,
      spinAccum: s.spinAccum,
      prevVx: s.prevVx,
      prevVy: s.prevVy,
      prevAction: s.lastDistinctAction,
      latV,
    };
  }

  /**
   * Advance continuous variable-tempo dribble phase for `slot` without phase discontinuities.
   */
  advanceDribble(slot, technique, speed, clockSec) {
    const s = this.slots[slot];
    if (!s) {
      return {
        dribblePhase: clockSec * 1.85,
        dribbleFreq: 1.85,
        dribbleHandBlend: 1,
        hangBias: 0.22,
        apexHeight: 0.90,
      };
    }

    // Target cadence (Hz), apex height (m), and palm hang-time bias by micro-technique & speed
    let targetFreq = 1.45 + clamp(speed * 0.28, 0, 1.35);
    let apexHeight = lerp(1.04, 0.72, clamp(speed / 5.5, 0, 1));
    let hangBias = lerp(0.36, 0.12, clamp(speed / 5.5, 0, 1));

    if (technique === 'hesitation_dribble') {
      targetFreq = 1.24 + clamp(speed * 0.08, 0, 0.22);
      apexHeight = 1.08;
      hangBias = 0.44;
    } else if (technique === 'protect_dribble' || technique === 'retreat_dribble' || technique === 'power_backdown') {
      targetFreq = 1.65 + clamp(speed * 0.14, 0, 0.55);
      apexHeight = 0.90;
      hangBias = 0.26;
    } else if (technique === 'crossover') {
      targetFreq = 2.85 + clamp((speed - 2.0) * 0.14, 0, 0.45);
      apexHeight = 0.66;
      hangBias = 0.08;
    } else if (technique === 'speed_burst_drive' || technique === 'euro_step') {
      targetFreq = 2.60 + clamp((speed - 3.0) * 0.22, 0, 0.70);
      apexHeight = 0.68;
      hangBias = 0.10;
    }

    // Subtle organic human rhythm breathing (+/-7% slow modulation, deterministic per slot)
    targetFreq *= 1.0 + 0.07 * Math.sin(clockSec * 0.95 + slot * 1.9);
    targetFreq = clamp(targetFreq, 1.10, 3.40);

    if (s.lastDribbleClockSec < 0 || clockSec < s.lastDribbleClockSec - 1e-4 || clockSec - s.lastDribbleClockSec > 0.35) {
      s.dribbleFreq = targetFreq;
      s.dribbleHandBlend = s.dribbleHandTarget;
      s.dribblePhase = ((clockSec * targetFreq + slot * 0.37) % 1 + 1) % 1;
      s.lastDribbleClockSec = clockSec;
    } else {
      const dt = clamp(clockSec - s.lastDribbleClockSec, 0, 0.25);
      if (dt > 1e-6) {
        const kFreq = 1 - Math.exp(-7.5 * dt);
        const kHand = 1 - Math.exp(-14.0 * dt);
        s.dribbleFreq = lerp(s.dribbleFreq, targetFreq, kFreq);
        s.dribbleHandBlend = lerp(s.dribbleHandBlend, s.dribbleHandTarget, kHand);
        s.dribblePhase += s.dribbleFreq * dt;
        s.lastDribbleClockSec = clockSec;
      }
    }

    return {
      dribblePhase: s.dribblePhase,
      dribbleFreq: s.dribbleFreq,
      dribbleHandBlend: s.dribbleHandBlend,
      hangBias,
      apexHeight,
    };
  }
}

/**
 * Compute parabolic jump elevation strictly from engine airborne truth (`public_flags & 0x04`).
 * Never floats on grounded PumpFake, GroundPrep, or standing hand-up Contest.
 */
export function computeTrueAirborneZ(action, airborne0, airborne1, alpha, airborneSec, phase) {
  if (!airborne0 && !airborne1) return 0;

  // Peak height (m) and nominal flight duration (s) matched to engine vertical takeoff ranges.
  let peakH = 0.40;
  let flightDur = 0.44;
  if (action === ACTION_IDS.DUNK) {
    peakH = 0.78;
    flightDur = 0.56;
  } else if (action === ACTION_IDS.REBOUND) {
    peakH = phase === 0 ? 0.74 : 0.62; // JumpBall tip-off vs live rebound
    flightDur = phase === 0 ? 0.56 : 0.50;
  } else if (action === ACTION_IDS.CONTEST) {
    peakH = 0.54;
    flightDur = 0.46;
  } else if (action === ACTION_IDS.LAYUP) {
    peakH = 0.52;
    flightDur = 0.46;
  } else if (action === ACTION_IDS.JUMP_SHOT) {
    peakH = 0.42;
    flightDur = 0.42;
  } else if (action === ACTION_IDS.CATCH) {
    peakH = 0.36;
    flightDur = 0.36;
  }

  // Smooth C0-continuous takeoff / landing edges matched to initial mid-flight parabola height
  const uStart = clamp(0.06 / flightDur, 0.10, 0.25);
  const edgeFactor = clamp(4 * uStart * (1 - uStart), 0.35, 0.72);
  if (!airborne0 && airborne1) {
    const u = clamp(alpha, 0, 1);
    return peakH * (edgeFactor * u * (2 - u));
  }
  if (airborne0 && !airborne1) {
    const u = clamp(1 - alpha, 0, 1);
    let startFactor = edgeFactor;
    if (airborneSec != null && airborneSec >= 0) {
      const secAtTickStart = Math.max(0, airborneSec - clamp(alpha, 0, 1) * 0.1);
      const u0 = clamp((secAtTickStart + 0.06) / flightDur, uStart, 0.90);
      startFactor = clamp(4 * u0 * (1 - u0), 0.22, 1.0);
    }
    return peakH * (startFactor * u * (2 - u));
  }

  // Mid-flight symmetric parabola 4 * u * (1 - u) when tracker has elapsed time (>= 0),
  // or canonical mid-apex (0.88 * peakH) for stateless single-frame calls (airborneSec < 0).
  if (airborneSec != null && airborneSec >= 0) {
    const u = clamp((airborneSec + 0.06) / flightDur, uStart, 0.90);
    return peakH * clamp(4 * u * (1 - u), 0.22, 1.0);
  }
  return peakH * 0.88;
}

/**
 * Layer-2 Micro-Technique Resolver: maps (Layer-1 macro action + public_flags + local kinematics
 * + ball/rim context) deterministically onto 35+ concrete basketball techniques.
 */
export function resolveMicroTechnique(action, flags, kin, context = {}) {
  const airborne = (flags & PUBLIC_FLAGS.AIRBORNE) !== 0;
  const plantedScreen = (flags & PUBLIC_FLAGS.PLANTED_SCREEN) !== 0;
  const gathered = (flags & PUBLIC_FLAGS.GATHERED) !== 0;
  const contact = (flags & PUBLIC_FLAGS.CONTACT) !== 0;
  const {
    speed = 0,
    fwdV = 0,
    latV = 0,
    facing = 0,
    isOwner = false,
    x = 0,
    y = 0,
    phase = 1,
    latFlipCount = 0,
    spinAccum = 0,
    prevAction = ACTION_IDS.IDLE,
  } = kin;

  const rimX = Number.isFinite(context.rimX) ? context.rimX : (x >= 0 ? 12.73 : -12.73);
  const distRim = Math.hypot(rimX - x, y);
  const toRimX = (rimX - x) / Math.max(0.2, distRim);
  const toRimY = -y / Math.max(0.2, distRim);
  const velTowardRim = (kin.vx || 0) * toRimX + (kin.vy || 0) * toRimY;
  const ballVx = context.ballVx ?? 0;
  const ballVy = context.ballVy ?? 0;
  const ballVz = context.ballVz ?? 0;
  const ballZ = context.ballZ ?? 1.0;

  if (phase === 6 && isOwner) return 'free_throw_routine';

  switch (action) {
    case ACTION_IDS.JUMP_SHOT: {
      if (!airborne) return 'pump_fake_or_prep';
      if (velTowardRim < -1.0 && distRim >= 5.5) return 'stepback_three';
      if (contact || prevAction === ACTION_IDS.POST_UP || fwdV < -0.55) return 'fadeaway';
      if (distRim >= 2.0 && distRim <= 4.8 && (ballVz > 3.8 || speed > 2.4)) return 'floater_runner';
      if (prevAction === ACTION_IDS.CATCH || speed < 1.1) return 'catch_and_shoot';
      return 'pullup_jumper';
    }
    case ACTION_IDS.LAYUP: {
      if (contact) return 'acrobatic_contact_layup';
      if (latFlipCount >= 1 || Math.abs(latV) > 1.35) return 'euro_step_layup';
      if (Math.abs(x - rimX) < 0.75 && Math.abs(y) > 0.65) return 'reverse_layup';
      return 'finger_roll';
    }
    case ACTION_IDS.DUNK: {
      if (prevAction === ACTION_IDS.REBOUND) return 'putback_dunk';
      if (speed > 4.6 && !contact) return 'windmill_fastbreak';
      if (speed > 3.1) return 'one_hand_tomahawk';
      return 'two_hand_power_dunk';
    }
    case ACTION_IDS.PASS: {
      const bHoriz = Math.hypot(ballVx, ballVy);
      if (bHoriz > 1.0) {
        const passAngle = Math.atan2(ballVy, ballVx);
        const relAngle = Math.abs(wrapAnglePi(passAngle - facing));
        if (relAngle > 1.66) return 'behind_the_back_pass';
        if (relAngle > 0.96) return 'no_look_pass';
      }
      if (ballVz < -1.8 || (ballZ < 0.68 && bHoriz > 3.0)) return 'bounce_pass';
      if (ballVz > 2.6 || bHoriz > 14.0) {
        return distRim > 14.0 ? 'outlet_baseball_pass' : 'lob_skip_pass';
      }
      if (bHoriz > 8.5 && distRim < 8.5) return 'pocket_pass';
      return 'chest_pass';
    }
    case ACTION_IDS.DRIVE: {
      if (contact && spinAccum > 1.25) return 'spin_move';
      if ((gathered || distRim < 3.4) && distRim < 4.5 && (latFlipCount >= 1 || Math.abs(latV) > 1.65)) return 'euro_step';
      if (latFlipCount >= 1 || Math.abs(latV) > 1.45) return 'crossover';
      if (velTowardRim < -1.1) return gathered ? 'step_back_gather' : 'retreat_dribble';
      return 'speed_burst_drive';
    }
    case ACTION_IDS.DRIBBLE: {
      if (gathered && speed <= 1.05) return 'triple_threat_jab';
      if (contact) return 'protect_dribble';
      if (latFlipCount >= 1 || Math.abs(latV) > 1.35) return 'crossover';
      if (velTowardRim < -1.0) return gathered ? 'step_back_gather' : 'retreat_dribble';
      return 'hesitation_dribble';
    }
    case ACTION_IDS.POST_UP: {
      return contact ? 'power_backdown' : 'post_faceup';
    }
    case ACTION_IDS.SET_SCREEN: {
      return plantedScreen || speed <= 0.85 ? 'wide_wall_screen' : 'slip_screen';
    }
    case ACTION_IDS.NAV_SCREEN: {
      if (contact) return 'screen_hit_recoil';
      return speed > 3.0 ? 'skinny_fight_over' : 'under_trail';
    }
    case ACTION_IDS.CATCH: {
      if (isOwner && !airborne && (context.isDribble || speed > 1.15)) {
        return speed > 3.2 ? 'speed_burst_drive' : 'hesitation_dribble';
      }
      return airborne ? 'aerial_catch' : 'catch_reach';
    }
    case ACTION_IDS.DEF_SLIDE: {
      return contact ? 'hand_in_face_pressure' : 'mirror_slide';
    }
    case ACTION_IDS.CLOSEOUT: {
      return speed > 4.2 ? 'flyby_overshoot' : 'closeout_chop';
    }
    case ACTION_IDS.CONTEST: {
      return airborne ? 'vertical_block_jump' : 'standing_contest';
    }
    case ACTION_IDS.BOX_OUT: {
      return 'seal_boxout';
    }
    case ACTION_IDS.REBOUND: {
      return phase === 0 ? 'one_hand_tip' : 'two_hand_snatch';
    }
    case ACTION_IDS.DIVE: {
      return 'hustle_dive';
    }
    case ACTION_IDS.FALL: {
      return 'fallen_recovery';
    }
    case ACTION_IDS.SPRINT: {
      if (isOwner && !airborne && !gathered) return 'speed_burst_drive';
      return 'sprint_cut';
    }
    case ACTION_IDS.JOG: {
      if (isOwner && !airborne && !gathered) return speed > 3.0 ? 'speed_burst_drive' : 'hesitation_dribble';
      return 'jog_relocate';
    }
    default: {
      if (isOwner && gathered && speed <= 1.05) return 'triple_threat_jab';
      if (isOwner) return speed > 3.0 ? 'speed_burst_drive' : 'hesitation_dribble';
      if (phase === 1 && distRim < 11.5) return 'ready_to_shoot';
      return 'idle_relaxed';
    }
  }
}

/**
 * Compute 60fps procedural two-layer pose state for a single `decodePlayerFrameSlotV1` slot.
 * Output is rig-agnostic: consumed by StylizedJerseyRig today and future GLB rigs tomorrow.
 */
export function computePlayerPose(slot, p0, p1, alpha, context = {}) {
  const t = clamp(alpha, 0, 1);
  const next = (p1 && p1.roster_idx !== 0xff && p1.roster_idx === p0.roster_idx) ? p1 : p0;
  const x = lerp(p0.x_mm / 1000, next.x_mm / 1000, t);
  const y = lerp(p0.y_mm / 1000, next.y_mm / 1000, t);
  const vx = lerp((p0.vx_dm_s || 0) / 10, (next.vx_dm_s || 0) / 10, t);
  const vy = lerp((p0.vy_dm_s || 0) / 10, (next.vy_dm_s || 0) / 10, t);
  const speed = Math.hypot(vx, vy);
  const f0 = ((p0.facing_bin || 0) / 256) * Math.PI * 2;
  const f1 = ((next.facing_bin || 0) / 256) * Math.PI * 2;
  const facing = lerpAngle(f0, f1, t);
  const action = p0.visible_action ?? ACTION_IDS.IDLE;
  const flags0 = p0.public_flags || 0;
  const flags1 = next.public_flags || 0;
  const airborne0 = (flags0 & PUBLIC_FLAGS.AIRBORNE) !== 0;
  const airborne1 = (flags1 & PUBLIC_FLAGS.AIRBORNE) !== 0;
  const plantedScreen = (flags0 & PUBLIC_FLAGS.PLANTED_SCREEN) !== 0;
  const gathered = (flags0 & PUBLIC_FLAGS.GATHERED) !== 0;
  const contact = (flags0 & PUBLIC_FLAGS.CONTACT) !== 0;
  const isOwner = Number.isInteger(context.ownerSlot) && context.ownerSlot >= 0 && context.ownerSlot === slot;
  const ballZ = context.ballZ ?? 1.0;
  const phase = context.phase ?? 1;
  const clockSec = context.clockSec ?? 0;

  // Player-local forward (+X) and lateral (+left/-right) velocity components
  const cosF = Math.cos(facing);
  const sinF = Math.sin(facing);
  const fwdV = vx * cosF + vy * sinF;
  const latV = -vx * sinF + vy * cosF;

  const engineDribbleHand = (isOwner && context.isDribble && !gathered)
    ? resolveEngineDribbleHand(x, y, facing, context.ballX, context.ballY)
    : null;
  const hist = context.tracker
    ? context.tracker.updateSlot(slot, p0, next, t, clockSec, engineDribbleHand)
    : null;
  const airborneSec = hist ? hist.airborneSec : -1;
  const landDecay = hist ? hist.landDecay : 0;
  const releaseDecay = hist ? hist.releaseDecay : 0;
  const dribbleHand = hist
    ? hist.dribbleHand
    : (engineDribbleHand !== null ? engineDribbleHand : 1);
  const stridePhase = hist ? hist.stridePhase : (clockSec * (3.2 + speed * 1.9) + slot * 1.7);

  // True engine-grounded parabolic jump elevation (never floats when airborne bit == 0!)
  // On takeoff transitions (!airborne0 && airborne1), use the target airborne action's curve for C0 continuity.
  const jumpAction = (!airborne0 && airborne1) ? (next.visible_action ?? action) : action;
  const jumpZ = computeTrueAirborneZ(jumpAction, airborne0, airborne1, t, airborneSec, phase);
  const airborne = jumpZ > 0.005;

  const effectiveFlags = airborne
    ? (flags0 | PUBLIC_FLAGS.AIRBORNE)
    : (flags0 & ~PUBLIC_FLAGS.AIRBORNE);
  const technique = resolveMicroTechnique(
    action,
    effectiveFlags,
    {
      speed,
      vx,
      vy,
      fwdV,
      latV,
      facing,
      isOwner,
      x,
      y,
      phase,
      latFlipCount: hist ? hist.latFlipCount : 0,
      spinAccum: hist ? hist.spinAccum : 0,
      prevAction: hist ? hist.prevAction : ACTION_IDS.IDLE,
    },
    context,
  );

  let torsoElevation = 0.92;
  let leanForward = clamp(speed * 0.042, 0, 0.26);
  let leanSide = clamp(-latV * 0.035, -0.18, 0.18);
  let torsoTwist = 0;

  // Hand targets in player-local space: +X forward, +Y up, +Z right
  let rightHand = { x: 0.22, y: 1.02, z: 0.28 };
  let leftHand = { x: 0.20, y: 1.02, z: -0.28 };
  let ringPulse = 0;
  let ballControl = null;

  switch (technique) {
    // --- Shooting & Finishing ---
    case 'pump_fake_or_prep': {
      // Grounded gather/pump-fake: knees bent, ball raised to forehead, feet planted (jumpZ === 0)
      torsoElevation = 0.81;
      leanForward = 0.10;
      const fakeNod = Math.sin(clockSec * 14.0 + slot) * 0.05;
      rightHand = { x: 0.28, y: 1.56 + fakeNod, z: 0.12 };
      leftHand = { x: 0.26, y: 1.50 + fakeNod, z: -0.12 };
      ringPulse = 0.45;
      break;
    }
    case 'catch_and_shoot':
    case 'pullup_jumper': {
      torsoElevation = 0.96;
      leanForward = -0.05;
      rightHand = { x: 0.26, y: 2.02, z: 0.10 };
      leftHand = { x: 0.22, y: 1.72, z: -0.14 };
      ringPulse = 0.85;
      break;
    }
    case 'stepback_three':
    case 'fadeaway': {
      torsoElevation = 0.95;
      leanForward = -0.22; // Clear backward fade
      torsoTwist = 0.18;
      rightHand = { x: 0.18, y: 2.04, z: 0.12 };
      leftHand = { x: 0.16, y: 1.72, z: -0.15 };
      ringPulse = 0.90;
      break;
    }
    case 'floater_runner': {
      torsoElevation = 0.96;
      leanForward = 0.14;
      rightHand = { x: 0.36, y: 2.06, z: 0.12 };
      leftHand = { x: 0.14, y: 1.28, z: -0.28 };
      ringPulse = 0.85;
      break;
    }
    case 'finger_roll': {
      torsoElevation = 0.96;
      leanForward = 0.18;
      rightHand = { x: 0.46, y: 2.06, z: 0.14 };
      leftHand = { x: 0.12, y: 1.24, z: -0.30 };
      ringPulse = 0.90;
      break;
    }
    case 'euro_step_layup': {
      const sway = latV >= 0 ? -1 : 1;
      torsoElevation = 0.94;
      leanForward = 0.16;
      leanSide = sway * 0.28;
      torsoTwist = sway * 0.34;
      rightHand = { x: 0.42, y: 2.04, z: 0.22 * sway };
      leftHand = { x: 0.20, y: 1.46, z: -0.22 * sway };
      ringPulse = 0.92;
      break;
    }
    case 'reverse_layup': {
      torsoElevation = 0.96;
      leanForward = -0.12;
      torsoTwist = -0.55;
      rightHand = { x: -0.12, y: 2.04, z: 0.28 };
      leftHand = { x: 0.16, y: 1.38, z: -0.26 };
      ringPulse = 0.92;
      break;
    }
    case 'acrobatic_contact_layup': {
      torsoElevation = 0.93;
      leanForward = 0.08;
      leanSide = 0.26;
      torsoTwist = 0.48;
      rightHand = { x: 0.36, y: 1.94, z: 0.26 };
      leftHand = { x: 0.14, y: 1.32, z: -0.32 };
      ringPulse = 0.95;
      break;
    }
    case 'two_hand_power_dunk':
    case 'putback_dunk': {
      torsoElevation = 0.98;
      leanForward = 0.24;
      rightHand = { x: 0.48, y: 2.22, z: 0.14 };
      leftHand = { x: 0.46, y: 2.18, z: -0.14 };
      ringPulse = 1.0;
      break;
    }
    case 'one_hand_tomahawk': {
      torsoElevation = 0.98;
      leanForward = 0.20;
      torsoTwist = -0.28;
      rightHand = { x: 0.38, y: 2.28, z: 0.18 };
      leftHand = { x: 0.18, y: 1.18, z: -0.36 };
      ringPulse = 1.0;
      break;
    }
    case 'windmill_fastbreak': {
      const arc = Math.sin(clockSec * 16.0);
      torsoElevation = 0.98;
      leanForward = 0.18;
      torsoTwist = -0.38;
      rightHand = { x: 0.34 + arc * 0.14, y: 2.18 + Math.abs(arc) * 0.12, z: 0.24 };
      leftHand = { x: 0.12, y: 1.24, z: -0.38 };
      ringPulse = 1.0;
      break;
    }
    case 'free_throw_routine': {
      torsoElevation = 0.93;
      leanForward = 0.04;
      const ftOsc = Math.sin(clockSec * 4.5) * 0.08;
      rightHand = { x: 0.30, y: 1.24 + ftOsc, z: 0.13 };
      leftHand = { x: 0.30, y: 1.24 + ftOsc, z: -0.13 };
      break;
    }

    // --- Passing (7 Micro-Techniques) ---
    case 'bounce_pass': {
      torsoElevation = 0.78;
      leanForward = 0.30;
      rightHand = { x: 0.50, y: 0.86, z: 0.16 };
      leftHand = { x: 0.46, y: 0.86, z: -0.16 };
      break;
    }
    case 'lob_skip_pass': {
      torsoElevation = 0.96;
      leanForward = -0.06;
      rightHand = { x: 0.34, y: 1.92, z: 0.16 };
      leftHand = { x: 0.32, y: 1.88, z: -0.16 };
      break;
    }
    case 'outlet_baseball_pass': {
      torsoElevation = 0.95;
      leanForward = 0.18;
      torsoTwist = -0.45;
      rightHand = { x: 0.52, y: 1.72, z: 0.24 };
      leftHand = { x: 0.18, y: 1.16, z: -0.34 };
      break;
    }
    case 'behind_the_back_pass': {
      torsoElevation = 0.84;
      leanForward = 0.12;
      torsoTwist = 0.55;
      rightHand = { x: -0.26, y: 0.96, z: -0.14 };
      leftHand = { x: 0.24, y: 1.10, z: -0.32 };
      break;
    }
    case 'no_look_pass': {
      torsoElevation = 0.88;
      leanForward = 0.10;
      torsoTwist = 0.32;
      rightHand = { x: 0.30, y: 1.26, z: 0.46 };
      leftHand = { x: 0.22, y: 1.12, z: -0.28 };
      break;
    }
    case 'pocket_pass': {
      torsoElevation = 0.80;
      leanForward = 0.22;
      torsoTwist = 0.24;
      rightHand = { x: 0.52, y: 1.02, z: 0.22 };
      leftHand = { x: 0.16, y: 1.04, z: -0.28 };
      break;
    }
    case 'chest_pass': {
      torsoElevation = 0.89;
      leanForward = 0.16;
      rightHand = { x: 0.52, y: 1.28, z: 0.16 };
      leftHand = { x: 0.50, y: 1.26, z: -0.16 };
      break;
    }

    // --- Dribbling & Driving (7 Micro-Techniques, Variable-Tempo Cadence) ---
    case 'crossover': {
      const drib = context.tracker
        ? context.tracker.advanceDribble(slot, technique, speed, clockSec)
        : { dribblePhase: clockSec * 2.9 + slot * 0.3, dribbleFreq: 2.9, dribbleHandBlend: dribbleHand, hangBias: 0.08, apexHeight: 0.66 };
      const wave = evaluateDribbleWave(drib.dribblePhase, drib.hangBias);
      const handY = lerp(0.56, drib.apexHeight + 0.16, wave.handFollow01);
      const cutSign = latV >= 0 ? -1 : 1;
      const activeRight = drib.dribbleHandBlend >= 0;
      torsoElevation = 0.77;
      leanForward = 0.24;
      leanSide = cutSign * 0.24;
      torsoTwist = cutSign * 0.30;
      if (activeRight) {
        rightHand = { x: 0.38, y: handY, z: 0.12 };
        leftHand = { x: 0.36, y: lerp(0.96, handY, 0.45), z: -0.26 };
      } else {
        leftHand = { x: 0.38, y: handY, z: -0.12 };
        rightHand = { x: 0.36, y: lerp(0.96, handY, 0.45), z: 0.26 };
      }
      ringPulse = 0.55;
      ballControl = {
        mode: gathered ? 'two_hand' : 'dribble',
        bounce01: wave.bounce01,
        dribbleHandBlend: drib.dribbleHandBlend,
        dribbleFreq: drib.dribbleFreq,
      };
      break;
    }
    case 'euro_step': {
      const sway = latV >= 0 ? -1 : 1;
      torsoElevation = 0.80;
      leanForward = 0.22;
      leanSide = sway * 0.28;
      torsoTwist = sway * 0.36;
      rightHand = { x: 0.34, y: 1.22, z: 0.24 * sway };
      leftHand = { x: 0.32, y: 1.18, z: 0.02 * sway };
      ringPulse = 0.65;
      ballControl = { mode: 'two_hand', bounce01: 1, dribbleHandBlend: 1, dribbleFreq: 0 };
      break;
    }
    case 'spin_move': {
      torsoElevation = 0.82;
      leanForward = 0.18;
      torsoTwist = Math.sin(clockSec * 18.0) * 0.85;
      ringPulse = 0.65;
      if (gathered) {
        rightHand = { x: 0.32, y: 1.06, z: 0.15 };
        leftHand = { x: 0.32, y: 1.06, z: -0.15 };
        ballControl = { mode: 'two_hand', bounce01: 1, dribbleHandBlend: 1, dribbleFreq: 0 };
      } else {
        const drib = context.tracker
          ? context.tracker.advanceDribble(slot, 'crossover', speed, clockSec)
          : { dribblePhase: clockSec * 2.6 + slot * 0.3, dribbleFreq: 2.6, dribbleHandBlend: dribbleHand, hangBias: 0.10, apexHeight: 0.72 };
        const wave = evaluateDribbleWave(drib.dribblePhase, drib.hangBias);
        const handY = lerp(0.56, drib.apexHeight + 0.14, wave.handFollow01);
        rightHand = { x: 0.32, y: drib.dribbleHandBlend >= 0 ? handY : 1.04, z: 0.24 };
        leftHand = { x: 0.32, y: drib.dribbleHandBlend < 0 ? handY : 1.04, z: -0.24 };
        ballControl = { mode: 'dribble', bounce01: wave.bounce01, dribbleHandBlend: drib.dribbleHandBlend, dribbleFreq: drib.dribbleFreq };
      }
      break;
    }
    case 'step_back_gather': {
      torsoElevation = 0.82;
      leanForward = -0.14;
      rightHand = { x: 0.33, y: 1.26, z: 0.14 };
      leftHand = { x: 0.33, y: 1.22, z: -0.14 };
      ringPulse = 0.60;
      ballControl = { mode: 'two_hand', bounce01: 1, dribbleHandBlend: 1, dribbleFreq: 0 };
      break;
    }
    case 'triple_threat_jab': {
      const jab = Math.sin(clockSec * 6.5 + slot) * 0.06;
      torsoElevation = 0.81;
      leanForward = 0.16;
      torsoTwist = jab * 2.5;
      rightHand = { x: 0.34, y: 1.08 + jab, z: 0.15 };
      leftHand = { x: 0.34, y: 1.06 - jab, z: -0.15 };
      ringPulse = 0.45;
      ballControl = { mode: 'two_hand', bounce01: 1, dribbleHandBlend: 1, dribbleFreq: 0 };
      break;
    }
    case 'retreat_dribble': {
      const drib = context.tracker
        ? context.tracker.advanceDribble(slot, technique, speed, clockSec)
        : { dribblePhase: clockSec * 1.85 + slot * 0.3, dribbleFreq: 1.85, dribbleHandBlend: dribbleHand, hangBias: 0.26, apexHeight: 0.90 };
      const wave = evaluateDribbleWave(drib.dribblePhase, drib.hangBias);
      const handY = lerp(0.56, drib.apexHeight + 0.14, wave.handFollow01);
      const retSign = drib.dribbleHandBlend >= 0 ? 1 : -1;
      torsoElevation = 0.80;
      leanForward = -0.10; // Slight athletic backpedal balance
      torsoTwist = 0.28 * retSign;
      if (retSign >= 0) {
        rightHand = { x: 0.28, y: handY, z: 0.32 };
        leftHand = { x: 0.34, y: 1.12, z: -0.34 };
      } else {
        leftHand = { x: 0.28, y: handY, z: -0.32 };
        rightHand = { x: 0.34, y: 1.12, z: 0.34 };
      }
      ringPulse = 0.50;
      ballControl = {
        mode: gathered ? 'two_hand' : 'dribble',
        bounce01: wave.bounce01,
        dribbleHandBlend: drib.dribbleHandBlend,
        dribbleFreq: drib.dribbleFreq,
      };
      break;
    }
    case 'protect_dribble': {
      const drib = context.tracker
        ? context.tracker.advanceDribble(slot, technique, speed, clockSec)
        : { dribblePhase: clockSec * 1.85 + slot * 0.3, dribbleFreq: 1.85, dribbleHandBlend: dribbleHand, hangBias: 0.26, apexHeight: 0.90 };
      const wave = evaluateDribbleWave(drib.dribblePhase, drib.hangBias);
      const handY = lerp(0.58, drib.apexHeight + 0.16, wave.handFollow01);
      torsoElevation = 0.80;
      leanForward = 0.18;
      const protSign = drib.dribbleHandBlend >= 0 ? 1 : -1;
      torsoTwist = 0.42 * protSign;
      if (protSign >= 0) {
        rightHand = { x: 0.22, y: handY, z: 0.34 };
        leftHand = { x: 0.36, y: 1.12, z: -0.36 }; // Off-arm shield
      } else {
        leftHand = { x: 0.22, y: handY, z: -0.34 };
        rightHand = { x: 0.36, y: 1.12, z: 0.36 }; // Off-arm shield
      }
      ringPulse = 0.50;
      ballControl = {
        mode: gathered ? 'two_hand' : 'dribble',
        bounce01: wave.bounce01,
        dribbleHandBlend: drib.dribbleHandBlend,
        dribbleFreq: drib.dribbleFreq,
      };
      break;
    }
    case 'speed_burst_drive': {
      const drib = context.tracker
        ? context.tracker.advanceDribble(slot, technique, speed, clockSec)
        : { dribblePhase: clockSec * 2.85 + slot * 0.3, dribbleFreq: 2.85, dribbleHandBlend: dribbleHand, hangBias: 0.10, apexHeight: 0.68 };
      const wave = evaluateDribbleWave(drib.dribblePhase, drib.hangBias);
      const handY = lerp(0.54, drib.apexHeight + 0.16, wave.handFollow01);
      torsoElevation = 0.78;
      leanForward = 0.30;
      torsoTwist = drib.dribbleHandBlend * 0.16;
      if (drib.dribbleHandBlend >= 0) {
        rightHand = { x: 0.40, y: handY, z: 0.30 };
        leftHand = { x: 0.28, y: 1.06, z: -0.38 };
      } else {
        leftHand = { x: 0.40, y: handY, z: -0.30 };
        rightHand = { x: 0.28, y: 1.06, z: 0.38 };
      }
      ringPulse = 0.55;
      ballControl = {
        mode: gathered ? 'two_hand' : 'dribble',
        bounce01: wave.bounce01,
        dribbleHandBlend: drib.dribbleHandBlend,
        dribbleFreq: drib.dribbleFreq,
      };
      break;
    }
    case 'hesitation_dribble': {
      const drib = context.tracker
        ? context.tracker.advanceDribble(slot, technique, speed, clockSec)
        : { dribblePhase: clockSec * 1.32 + slot * 0.3, dribbleFreq: 1.32, dribbleHandBlend: dribbleHand, hangBias: 0.44, apexHeight: 1.08 };
      const wave = evaluateDribbleWave(drib.dribblePhase, drib.hangBias);
      const handY = lerp(0.62, drib.apexHeight + 0.14, wave.handFollow01);
      torsoElevation = 0.86 + wave.bounce01 * 0.035; // Slight upright hesi sell at apex
      leanForward = 0.10;
      if (drib.dribbleHandBlend >= 0) {
        rightHand = { x: 0.34, y: handY, z: 0.28 };
        leftHand = { x: 0.24, y: 1.06, z: -0.32 };
      } else {
        leftHand = { x: 0.34, y: handY, z: -0.28 };
        rightHand = { x: 0.24, y: 1.06, z: 0.32 };
      }
      ringPulse = 0.45;
      ballControl = {
        mode: gathered ? 'two_hand' : 'dribble',
        bounce01: wave.bounce01,
        dribbleHandBlend: drib.dribbleHandBlend,
        dribbleFreq: drib.dribbleFreq,
      };
      break;
    }

    // --- Post & Screens ---
    case 'power_backdown':
    case 'post_faceup': {
      const pushOsc = contact ? Math.sin(clockSec * 11.0 + slot) * 0.05 : 0;
      torsoElevation = 0.78;
      leanForward = 0.22 + pushOsc;
      torsoTwist = 0.28;
      rightHand = { x: 0.30, y: 0.96, z: 0.34 };
      leftHand = { x: -0.18, y: 1.06, z: -0.40 };
      break;
    }
    case 'wide_wall_screen': {
      // Wide braced screen: low center of gravity, arms crossed over chest, broad shoulders facing defender
      torsoElevation = 0.82;
      leanForward = 0.06;
      rightHand = { x: 0.22, y: 1.04, z: -0.10 };
      leftHand = { x: 0.22, y: 1.00, z: 0.10 };
      ringPulse = 0.65;
      break;
    }
    case 'slip_screen': {
      torsoElevation = 0.86;
      leanForward = 0.26;
      const stride = Math.sin(clockSec * 10.0 + slot);
      rightHand = { x: 0.26 + stride * 0.18, y: 1.10, z: 0.30 };
      leftHand = { x: 0.26 - stride * 0.18, y: 1.10, z: -0.30 };
      break;
    }

    // --- Defense, Rebound, Catch & Hustle (All Distinct!) ---
    case 'mirror_slide':
    case 'hand_in_face_pressure': {
      torsoElevation = 0.77;
      leanForward = 0.16;
      leanSide = clamp(-latV * 0.05, -0.22, 0.22);
      const wave = Math.sin(clockSec * 7.5 + slot) * 0.06;
      const activeHandY = technique === 'hand_in_face_pressure' ? 1.48 : 1.14;
      rightHand = { x: 0.36, y: activeHandY + wave, z: 0.46 };
      leftHand = { x: 0.34, y: 1.10 - wave, z: -0.46 };
      break;
    }
    case 'closeout_chop':
    case 'flyby_overshoot': {
      // Choppy braking stance with high contest hand to shooter's eyes
      torsoElevation = 0.84;
      leanForward = technique === 'flyby_overshoot' ? 0.28 : -0.04;
      rightHand = { x: 0.34, y: 1.78, z: 0.18 };
      leftHand = { x: 0.22, y: 1.16, z: -0.40 };
      break;
    }
    case 'skinny_fight_over':
    case 'under_trail':
    case 'screen_hit_recoil': {
      // Skinny sideways twist to squeeze past screen; recoil lean on screen contact
      const isHit = technique === 'screen_hit_recoil';
      torsoElevation = isHit ? 0.84 : 0.82;
      leanForward = isHit ? -0.18 : 0.20;
      torsoTwist = isHit ? 0.42 : 0.62;
      leanSide = isHit ? -0.18 : 0.16;
      rightHand = { x: 0.36, y: 1.24, z: 0.20 };
      leftHand = { x: 0.10, y: 1.06, z: -0.22 };
      break;
    }
    case 'seal_boxout': {
      // Wide low back-to-opponent seal with elbows spread laterally
      torsoElevation = 0.74;
      leanForward = 0.18;
      rightHand = { x: -0.16, y: 0.98, z: 0.50 };
      leftHand = { x: -0.16, y: 0.98, z: -0.50 };
      break;
    }
    case 'standing_contest': {
      // Grounded vertical hand-up contest (jumpZ === 0)
      torsoElevation = 0.94;
      leanForward = 0.02;
      rightHand = { x: 0.30, y: 1.88, z: 0.16 };
      leftHand = { x: 0.24, y: 1.54, z: -0.26 };
      break;
    }
    case 'vertical_block_jump': {
      // True airborne vertical block/contest
      torsoElevation = 0.98;
      leanForward = 0.04;
      rightHand = { x: 0.32, y: 2.16, z: 0.16 };
      leftHand = { x: 0.28, y: 2.02, z: -0.18 };
      ringPulse = 0.75;
      break;
    }
    case 'two_hand_snatch': {
      torsoElevation = 0.96;
      leanForward = 0.08;
      rightHand = { x: 0.30, y: 2.10, z: 0.18 };
      leftHand = { x: 0.30, y: 2.10, z: -0.18 };
      ringPulse = 0.75;
      break;
    }
    case 'one_hand_tip': {
      torsoElevation = 0.98;
      leanForward = 0.04;
      rightHand = { x: 0.24, y: 2.24, z: 0.12 };
      leftHand = { x: 0.14, y: 1.32, z: -0.32 };
      ringPulse = 0.80;
      break;
    }
    case 'aerial_catch':
    case 'catch_reach': {
      torsoElevation = airborne ? 0.94 : 0.86;
      leanForward = 0.12;
      const reachY = clamp(ballZ, 1.05, 1.88);
      rightHand = { x: 0.44, y: reachY, z: 0.16 };
      leftHand = { x: 0.44, y: reachY, z: -0.16 };
      break;
    }
    case 'hustle_dive': {
      torsoElevation = 0.46;
      leanForward = 0.78;
      rightHand = { x: 0.56, y: 0.58, z: 0.18 };
      leftHand = { x: 0.52, y: 0.54, z: -0.18 };
      break;
    }
    case 'fallen_recovery': {
      torsoElevation = 0.40;
      leanForward = -0.68;
      leanSide = 0.35;
      rightHand = { x: 0.18, y: 0.42, z: 0.34 };
      leftHand = { x: -0.18, y: 0.42, z: -0.34 };
      break;
    }
    case 'sprint_cut': {
      const stride = Math.sin(stridePhase);
      const bob = Math.abs(Math.cos(stridePhase)) * 0.055;
      torsoElevation = 0.86 + bob;
      leanForward = clamp(0.16 + speed * 0.03, 0.16, 0.34);
      rightHand = { x: 0.22 + stride * 0.26, y: 1.00 - stride * 0.10, z: 0.30 };
      leftHand = { x: 0.22 - stride * 0.26, y: 1.00 + stride * 0.10, z: -0.30 };
      break;
    }
    case 'jog_relocate': {
      const stride = Math.sin(stridePhase);
      const bob = Math.abs(Math.cos(stridePhase)) * 0.038;
      torsoElevation = 0.90 + bob;
      leanForward = clamp(speed * 0.035, 0.04, 0.16);
      rightHand = { x: 0.18 + stride * 0.16, y: 1.02 - stride * 0.06, z: 0.28 };
      leftHand = { x: 0.18 - stride * 0.16, y: 1.02 + stride * 0.06, z: -0.28 };
      break;
    }
    case 'ready_to_shoot': {
      // Off-ball perimeter shooter ready to catch & fire
      torsoElevation = 0.87;
      leanForward = 0.08;
      rightHand = { x: 0.30, y: 1.14, z: 0.18 };
      leftHand = { x: 0.30, y: 1.14, z: -0.18 };
      break;
    }
    default: {
      if (speed > 0.6) {
        const stride = Math.sin(stridePhase);
        const bob = Math.abs(Math.cos(stridePhase)) * 0.045;
        torsoElevation = 0.90 + bob;
        rightHand = { x: 0.18 + stride * 0.20, y: 1.02 - stride * 0.08, z: 0.30 };
        leftHand = { x: 0.18 - stride * 0.20, y: 1.02 + stride * 0.08, z: -0.30 };
      }
      break;
    }
  }

  // Landing knee-bend shock absorption right after touching down
  if (!airborne && landDecay > 0) {
    torsoElevation = Math.max(0.68, torsoElevation - 0.09 * landDecay);
    leanForward += 0.06 * landDecay;
  }

  // Shooting & passing follow-through hold right after release
  if (releaseDecay > 0 && hist && !isOwner) {
    if (hist.lastReleaseAction === ACTION_IDS.JUMP_SHOT) {
      rightHand.y = lerp(rightHand.y, 1.92, releaseDecay * 0.72);
      rightHand.x = lerp(rightHand.x, 0.34, releaseDecay * 0.72);
    } else if (hist.lastReleaseAction === ACTION_IDS.PASS) {
      rightHand.x = lerp(rightHand.x, 0.48, releaseDecay * 0.65);
      leftHand.x = lerp(leftHand.x, 0.44, releaseDecay * 0.65);
    }
  }

  // Physical contact micro-jolt feedback (excluding screen-recoil which already encodes it)
  if (contact && technique !== 'screen_hit_recoil' && technique !== 'wide_wall_screen') {
    const jolt = Math.sin(clockSec * 24.0 + slot * 2.1) * 0.03;
    leanSide += jolt;
  }

  // Default ballControl descriptor for held / shot / pass / dunk / rebound states
  if (!ballControl) {
    if (!isOwner) {
      ballControl = { mode: 'none', bounce01: 0, dribbleHandBlend: 1, dribbleFreq: 0 };
    } else if (
      technique === 'one_hand_tomahawk' ||
      technique === 'windmill_fastbreak' ||
      technique === 'finger_roll' ||
      technique === 'floater_runner' ||
      technique === 'euro_step_layup' ||
      technique === 'acrobatic_contact_layup' ||
      technique === 'reverse_layup' ||
      technique === 'outlet_baseball_pass' ||
      technique === 'behind_the_back_pass' ||
      technique === 'no_look_pass' ||
      technique === 'pocket_pass'
    ) {
      ballControl = { mode: 'right_hand', bounce01: 1, dribbleHandBlend: 1, dribbleFreq: 0 };
    } else if (
      (context.isDribble || (!airborne && speed > 1.05)) &&
      !gathered &&
      phase !== 6 &&
      action !== ACTION_IDS.JUMP_SHOT &&
      action !== ACTION_IDS.LAYUP &&
      action !== ACTION_IDS.DUNK &&
      action !== ACTION_IDS.PASS &&
      action !== ACTION_IDS.REBOUND &&
      action !== ACTION_IDS.DIVE &&
      action !== ACTION_IDS.FALL
    ) {
      const drib = context.tracker
        ? context.tracker.advanceDribble(slot, technique, speed, clockSec)
        : { dribblePhase: clockSec * 1.9 + slot * 0.3, dribbleFreq: 1.9, dribbleHandBlend: dribbleHand, hangBias: 0.22, apexHeight: 0.90 };
      const wave = evaluateDribbleWave(drib.dribblePhase, drib.hangBias);
      const handY = lerp(0.58, drib.apexHeight + 0.14, wave.handFollow01);
      if (drib.dribbleHandBlend >= 0) {
        rightHand.x = Math.max(rightHand.x, 0.34);
        rightHand.y = handY;
      } else {
        leftHand.x = Math.max(leftHand.x, 0.34);
        leftHand.y = handY;
      }
      ballControl = {
        mode: 'dribble',
        bounce01: wave.bounce01,
        dribbleHandBlend: drib.dribbleHandBlend,
        dribbleFreq: drib.dribbleFreq,
      };
    } else {
      // Ensure two-hand held postures cup the ball cleanly in front of the torso (zero chest clipping)
      if (technique !== 'behind_the_back_pass') {
        rightHand.x = Math.max(rightHand.x, 0.30);
        leftHand.x = Math.max(leftHand.x, 0.30);
      }
      ballControl = { mode: 'two_hand', bounce01: 1, dribbleHandBlend: 1, dribbleFreq: 0 };
    }
  }

  // World-space Ball Reach IK for rebounding, catching, and rim contests/blocks
  if (Number.isFinite(context.ballX) && Number.isFinite(context.ballY)) {
    const isTwoHandReach =
      technique === 'two_hand_snatch' ||
      technique === 'aerial_catch' ||
      technique === 'catch_reach';
    const isBlockReach =
      technique === 'vertical_block_jump' ||
      technique === 'chase_down_block' ||
      technique === 'standing_contest';

    if ((isTwoHandReach || isBlockReach) && !isOwner) {
      const dxB = context.ballX - x;
      const dyB = context.ballY - y;
      const dist2d = Math.hypot(dxB, dyB);
      const maxReachRange = isTwoHandReach ? 2.40 : 1.90;
      if (dist2d < maxReachRange) {
        // Transform Sim (dxB, dyB) into player-local (+X forward, +Z right)
        const locX = dxB * cosF + dyB * sinF;
        const locZ = dxB * sinF - dyB * cosF;
        const locY = ballZ - jumpZ;
        if (locX > -0.20) {
          const shY = torsoElevation + 0.28;
          let rx = locX;
          let ry = locY - shY;
          let rz = locZ;
          const rLen = Math.hypot(rx, ry, rz);
          const armMax = 0.72;
          if (rLen > armMax) {
            const sc = armMax / rLen;
            rx *= sc;
            ry *= sc;
            rz *= sc;
          }
          const tx = clamp(rx, 0.14, 0.68);
          const ty = clamp(shY + ry, 0.78, 2.38);
          const tz = clamp(rz, -0.52, 0.52);
          const w = isTwoHandReach ? 0.80 : 0.62;
          if (isTwoHandReach) {
            rightHand.x = lerp(rightHand.x, tx, w);
            rightHand.y = lerp(rightHand.y, ty, w);
            rightHand.z = lerp(rightHand.z, clamp(tz + BALL_RADIUS + 0.015, -0.45, 0.56), w);
            leftHand.x = lerp(leftHand.x, tx, w);
            leftHand.y = lerp(leftHand.y, ty, w);
            leftHand.z = lerp(leftHand.z, clamp(tz - BALL_RADIUS - 0.015, -0.56, 0.45), w);
          } else {
            // Reach blocking hand toward shot trajectory
            rightHand.x = lerp(rightHand.x, tx, w);
            rightHand.y = lerp(rightHand.y, Math.max(ty, rightHand.y), w);
            rightHand.z = lerp(rightHand.z, clamp(tz + 0.10, -0.35, 0.52), w);
          }
        }
      }
    }
  }

  return {
    slot,
    x,
    y,
    z: jumpZ,
    facing,
    speed,
    action,
    technique,
    isOwner,
    airborne,
    plantedScreen,
    contact,
    gathered,
    torsoElevation,
    leanForward,
    leanSide,
    torsoTwist,
    stridePhase,
    rightHand,
    leftHand,
    ballControl,
    ringPulse,
  };
}

function makeJerseyTexture(THREE, jerseyNum, primaryHex, accentHex, textHex) {
  const canvas = document.createElement('canvas');
  canvas.width = 256;
  canvas.height = 256;
  const ctx = canvas.getContext('2d');
  ctx.fillStyle = primaryHex;
  ctx.fillRect(0, 0, 256, 256);

  // Symmetric side accent stripes: right side split across u=0/1 seam (0..11 & 245..256),
  // left side centered at u=0.5 (117..139), plus collar trim at top.
  ctx.fillStyle = accentHex;
  ctx.fillRect(0, 0, 11, 256);
  ctx.fillRect(245, 0, 11, 256);
  ctx.fillRect(117, 0, 22, 256);
  ctx.fillRect(0, 0, 256, 18);

  // Crisp jersey number on front (u=0.25 -> x=64) & back (u=0.75 -> x=192)
  ctx.fillStyle = textHex;
  ctx.font = '900 92px system-ui, -apple-system, sans-serif';
  ctx.textAlign = 'center';
  ctx.textBaseline = 'middle';
  const label = String(jerseyNum ?? '');
  ctx.fillText(label, 64, 134);
  ctx.fillText(label, 192, 134);

  const tex = new THREE.CanvasTexture(canvas);
  tex.colorSpace = THREE.SRGBColorSpace;
  tex.needsUpdate = true;
  return tex;
}

/**
 * Route 1 Upgraded PlayerRig: Anatomical StylizedJerseyRig (M12)
 * Wide-shoulder oval athletic jersey torso (clear front/back vs skinny side profile) +
 * minimal head + articulated shoulder-to-hand arm segments + directional ground ring +
 * planted screen shield arc + dt-independent pose blending.
 */
export class StylizedJerseyRig {
  constructor(THREE, { primary = '#1d4ed8', accent = '#93c5fd', text = '#ffffff', jersey = '0', slotPos = 2 } = {}) {
    this.THREE = THREE;
    this.root = new THREE.Group();
    this.bodyPivot = new THREE.Group();
    this.bodyPivot.rotation.order = 'ZXY';
    this.root.add(this.bodyPivot);

    const prof = SLOT_BODY_PROFILE[slotPos % 5] || SLOT_BODY_PROFILE[2];
    this.heightScale = prof.heightScale;
    this.widthScale = prof.widthScale;

    // Anisotropic elliptical ground ring aligned with PhysicalProfile chest-to-back vs shoulder width
    const ringGeo = new THREE.RingGeometry(0.27, 0.35, 28);
    ringGeo.rotateX(-Math.PI / 2);
    this.ringMat = new THREE.MeshBasicMaterial({
      color: primary,
      transparent: true,
      opacity: 0.72,
      side: THREE.DoubleSide,
    });
    this.ring = new THREE.Mesh(ringGeo, this.ringMat);
    this.ring.position.y = 0.015;
    this.ringBaseScaleX = 0.78 * this.widthScale;
    this.ringBaseScaleZ = 1.04 * this.widthScale;
    this.ring.scale.set(this.ringBaseScaleX, 1, this.ringBaseScaleZ);
    this.root.add(this.ring);

    // Planted screen wide-wall ground shield arc (visible only when public_flags & 0x02 is active)
    const shieldGeo = new THREE.RingGeometry(0.46, 0.56, 20, 1, -Math.PI * 0.42, Math.PI * 0.84);
    shieldGeo.rotateX(-Math.PI / 2);
    this.shieldMat = new THREE.MeshBasicMaterial({
      color: 0xfacc15,
      transparent: true,
      opacity: 0.85,
      side: THREE.DoubleSide,
    });
    this.screenShield = new THREE.Mesh(shieldGeo, this.shieldMat);
    this.screenShield.position.y = 0.022;
    this.screenShield.visible = false;
    this.root.add(this.screenShield);

    const arrowShape = new THREE.Shape();
    arrowShape.moveTo(0.56, 0);
    arrowShape.lineTo(0.38, 0.13);
    arrowShape.lineTo(0.38, -0.13);
    arrowShape.closePath();
    const arrowGeo = new THREE.ShapeGeometry(arrowShape);
    arrowGeo.rotateX(-Math.PI / 2);
    this.arrowMat = new THREE.MeshBasicMaterial({ color: accent, side: THREE.DoubleSide });
    this.arrow = new THREE.Mesh(arrowGeo, this.arrowMat);
    this.arrow.position.y = 0.018;
    this.root.add(this.arrow);

    this.jerseyTex = makeJerseyTexture(THREE, jersey, primary, accent, text);
    // Anisotropic oval torso: thinner chest-to-back (+X: 0.74x), wider shoulder-to-shoulder (±Z: 1.26x)
    const torsoGeo = new THREE.CylinderGeometry(0.24, 0.18, 0.74, 20, 1, false);
    this.torsoMat = new THREE.MeshStandardMaterial({
      map: this.jerseyTex,
      roughness: 0.55,
      metalness: 0.05,
    });
    this.torso = new THREE.Mesh(torsoGeo, this.torsoMat);
    this.torso.castShadow = true;
    this.torso.position.y = 0.37 * this.heightScale;
    this.torso.scale.set(0.74 * this.widthScale, this.heightScale, 1.26 * this.widthScale);
    this.bodyPivot.add(this.torso);

    const headGeo = new THREE.SphereGeometry(0.142, 18, 14);
    this.headMat = new THREE.MeshStandardMaterial({
      color: '#e6c2a5',
      roughness: 0.62,
      metalness: 0.02,
    });
    this.head = new THREE.Mesh(headGeo, this.headMat);
    this.head.castShadow = true;
    this.head.position.y = 0.89 * this.heightScale;
    this.bodyPivot.add(this.head);

    const bandGeo = new THREE.TorusGeometry(0.14, 0.018, 8, 20);
    bandGeo.rotateX(Math.PI / 2);
    this.bandMat = new THREE.MeshStandardMaterial({ color: accent, roughness: 0.4 });
    this.headband = new THREE.Mesh(bandGeo, this.bandMat);
    this.headband.position.y = 0.94 * this.heightScale;
    this.bodyPivot.add(this.headband);

    const handGeo = new THREE.SphereGeometry(0.068, 12, 10);
    this.handMat = new THREE.MeshStandardMaterial({
      color: '#e6c2a5',
      roughness: 0.55,
    });
    this.rightHand = new THREE.Mesh(handGeo, this.handMat);
    this.leftHand = new THREE.Mesh(handGeo, this.handMat);
    this.rightHand.castShadow = true;
    this.leftHand.castShadow = true;
    this.bodyPivot.add(this.rightHand);
    this.bodyPivot.add(this.leftHand);

    // 2-bone articulated arms (upper arm + elbow joint + forearm) driven by analytical arm IK
    const upperArmGeo = new THREE.CylinderGeometry(0.046, 0.040, 1.0, 8, 1, false);
    const foreArmGeo = new THREE.CylinderGeometry(0.038, 0.032, 1.0, 8, 1, false);
    const elbowGeo = new THREE.SphereGeometry(0.042, 10, 8);
    this.rightUpperArm = new THREE.Mesh(upperArmGeo, this.handMat);
    this.rightForeArm = new THREE.Mesh(foreArmGeo, this.handMat);
    this.rightElbow = new THREE.Mesh(elbowGeo, this.handMat);
    this.leftUpperArm = new THREE.Mesh(upperArmGeo, this.handMat);
    this.leftForeArm = new THREE.Mesh(foreArmGeo, this.handMat);
    this.leftElbow = new THREE.Mesh(elbowGeo, this.handMat);
    for (const m of [this.rightUpperArm, this.rightForeArm, this.rightElbow, this.leftUpperArm, this.leftForeArm, this.leftElbow]) {
      m.castShadow = true;
      this.bodyPivot.add(m);
    }

    // M14: Articulated athletic legs + sneakers (shorts thigh + skin shin + sneaker) in root space
    const thighGeo = new THREE.CylinderGeometry(0.072, 0.056, 1.0, 8, 1, false);
    const shinGeo = new THREE.CylinderGeometry(0.048, 0.038, 1.0, 8, 1, false);
    const shoeGeo = new THREE.BoxGeometry(0.20, 0.07, 0.095);
    this.shortsMat = new THREE.MeshStandardMaterial({ color: primary, roughness: 0.62, metalness: 0.04 });
    this.shoeMat = new THREE.MeshStandardMaterial({ color: '#f8fafc', roughness: 0.45, metalness: 0.06 });
    this.rightThigh = new THREE.Mesh(thighGeo, this.shortsMat);
    this.rightShin = new THREE.Mesh(shinGeo, this.handMat);
    this.rightShoe = new THREE.Mesh(shoeGeo, this.shoeMat);
    this.leftThigh = new THREE.Mesh(thighGeo, this.shortsMat);
    this.leftShin = new THREE.Mesh(shinGeo, this.handMat);
    this.leftShoe = new THREE.Mesh(shoeGeo, this.shoeMat);
    for (const m of [this.rightThigh, this.rightShin, this.rightShoe, this.leftThigh, this.leftShin, this.leftShoe]) {
      m.castShadow = true;
      this.root.add(m);
    }
    this._vHip = new THREE.Vector3();
    this._vKnee = new THREE.Vector3();
    this._vFoot = new THREE.Vector3();

    this._vShoulder = new THREE.Vector3();
    this._vElbow = new THREE.Vector3();
    this._vHand = new THREE.Vector3();
    this._vPole = new THREE.Vector3();
    this._vDir = new THREE.Vector3();
    this._vUp = new THREE.Vector3(0, 1, 0);
    this._wRight = new THREE.Vector3();
    this._wLeft = new THREE.Vector3();
    this._wTorso = new THREE.Vector3();
    this._wForward = new THREE.Vector3();
    this._worldSockets = {
      right: this._wRight,
      left: this._wLeft,
      torso: this._wTorso,
      forward: this._wForward,
    };
    this._blend = {
      initialized: false,
      torsoElevation: 0.92,
      leanForward: 0,
      leanSide: 0,
      torsoTwist: 0,
      rx: 0.22, ry: 1.02, rz: 0.28,
      lx: 0.20, ly: 1.02, lz: -0.28,
    };

    this._jerseyKey = `${primary}|${accent}|${jersey}`;
  }

  setTeamStyle({ primary, accent, text = '#ffffff', jersey }) {
    const key = `${primary}|${accent}|${jersey}`;
    if (key === this._jerseyKey) return;
    this._jerseyKey = key;
    if (this.jerseyTex) this.jerseyTex.dispose();
    this.jerseyTex = makeJerseyTexture(this.THREE, jersey, primary, accent, text);
    this.torsoMat.map = this.jerseyTex;
    this.torsoMat.needsUpdate = true;
    this.ringMat.color.set(primary);
    this.arrowMat.color.set(accent);
    this.bandMat.color.set(accent);
    if (this.shortsMat) this.shortsMat.color.set(primary);
  }

  _orientCylinder(mesh, pA, pB) {
    this._vDir.subVectors(pB, pA);
    const len = this._vDir.length();
    if (!(len >= 0.025)) {
      mesh.visible = false;
      return;
    }
    mesh.visible = true;
    mesh.position.addVectors(pA, pB).multiplyScalar(0.5);
    mesh.scale.set(1, len, 1);
    this._vDir.multiplyScalar(1 / len);
    mesh.quaternion.setFromUnitVectors(this._vUp, this._vDir);
  }

  _updateArmIK(upperMesh, elbowMesh, foreMesh, shoulderZ, handX, handY, handZ) {
    this._vShoulder.set(0, 0.64 * this.heightScale, shoulderZ * this.widthScale);
    this._vHand.set(handX, handY, handZ);
    const upperLen = 0.32 * this.heightScale;
    const foreLen = 0.30 * this.heightScale;
    const sideSign = shoulderZ >= 0 ? 1 : -1;
    // Smooth anatomical elbow pole: back & outward at waist, smoothly lifting forward overhead
    const overheadT = clamp((handY - 0.65 * this.heightScale) / (0.35 * this.heightScale), 0, 1);
    const overhead = lerp(-0.45, 0.35, overheadT);
    this._vPole.set(overhead, -0.35, sideSign * 0.85);
    solveTwoBoneArmIK(this._vShoulder, this._vHand, upperLen, foreLen, this._vPole, this._vElbow);
    elbowMesh.position.copy(this._vElbow);
    this._orientCylinder(upperMesh, this._vShoulder, this._vElbow);
    this._orientCylinder(foreMesh, this._vElbow, this._vHand);
  }

  _updateLegPair(pose, hipY) {
    const h = this.heightScale;
    const w = this.widthScale;
    const stride = Math.sin(pose.stridePhase || 0);
    const spd01 = clamp((pose.speed || 0) / 4.8, 0, 1);
    const isWideStance =
      pose.technique === 'wide_wall_screen' ||
      pose.technique === 'seal_boxout' ||
      pose.technique === 'mirror_slide' ||
      pose.technique === 'hand_in_face_pressure' ||
      pose.technique === 'closeout_chop';
    const stanceZ = (isWideStance ? 0.21 : 0.125) * w;

    for (let side = -1; side <= 1; side += 2) {
      const isRight = side > 0;
      const thighMesh = isRight ? this.rightThigh : this.leftThigh;
      const shinMesh = isRight ? this.rightShin : this.leftShin;
      const shoeMesh = isRight ? this.rightShoe : this.leftShoe;

      const legSign = isRight ? 1 : -1;
      const swing = stride * legSign;
      let footX = 0;
      let footY = 0.038 + (pose.z || 0);
      let footZ = stanceZ * legSign;
      let kneeBiasX = 0.08;

      if (pose.airborne) {
        // Athletic mid-air leg pose: layup drives right knee up, fadeaway kicks lead leg, dunk tucks knees
        const isLayup = pose.action === ACTION_IDS.LAYUP;
        const isFade = pose.technique === 'fadeaway' || pose.technique === 'stepback_three';
        if (isLayup && isRight) {
          footX = 0.14;
          footY = Math.max(0.18, (pose.z || 0) + 0.28 * h);
          kneeBiasX = 0.26;
        } else if (isFade && !isRight) {
          footX = 0.24;
          footY = Math.max(0.14, (pose.z || 0) + 0.14 * h);
          kneeBiasX = 0.14;
        } else {
          footX = -0.10;
          footY = Math.max(0.12, (pose.z || 0) + 0.18 * h);
          kneeBiasX = 0.20;
        }
      }
      let shoePitch = 0;
      if (pose.airborne) {
        shoePitch = -0.22;
      }
      if (!pose.airborne && spd01 > 0.08) {
        const amp = (isWideStance ? 0.16 : 0.30) * spd01 * h;
        footX = swing * amp;
        // Planted stance shoe stays flat (rotZ=0, y=0.038 > 0.035 half-height); swing shoe lifts & tilts toe-up
        const lift = Math.max(0, swing) * 0.15 * spd01 * h;
        shoePitch = swing > 0 ? clamp(swing * 0.22 * spd01, 0, 0.24) : 0;
        const rotClearance = shoePitch > 0 ? (0.10 * Math.sin(shoePitch) + 0.035 * Math.cos(shoePitch) - 0.035) : 0;
        footY = 0.038 + lift + rotClearance;
        kneeBiasX = 0.14 + Math.max(0, swing) * 0.10;
      } else if (!pose.airborne) {
        footX = isWideStance ? 0.04 * legSign : 0.02 * legSign;
        kneeBiasX = isWideStance ? 0.12 : 0.06;
      }

      this._vHip.set(0, hipY, 0.115 * w * legSign);
      this._vFoot.set(footX, footY, footZ);
      const thighLen = Math.max(0.24, (hipY - (pose.z || 0)) * 0.54);
      const shinLen = Math.max(0.24, (hipY - (pose.z || 0)) * 0.52);
      // Knees always bend forward (+X) and slightly outward
      this._vPole.set(kneeBiasX + 0.45, 0.10, legSign * (isWideStance ? 0.42 : 0.14));
      solveTwoBoneArmIK(this._vHip, this._vFoot, thighLen, shinLen, this._vPole, this._vKnee);

      this._orientCylinder(thighMesh, this._vHip, this._vKnee);
      this._orientCylinder(shinMesh, this._vKnee, this._vFoot);
      shoeMesh.position.set(this._vFoot.x + 0.04, this._vFoot.y, this._vFoot.z);
      shoeMesh.rotation.z = shoePitch;
    }
  }

  /**
   * Extract exact Three.js world-space hand & torso socket positions after update().
   */
  getHandWorldSockets() {
    this.root.updateMatrixWorld(true);
    this.rightHand.getWorldPosition(this._wRight);
    this.leftHand.getWorldPosition(this._wLeft);
    this.torso.getWorldPosition(this._wTorso);
    const f = this.root.rotation.y;
    this._wForward.set(Math.cos(f), 0, -Math.sin(f));
    return this._worldSockets;
  }

  /**
   * Coordinate mapping: Sim (x_m, y_m, z_m) -> Three.js (X = x_m, Y = z_m, Z = -y_m).
   * Facing angle in Sim is CCW from +X in XY plane -> in Three.js Y-up, rotation.y = facing.
   */
  update(pose, dt = 0) {
    this.root.position.set(pose.x, 0, -pose.y);
    this.root.rotation.y = pose.facing;

    const b = this._blend;
    const snap = !b.initialized || dt <= 0 || dt > 0.25;
    const k = snap ? 1.0 : 1 - Math.exp(-16.0 * dt);
    b.initialized = true;
    b.torsoElevation = lerp(b.torsoElevation, pose.torsoElevation, k);
    b.leanForward = lerp(b.leanForward, pose.leanForward, k);
    b.leanSide = lerp(b.leanSide, pose.leanSide, k);
    b.torsoTwist = lerp(b.torsoTwist, pose.torsoTwist || 0, k);
    b.rx = lerp(b.rx, pose.rightHand.x, k);
    b.ry = lerp(b.ry, pose.rightHand.y, k);
    b.rz = lerp(b.rz, pose.rightHand.z, k);
    b.lx = lerp(b.lx, pose.leftHand.x, k);
    b.ly = lerp(b.ly, pose.leftHand.y, k);
    b.lz = lerp(b.lz, pose.leftHand.z, k);

    const baseY = (b.torsoElevation - 0.37) * this.heightScale;
    this.bodyPivot.position.y = baseY + pose.z;
    this.bodyPivot.rotation.set(b.leanSide, b.torsoTwist, -b.leanForward);

    const rLocalY = b.ry - baseY;
    const lLocalY = b.ly - baseY;
    this.rightHand.position.set(b.rx, rLocalY, b.rz);
    this.leftHand.position.set(b.lx, lLocalY, b.lz);

    this._updateArmIK(this.rightUpperArm, this.rightElbow, this.rightForeArm, 0.28, b.rx, rLocalY, b.rz);
    this._updateArmIK(this.leftUpperArm, this.leftElbow, this.leftForeArm, -0.28, b.lx, lLocalY, b.lz);
    this._updateLegPair(pose, baseY + pose.z + 0.04 * this.heightScale);

    const scale = pose.isOwner ? 1.14 : 1.0 + pose.ringPulse * 0.10;
    this.ring.scale.set(this.ringBaseScaleX * scale, 1, this.ringBaseScaleZ * scale);
    this.ringMat.opacity = pose.isOwner ? 0.95 : 0.65;
    this.screenShield.visible = Boolean(pose.plantedScreen);
  }

  dispose() {
    if (this.jerseyTex) this.jerseyTex.dispose();
    const geos = new Set();
    const mats = new Set();
    this.root.traverse((obj) => {
      if (obj.geometry) geos.add(obj.geometry);
      if (obj.material) {
        if (Array.isArray(obj.material)) {
          for (const m of obj.material) mats.add(m);
        } else {
          mats.add(obj.material);
        }
      }
    });
    for (const g of geos) g.dispose();
    for (const m of mats) m.dispose();
  }
}
