import assert from 'node:assert/strict';
import { test } from 'node:test';
import { ballTrailFor, playerLift, projectBall, sampleBall } from '../viewer/motion-projection.js';

const frame = (tick, height, options = {}) => ({
  tick, quarter: 1, game_phase: 2, possession_side: 0, ball_state: 3, ball_owner_slot: -1,
  ball_x_mm: (tick - 30) * 400, ball_y_mm: 0, ball_z_mm: height, ball_flags: 0, players: [], ...options,
});
const project = (b) => projectBall(b, (x, y) => [100 + x * 20, 180 - y * 20], 20, 1);

test('measured height drives the same marker and shadow without changing archived coordinates', () => {
  const a = Object.freeze(frame(30, 3200));
  const b = Object.freeze(frame(31, 3950));
  const middle = sampleBall(a, b, 0.5);
  assert.equal(middle.x, 0.2);
  assert(middle.z > 3.575 && middle.z < 3.59);
  assert.equal(sampleBall(a, b, 0).z, 3.2);
  assert.equal(sampleBall(a, b, 1).z, 3.95);
  const midPx = project(middle);
  assert(midPx.y < project(sampleBall(a)).y);
  assert(midPx.groundY === project(sampleBall(a)).groundY);
  assert(midPx.shadowScale < project(sampleBall(a)).shadowScale);
});

test('catch, fresh rim contact, dead ball, frame gap and replacement all cut the ball path', () => {
  const a = frame(30, 3000);
  const diffs = [frame(31, 1900, { ball_flags: 1 }), frame(32, 1200),
    frame(31, 1200, { game_phase: 7, ball_state: 5 }), frame(31, 1200, { ball_state: 0, ball_owner_slot: 1 })];
  for (const b of diffs) assert.deepEqual(sampleBall(a, b, 0.9), sampleBall(a));
  const hold = frame(30, 1000, { ball_state: 0, ball_owner_slot: 0, players: [{ roster_idx: 0 }] });
  const replaced = frame(31, 1600, { ball_state: 0, ball_owner_slot: 0, players: [{ roster_idx: 9 }] });
  assert.equal(sampleBall(hold, replaced, 0.75).z, 1);
  const hit = diffs[0];
  assert.equal(ballTrailFor([a, hit], hit).length, 1);
  const after = frame(32, 2200, { ball_flags: 1 });
  assert.equal(ballTrailFor([a, hit, after], after).length, 2);
});

test('dribble follows recorded highs and lows without inventing a floor bounce', () => {
  const options = { game_phase: 1, ball_state: 1, ball_owner_slot: 0, players: [{ roster_idx: 0 }] };
  const low = frame(30, 820, options);
  const high = frame(31, 1120, options);
  const sample = sampleBall(low, high, 0.5);
  assert.equal(sample.z, 0.97);
  assert(project(sample).dribble);
  assert.deepEqual(ballTrailFor([low, high], high), []);
});

test('airborne presentation is bounded and makes no grounded player float', () => {
  const ground = { public_flags: 0, visible_action: 10, roster_idx: 1 };
  const air = { ...ground, public_flags: 4 };
  assert(playerLift(air, ground, 0.2) < playerLift(air, ground, 0.8));
  assert.equal(playerLift(air, ground, 1), 5.2);
  assert.equal(playerLift(ground, air, 0.5), 0);
  assert.equal(playerLift(air, ground, 0.2, true), 5.2);
  assert.equal(playerLift(air, { ...ground, roster_idx: 2 }, 0.2), 5.2);
});
