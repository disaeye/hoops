const SHOT_FLIGHT = 3;
const DEAD = 5;
const DRIBBLE = 1;
const CONTACT_FLAGS = 0x0f;
const MAX_BALL_STEP_MM = 3600;
const MAX_PLAYER_STEP_M = 3.2;
const METERS_PER_TICK_SQUARED = 9.81 * 0.1 ** 2;

const lerp = (a, b, t) => a + (b - a) * t;
const boundedAlpha = (t) => Math.min(1, Math.max(0, t));

function lerpAngle(angA, angB, t) {
  let diff = angB - angA;
  while (diff > Math.PI) diff -= Math.PI * 2;
  while (diff < -Math.PI) diff += Math.PI * 2;
  return angA + diff * t;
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

function samePlayerSegment(f1, f2, slot, rosterIdx) {
  if (!f1 || !f2 || f2.tick !== f1.tick + 1 || f1.quarter !== f2.quarter) return false;
  if (f1.game_phase !== f2.game_phase) return false;
  const p1 = f1.players?.[slot];
  const p2 = f2.players?.[slot];
  if (!p1 || !p2 || p1.roster_idx !== rosterIdx || p2.roster_idx !== rosterIdx) return false;
  return Math.hypot(p2.x_mm - p1.x_mm, p2.y_mm - p1.y_mm) / 1000 < MAX_PLAYER_STEP_M;
}

/**
 * Smooth Catmull-Rom player interpolation across consecutive same-phase ticks,
 * with velocity & hard-cut intensity derivation for FM-style body language.
 */
export function samplePlayerMotion(history, fA, fB, fNext, slot, alpha) {
  const pA = fA?.players?.[slot];
  if (!pA || pA.roster_idx === 0xff) return null;
  const t = fA === fB ? 0 : boundedAlpha(alpha);
  const ax = pA.x_mm / 1000;
  const ay = pA.y_mm / 1000;
  const angA = (pA.facing_bin / 256) * Math.PI * 2;

  if (!samePlayerSegment(fA, fB, slot, pA.roster_idx)) {
    return { xm: ax, ym: ay, ang: angA, vx: 0, vy: 0, speedMps: 0, cutIntensity: 0 };
  }

  const pB = fB.players[slot];
  const bx = pB.x_mm / 1000;
  const by = pB.y_mm / 1000;
  const angB = (pB.facing_bin / 256) * Math.PI * 2;
  const ang = lerpAngle(angA, angB, t);

  const fPrev = history?.length >= 2 ? history[history.length - 2] : null;
  const hasPrev = samePlayerSegment(fPrev, fA, slot, pA.roster_idx);
  const hasNext = samePlayerSegment(fB, fNext, slot, pA.roster_idx);

  const p0x = hasPrev ? fPrev.players[slot].x_mm / 1000 : ax - (bx - ax);
  const p0y = hasPrev ? fPrev.players[slot].y_mm / 1000 : ay - (by - ay);
  const p3x = hasNext ? fNext.players[slot].x_mm / 1000 : bx + (bx - ax);
  const p3y = hasNext ? fNext.players[slot].y_mm / 1000 : by + (by - ay);

  // Clamp Catmull-Rom overshoot on sudden stops or collisions
  const inContact = ((pA.public_flags | pB.public_flags) & 0x40) !== 0;
  const rawX = inContact ? lerp(ax, bx, t) : catmullRom(p0x, ax, bx, p3x, t);
  const rawY = inContact ? lerp(ay, by, t) : catmullRom(p0y, ay, by, p3y, t);
  const segLen = Math.hypot(bx - ax, by - ay);
  const pad = Math.min(0.28, segLen * 0.35 + 0.03);
  const xm = Math.max(Math.min(ax, bx) - pad, Math.min(Math.max(ax, bx) + pad, rawX));
  const ym = Math.max(Math.min(ay, by) - pad, Math.min(Math.max(ay, by) + pad, rawY));

  const vx = (bx - ax) * 10;
  const vy = (by - ay) * 10;
  const speedMps = Math.hypot(vx, vy);

  let cutIntensity = 0;
  if (hasPrev) {
    const prevVx = (ax - p0x) * 10;
    const prevVy = (ay - p0y) * 10;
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

export function sampleBall(a, b, alpha) {
  const t = sameBallRun(a, b) && !newBallContact(a, b) ? boundedAlpha(alpha) : 0;
  const meters = (field) => lerp(a[field], b?.[field] ?? a[field], t) / 1000;
  const x = meters('ball_x_mm');
  const y = meters('ball_y_mm');
  let z = meters('ball_z_mm');
  // Constant-gravity reconstruction only within one unobstructed shot segment.
  // Contact, near-floor motion and phase changes use recorded samples instead.
  if (t > 0 && a.ball_state === SHOT_FLIGHT && a.ball_z_mm > 300 && b.ball_z_mm > 300
    && !((a.ball_flags | b.ball_flags) & CONTACT_FLAGS)) {
    z += 0.5 * METERS_PER_TICK_SQUARED * t * (1 - t);
  }
  return { x, y, z: Math.max(0, z), state: a.ball_state };
}

export function ballTrailFor(history, current, next, alpha) {
  if (![2, 3, 4].includes(current.ball_state)) return [];
  const points = [sampleBall(current, next, alpha)];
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
  const lift = ball.z * scale * 0.72;
  const margin = 12 * dpr;
  const y = Math.max(Math.min(groundY, margin), groundY - lift);
  const radius = Math.max(0.21 * scale, 3.7 * dpr) * (1 + Math.min(0.30, ball.z * 0.055));
  const shadowScale = Math.max(0.43, 1 - ball.z * 0.12);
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
