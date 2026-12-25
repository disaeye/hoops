const SHOT_FLIGHT = 3;
const DEAD = 5;
const DRIBBLE = 1;
const CONTACT_FLAGS = 0x0f;
const MAX_BALL_STEP_MM = 3600;
const MAX_PLAYER_STEP_M = 2.0;
const TICK_DT = 0.1;
const METERS_PER_TICK_SQUARED = 9.81 * TICK_DT ** 2;

const lerp = (a, b, t) => a + (b - a) * t;
const boundedAlpha = (t) => Math.min(1, Math.max(0, t));

function lerpAngle(angA, angB, t) {
  let diff = angB - angA;
  while (diff > Math.PI) diff -= Math.PI * 2;
  while (diff < -Math.PI) diff += Math.PI * 2;
  return angA + diff * t;
}

function cubicHermite(p0, p1, m0, m1, t) {
  const t2 = t * t;
  const t3 = t2 * t;
  return (2 * t3 - 3 * t2 + 1) * p0
    + (t3 - 2 * t2 + t) * m0
    + (-2 * t3 + 3 * t2) * p1
    + (t3 - t2) * m1;
}

function cubicHermiteDeriv(p0, p1, m0, m1, t) {
  const t2 = t * t;
  return (6 * t2 - 6 * t) * p0
    + (3 * t2 - 4 * t + 1) * m0
    + (-6 * t2 + 6 * t) * p1
    + (3 * t2 - 2 * t) * m1;
}

function catmullRom(p0, p1, p2, p3, t) {
  const t2 = t * t;
  const t3 = t2 * t;
  return 0.5 * (
    (2 * p1)
    + (-p0 + p2) * t
    + (2 * p0 - 5 * p1 + 4 * p2 - p3) * t2
    + (-p0 + 3 * p1 - 3 * p2 + p3) * t3
  );
}

function clampVec2(x, y, maxLen) {
  const len = Math.hypot(x, y);
  if (len <= maxLen || len < 1e-6) return [x, y];
  const s = maxLen / len;
  return [x * s, y * s];
}

// Monotonic-safe tangent for 1D Z height (preserves dribble apex & floor bounce without overshoot)
function monotonicSlope(prevVal, curVal, nextVal) {
  const d0 = curVal - prevVal;
  const d1 = nextVal - curVal;
  if (d0 * d1 <= 0) return 0;
  return (2 * d0 * d1) / (d0 + d1);
}

function samePlayerSegment(f1, f2, slot, rosterIdx) {
  if (!f1 || !f2 || f2.tick !== f1.tick + 1 || f1.quarter !== f2.quarter) return false;
  if (f1.game_phase !== f2.game_phase) return false;
  const p1 = f1.players?.[slot];
  const p2 = f2.players?.[slot];
  if (!p1 || !p2 || p1.roster_idx !== rosterIdx || p2.roster_idx !== rosterIdx) return false;
  return Math.hypot(p2.x_mm - p1.x_mm, p2.y_mm - p1.y_mm) / 1000 <= MAX_PLAYER_STEP_M;
}

/**
 * C¹ Cubic Hermite Spline player interpolation across consecutive 10Hz ticks using
 * actual engine (x, y) and (vx_dm_s, vy_dm_s), with velocity clamping, anti-overshoot
 * safeguards, and >2.0m discontinuity protection. Falls back to Catmull-Rom when
 * velocity fields are absent in synthetic fixtures.
 */
export function samplePlayerMotion(history, fA, fB, fNext, slot, alpha) {
  const pA = fA?.players?.[slot];
  if (!pA || pA.roster_idx === 0xff) return null;
  const t = fA === fB ? 0 : boundedAlpha(alpha);
  const ax = pA.x_mm / 1000;
  const ay = pA.y_mm / 1000;
  const angA = (pA.facing_bin / 256) * Math.PI * 2;

  if (!samePlayerSegment(fA, fB, slot, pA.roster_idx)) {
    const vx0 = Number.isFinite(pA.vx_dm_s) ? pA.vx_dm_s / 10 : 0;
    const vy0 = Number.isFinite(pA.vy_dm_s) ? pA.vy_dm_s / 10 : 0;
    return { xm: ax, ym: ay, ang: angA, vx: vx0, vy: vy0, speedMps: Math.hypot(vx0, vy0), cutIntensity: 0 };
  }

  const pB = fB.players[slot];
  const bx = pB.x_mm / 1000;
  const by = pB.y_mm / 1000;
  const angB = (pB.facing_bin / 256) * Math.PI * 2;
  const ang = lerpAngle(angA, angB, t);

  const fPrev = history?.length >= 2 ? history[history.length - 2] : null;
  const hasPrev = samePlayerSegment(fPrev, fA, slot, pA.roster_idx);
  const hasNext = samePlayerSegment(fB, fNext, slot, pA.roster_idx);

  const segLen = Math.hypot(bx - ax, by - ay);
  const inContact = ((pA.public_flags | pB.public_flags) & 0x40) !== 0;
  const hasVel = Number.isFinite(pA.vx_dm_s) && Number.isFinite(pA.vy_dm_s)
    && Number.isFinite(pB.vx_dm_s) && Number.isFinite(pB.vy_dm_s);

  let rawX;
  let rawY;
  let vx;
  let vy;

  if (inContact) {
    rawX = lerp(ax, bx, t);
    rawY = lerp(ay, by, t);
    vx = (bx - ax) / TICK_DT;
    vy = (by - ay) / TICK_DT;
  } else if (hasVel) {
    // Engine velocity is in dm/s -> m/tick = dm_s / 100
    const maxTan = Math.min(1.4, Math.max(segLen * 1.65, 0.22));
    const [m0x, m0y] = clampVec2(pA.vx_dm_s / 100, pA.vy_dm_s / 100, maxTan);
    const [m1x, m1y] = clampVec2(pB.vx_dm_s / 100, pB.vy_dm_s / 100, maxTan);
    rawX = cubicHermite(ax, bx, m0x, m1x, t);
    rawY = cubicHermite(ay, by, m0y, m1y, t);
    vx = cubicHermiteDeriv(ax, bx, m0x, m1x, t) / TICK_DT;
    vy = cubicHermiteDeriv(ay, by, m0y, m1y, t) / TICK_DT;
  } else {
    const p0x = hasPrev ? fPrev.players[slot].x_mm / 1000 : ax - (bx - ax);
    const p0y = hasPrev ? fPrev.players[slot].y_mm / 1000 : ay - (by - ay);
    const p3x = hasNext ? fNext.players[slot].x_mm / 1000 : bx + (bx - ax);
    const p3y = hasNext ? fNext.players[slot].y_mm / 1000 : by + (by - ay);
    rawX = catmullRom(p0x, ax, bx, p3x, t);
    rawY = catmullRom(p0y, ay, by, p3y, t);
    vx = (bx - ax) / TICK_DT;
    vy = (by - ay) / TICK_DT;
  }

  // Anti-overshoot bounding safeguard
  const pad = Math.min(0.24, segLen * 0.32 + 0.025);
  const xm = Math.max(Math.min(ax, bx) - pad, Math.min(Math.max(ax, bx) + pad, rawX));
  const ym = Math.max(Math.min(ay, by) - pad, Math.min(Math.max(ay, by) + pad, rawY));
  const speedMps = Math.hypot(vx, vy);

  let cutIntensity = 0;
  if (hasPrev) {
    const p0 = fPrev.players[slot];
    const prevVx = Number.isFinite(p0.vx_dm_s) ? p0.vx_dm_s / 10 : (ax - p0.x_mm / 1000) / TICK_DT;
    const prevVy = Number.isFinite(p0.vy_dm_s) ? p0.vy_dm_s / 10 : (ay - p0.y_mm / 1000) / TICK_DT;
    const prevSpd = Math.hypot(prevVx, prevVy);
    if (prevSpd > 2.4) {
      const dv = Math.hypot(vx - prevVx, vy - prevVy);
      if (dv > 2.2) cutIntensity = Math.min(1, (dv - 2.2) / 3.8);
    }
  }

  return { xm, ym, ang, vx, vy, speedMps, cutIntensity };
}

export function sameBallRun(a, b) {
  if (!a || !b || b.tick !== a.tick + 1 || a.quarter !== b.quarter) return false;
  if (a.game_phase !== b.game_phase || a.ball_state !== b.ball_state || a.ball_state === DEAD) return false;
  if (a.ball_owner_slot !== b.ball_owner_slot || a.possession_side !== b.possession_side) return false;
  if (a.ball_owner_slot >= 0 && roster(a, a.ball_owner_slot) !== roster(b, a.ball_owner_slot)) return false;
  return Math.hypot(b.ball_x_mm - a.ball_x_mm, b.ball_y_mm - a.ball_y_mm) <= MAX_BALL_STEP_MM;
}

function roster(frame, slot) {
  return frame.players[slot]?.roster_idx;
}

export function newBallContact(a, b) {
  return Boolean((b.ball_flags & ~a.ball_flags) & CONTACT_FLAGS);
}

/**
 * Sample ball (x, y, z) at fractional tick alpha in [0, 1].
 * When optional prevFrame/nextFrame are supplied, applies C¹ Cubic Hermite
 * continuity for flight XY and monotonic-safe Hermite Z (preserving dribble
 * bounce rhythm and pass/rebound arcs without floor penetration or overshoot).
 */
export function sampleBall(a, b, alpha, prevFrame = null, nextFrame = null) {
  const t = sameBallRun(a, b) && !newBallContact(a, b) ? boundedAlpha(alpha) : 0;
  const ax = a.ball_x_mm / 1000;
  const ay = a.ball_y_mm / 1000;
  const az = a.ball_z_mm / 1000;
  if (t === 0 || !b) {
    return { x: ax, y: ay, z: Math.max(0, az), state: a.ball_state };
  }

  const bx = b.ball_x_mm / 1000;
  const by = b.ball_y_mm / 1000;
  const bz = b.ball_z_mm / 1000;

  const hasPrev = Boolean(prevFrame) && sameBallRun(prevFrame, a) && !newBallContact(prevFrame, a);
  const hasNext = Boolean(nextFrame) && sameBallRun(b, nextFrame) && !newBallContact(b, nextFrame);

  let x = lerp(ax, bx, t);
  let y = lerp(ay, by, t);
  if (a.ball_state !== DRIBBLE && (hasPrev || hasNext)) {
    const p0x = hasPrev ? prevFrame.ball_x_mm / 1000 : ax - (bx - ax);
    const p0y = hasPrev ? prevFrame.ball_y_mm / 1000 : ay - (by - ay);
    const p3x = hasNext ? nextFrame.ball_x_mm / 1000 : bx + (bx - ax);
    const p3y = hasNext ? nextFrame.ball_y_mm / 1000 : by + (by - ay);
    const m0x = 0.5 * (bx - p0x);
    const m0y = 0.5 * (by - p0y);
    const m1x = 0.5 * (p3x - ax);
    const m1y = 0.5 * (p3y - ay);
    const segLen = Math.hypot(bx - ax, by - ay);
    const pad = Math.min(0.20, segLen * 0.22 + 0.02);
    const hx = cubicHermite(ax, bx, m0x, m1x, t);
    const hy = cubicHermite(ay, by, m0y, m1y, t);
    x = Math.max(Math.min(ax, bx) - pad, Math.min(Math.max(ax, bx) + pad, hx));
    y = Math.max(Math.min(ay, by) - pad, Math.min(Math.max(ay, by) + pad, hy));
  }

  let z = lerp(az, bz, t);
  // Constant-gravity parabolic reconstruction within unobstructed shot flight
  if (a.ball_state === SHOT_FLIGHT && a.ball_z_mm > 300 && b.ball_z_mm > 300
    && !((a.ball_flags | b.ball_flags) & CONTACT_FLAGS)) {
    z += 0.5 * METERS_PER_TICK_SQUARED * t * (1 - t);
  } else if (hasPrev || hasNext) {
    // Monotonic-safe C¹ Hermite Z for fluid dribble bounce, pass arcs, and rebounds
    const zPrev = hasPrev ? prevFrame.ball_z_mm / 1000 : az - (bz - az);
    const zNext = hasNext ? nextFrame.ball_z_mm / 1000 : bz + (bz - az);
    const mz0 = hasPrev ? monotonicSlope(zPrev, az, bz) : (bz - az);
    const mz1 = hasNext ? monotonicSlope(az, bz, zNext) : (bz - az);
    z = cubicHermite(az, bz, mz0, mz1, t);
  }

  return { x, y, z: Math.max(0, z), state: a.ball_state };
}

export function ballTrailFor(history, current, next, alpha, frameNext = null) {
  if (![2, 3, 4].includes(current.ball_state)) return [];
  const prev = history.length >= 2 ? history[history.length - 2] : null;
  const points = [sampleBall(current, next, alpha, prev, frameNext)];
  let later = current;
  for (let i = history.length - 2; i >= Math.max(0, history.length - 8); i -= 1) {
    const earlier = history[i];
    if (!sameBallRun(earlier, later) || newBallContact(earlier, later)) break;
    points.push(sampleBall(earlier));
    later = earlier;
  }
  return points.reverse();
}

// Screen-space projection for a 2D tactics board, not another physical coordinate.
export function projectBall(ball, toPx, scale, dpr) {
  const [x, groundY] = toPx(ball.x, ball.y);
  // True top-down 2D projection: keep XY trajectory intuitive (straight toward rim with whisper-subtle
  // overhead parallax <= 10px), expressing shot-arc height via perspective ball scale & shadow offset.
  const zClamped = Math.max(0, ball.z);
  const lift = Math.min(10 * dpr, zClamped * scale * 0.055);
  const margin = 10 * dpr;
  const y = Math.max(Math.min(groundY, margin), groundY - lift);
  const baseRad = Math.max(0.145 * scale, 3.2 * dpr);
  const radius = baseRad * (0.86 + Math.min(0.84, zClamped * 0.165));
  const shadowScale = Math.max(0.36, 1 - zClamped * 0.125);
  return { x, y, groundY, radius, shadowScale, dribble: ball.state === DRIBBLE };
}

export function playerLift(player, previous, alpha, reduced = false) {
  if (!(player.public_flags & 4)) return 0;
  const max = player.visible_action === 11 || player.visible_action === 12 ? 7.2 : 5.2;
  if (reduced || !previous || player.roster_idx !== previous.roster_idx || (previous.public_flags & 4)) return max;
  // The archive has a binary airborne flag, not body height. Ease only the
  // presentation of the first airborne tick; never predict the next action.
  return max * (0.43 + 0.57 * boundedAlpha(alpha));
}
