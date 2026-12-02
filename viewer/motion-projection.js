const SHOT_FLIGHT = 3;
const DEAD = 5;
const DRIBBLE = 1;
const CONTACT_FLAGS = 0x0f;
const MAX_BALL_STEP_MM = 3600;
const METERS_PER_TICK_SQUARED = 9.81 * 0.1 ** 2;

const lerp = (a, b, t) => a + (b - a) * t;
const boundedAlpha = (t) => Math.min(1, Math.max(0, t));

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
