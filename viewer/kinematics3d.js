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
      dribbleHand: 1, // +1 right, -1 left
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
  updateSlot(slot, p0, p1, alpha, clockSec) {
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

      // Detect crisp lateral direction reversal (crossover / euro step signature)
      if (Math.abs(latV) > 1.15 && Math.abs(s.prevLatV) > 0.85 && latV * s.prevLatV < 0) {
        s.latFlipCount = Math.min(3, s.latFlipCount + 1);
        s.latFlipDecaySec = clockSec;
        s.dribbleHand = latV >= 0 ? -1 : 1;
      } else if (clockSec - s.latFlipDecaySec > 0.55) {
        s.latFlipCount = 0;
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

    return {
      airborneSec: airborne0 && s.airborneStartSec >= 0 ? Math.max(0, clockSec - s.airborneStartSec) : -1,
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
      if (distRim < 4.5 && (latFlipCount >= 1 || Math.abs(latV) > 1.65)) return 'euro_step';
      if (latFlipCount >= 1 || Math.abs(latV) > 1.45) return 'crossover';
      if (velTowardRim < -1.1) return 'step_back_gather';
      return 'speed_burst_drive';
    }
    case ACTION_IDS.DRIBBLE: {
      if (gathered) return 'triple_threat_jab';
      if (contact) return 'protect_dribble';
      if (latFlipCount >= 1 || Math.abs(latV) > 1.35) return 'crossover';
      if (velTowardRim < -1.0) return 'step_back_gather';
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
      return 'sprint_cut';
    }
    case ACTION_IDS.JOG: {
      return 'jog_relocate';
    }
    default: {
      if (isOwner && gathered) return 'triple_threat_jab';
      if (isOwner) return 'hesitation_dribble';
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

  const hist = context.tracker ? context.tracker.updateSlot(slot, p0, next, t, clockSec) : null;
  const airborneSec = hist ? hist.airborneSec : -1;
  const landDecay = hist ? hist.landDecay : 0;
  const releaseDecay = hist ? hist.releaseDecay : 0;
  const dribbleHand = hist ? hist.dribbleHand : 1;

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

    // --- Dribbling & Driving (7 Micro-Techniques) ---
    case 'crossover': {
      const handY = clamp(ballZ + 0.12, 0.54, 1.08);
      const cutSign = latV >= 0 ? -1 : 1;
      torsoElevation = 0.77;
      leanForward = 0.24;
      leanSide = cutSign * 0.24;
      torsoTwist = cutSign * 0.30;
      rightHand = { x: 0.36, y: handY, z: 0.08 * cutSign };
      leftHand = { x: 0.30, y: 1.02, z: -0.34 * cutSign };
      ringPulse = 0.55;
      break;
    }
    case 'euro_step': {
      const sway = latV >= 0 ? -1 : 1;
      torsoElevation = 0.80;
      leanForward = 0.22;
      leanSide = sway * 0.28;
      torsoTwist = sway * 0.36;
      rightHand = { x: 0.30, y: 1.22, z: 0.24 * sway };
      leftHand = { x: 0.26, y: 1.18, z: 0.02 * sway };
      ringPulse = 0.65;
      break;
    }
    case 'spin_move': {
      torsoElevation = 0.82;
      leanForward = 0.18;
      torsoTwist = Math.sin(clockSec * 18.0) * 0.85;
      rightHand = { x: 0.24, y: 1.04, z: 0.22 };
      leftHand = { x: 0.20, y: 1.06, z: -0.22 };
      ringPulse = 0.65;
      break;
    }
    case 'step_back_gather': {
      torsoElevation = 0.82;
      leanForward = -0.14;
      rightHand = { x: 0.26, y: 1.26, z: 0.16 };
      leftHand = { x: 0.26, y: 1.22, z: -0.16 };
      ringPulse = 0.60;
      break;
    }
    case 'triple_threat_jab': {
      const jab = Math.sin(clockSec * 6.5 + slot) * 0.06;
      torsoElevation = 0.81;
      leanForward = 0.16;
      torsoTwist = jab * 2.5;
      rightHand = { x: 0.30, y: 1.08 + jab, z: 0.18 };
      leftHand = { x: 0.28, y: 1.06 - jab, z: -0.16 };
      ringPulse = 0.45;
      break;
    }
    case 'protect_dribble': {
      const handY = clamp(ballZ + 0.12, 0.56, 1.08);
      torsoElevation = 0.80;
      leanForward = 0.18;
      torsoTwist = 0.42;
      rightHand = { x: 0.14, y: handY, z: 0.34 };
      leftHand = { x: 0.36, y: 1.12, z: -0.36 }; // Off-arm shield
      ringPulse = 0.50;
      break;
    }
    case 'speed_burst_drive': {
      const handY = clamp(ballZ + 0.12, 0.54, 1.12);
      torsoElevation = 0.78;
      leanForward = 0.30;
      torsoTwist = dribbleHand * 0.16;
      if (dribbleHand >= 0) {
        rightHand = { x: 0.38, y: handY, z: 0.30 };
        leftHand = { x: 0.28, y: 1.06, z: -0.38 };
      } else {
        leftHand = { x: 0.38, y: handY, z: -0.30 };
        rightHand = { x: 0.28, y: 1.06, z: 0.38 };
      }
      ringPulse = 0.55;
      break;
    }
    case 'hesitation_dribble': {
      const handY = clamp(ballZ + 0.12, 0.58, 1.16);
      torsoElevation = 0.86;
      leanForward = 0.10;
      if (dribbleHand >= 0) {
        rightHand = { x: 0.32, y: handY, z: 0.28 };
        leftHand = { x: 0.24, y: 1.04, z: -0.32 };
      } else {
        leftHand = { x: 0.32, y: handY, z: -0.28 };
        rightHand = { x: 0.24, y: 1.04, z: 0.32 };
      }
      ringPulse = 0.45;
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
      const freq = 6.2 + speed * 1.15;
      const stride = Math.sin(clockSec * freq + slot * 1.7);
      const bob = Math.abs(Math.cos(clockSec * freq + slot * 1.7)) * 0.06;
      torsoElevation = 0.86 + bob;
      leanForward = clamp(0.16 + speed * 0.03, 0.16, 0.34);
      rightHand = { x: 0.22 + stride * 0.26, y: 1.00 - stride * 0.10, z: 0.30 };
      leftHand = { x: 0.22 - stride * 0.26, y: 1.00 + stride * 0.10, z: -0.30 };
      break;
    }
    case 'jog_relocate': {
      const freq = 4.6 + speed * 0.9;
      const stride = Math.sin(clockSec * freq + slot * 1.7);
      const bob = Math.abs(Math.cos(clockSec * freq + slot * 1.7)) * 0.04;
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
        const stride = Math.sin(clockSec * (4.5 + speed * 1.1) + slot * 1.7);
        const bob = Math.abs(Math.cos(clockSec * (4.5 + speed * 1.1) + slot * 1.7)) * 0.05;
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

  // Subtle shooting follow-through wrist hold right after release
  if (releaseDecay > 0 && hist && hist.lastReleaseAction === ACTION_IDS.JUMP_SHOT && !isOwner) {
    rightHand.y = lerp(rightHand.y, 1.90, releaseDecay * 0.7);
    rightHand.x = lerp(rightHand.x, 0.32, releaseDecay * 0.7);
  }

  // Physical contact micro-jolt feedback (excluding screen-recoil which already encodes it)
  if (contact && technique !== 'screen_hit_recoil' && technique !== 'wide_wall_screen') {
    const jolt = Math.sin(clockSec * 24.0 + slot * 2.1) * 0.03;
    leanSide += jolt;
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
    rightHand,
    leftHand,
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

    const ringGeo = new THREE.RingGeometry(0.32, 0.42, 28);
    ringGeo.rotateX(-Math.PI / 2);
    this.ringMat = new THREE.MeshBasicMaterial({
      color: primary,
      transparent: true,
      opacity: 0.72,
      side: THREE.DoubleSide,
    });
    this.ring = new THREE.Mesh(ringGeo, this.ringMat);
    this.ring.position.y = 0.015;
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

    // Lightweight shoulder-to-hand arm connectors so crossovers, passes, closeouts, and screens read clearly
    const armGeo = new THREE.CylinderGeometry(0.044, 0.036, 1.0, 8, 1, false);
    this.rightArm = new THREE.Mesh(armGeo, this.handMat);
    this.leftArm = new THREE.Mesh(armGeo, this.handMat);
    this.rightArm.castShadow = true;
    this.leftArm.castShadow = true;
    this.bodyPivot.add(this.rightArm);
    this.bodyPivot.add(this.leftArm);

    this._vShoulder = new THREE.Vector3();
    this._vHand = new THREE.Vector3();
    this._vDir = new THREE.Vector3();
    this._vUp = new THREE.Vector3(0, 1, 0);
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
  }

  _updateArmSegment(armMesh, shoulderZ, handX, handY, handZ) {
    this._vShoulder.set(0, 0.64 * this.heightScale, shoulderZ * this.widthScale);
    this._vHand.set(handX, handY, handZ);
    this._vDir.subVectors(this._vHand, this._vShoulder);
    const len = this._vDir.length();
    if (!(len >= 0.04)) {
      armMesh.visible = false;
      return;
    }
    armMesh.visible = true;
    armMesh.position.addVectors(this._vShoulder, this._vHand).multiplyScalar(0.5);
    armMesh.scale.set(1, len, 1);
    this._vDir.multiplyScalar(1 / len);
    armMesh.quaternion.setFromUnitVectors(this._vUp, this._vDir);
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

    this._updateArmSegment(this.rightArm, 0.28, b.rx, rLocalY, b.rz);
    this._updateArmSegment(this.leftArm, -0.28, b.lx, lLocalY, b.lz);

    const scale = pose.isOwner ? 1.16 : 1.0 + pose.ringPulse * 0.12;
    this.ring.scale.set(scale, 1, scale);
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
