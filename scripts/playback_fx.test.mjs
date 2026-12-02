import assert from 'node:assert/strict';
import { test } from 'node:test';
import { PlaybackEffects, scoreEventsByTick } from '../viewer/playback-fx.js';

const frame = (tick, score_home = 0, options = {}) => ({ tick, score_home, score_away: 0, ball_x_mm: 12600, ball_y_mm: 0, ball_z_mm: 2800, ball_state: 3, ball_flags: 0, game_phase: 2, ...options });
const made = (shot_id, basket_scored_tick, points_awarded, scorer_team = 0) => ({ payload: { ShotResolved: { shot_id, points_awarded, scorer_team, telemetry: { basket_scored_tick } } } });
const scores = (fx, tick) => fx.at(tick).filter(x => x.kind === 'swish');

test('rAF batches at 1×, 2× and 4× consume each intermediate event exactly once', () => {
  for (const speed of [1, 2, 4]) {
    const frames = [frame(20), frame(21, 2, { ball_flags: 16 }), frame(22, 2), frame(23, 2), frame(24, 5, { ball_flags: 16 }), frame(25, 5)];
    const index = scoreEventsByTick([made(1, 21, 2), made(1, 21, 2), made(2, 24, 3)]);
    assert.equal(index.get(21).length, 1);
    const fx = new PlaybackEffects();
    fx.reset(frames[0]);
    for (let end = 0; end < frames.length; end += speed) fx.consume(frames, Math.max(0, end - speed), end, index);
    fx.consume(frames, 0, frames.length - 1, index);
    assert.deepEqual(scores(fx, 25).map(x => [x.tick, x.pts]), [[21, 2], [24, 3]]);
  }
});

test('pause uses the same fractional playback time; seek suppresses earlier events and permits sequential replay', () => {
  const frames = [frame(99), frame(100, 2, { ball_flags: 16 }), frame(101, 2)];
  const fx = new PlaybackEffects();
  const events = scoreEventsByTick([made(1, 100, 2)]);
  fx.consume(frames, 0, 2, events);
  assert.equal(scores(fx, 101.2).length, 1);
  assert.equal(scores(fx, 101.2)[0].progress, 1.2000000000000028 / 8.5);
  assert.deepEqual(scores(fx, 101.2), scores(fx, 101.2));
  fx.reset(frames[1]);
  fx.consume(frames, 1, 2, events);
  assert.equal(scores(fx, 101.2).length, 0);
  fx.reset(frames[0]);
  fx.consume(frames, 1, 2, events);
  assert.equal(scores(fx, 101.2).length, 1);
});

test('adjacent archive windows carry the last frame, while a true gap never emits its score difference', () => {
  const fx = new PlaybackEffects();
  const events = scoreEventsByTick([made(61, 1800, 2)]);
  fx.consume([frame(1798), frame(1799)], 0, 1, events);
  fx.consume([frame(1800, 2), frame(1801, 2)], 0, 1, events);
  assert.deepEqual(scores(fx, 1801).map(x => x.tick), [1800]);
  fx.consume([frame(1892, 7), frame(1893, 7)], 0, 1, events);
  assert.equal(scores(fx, 1893).length, 0);
});

test('frame edge is a single fallback, late events do not double it, and score corrections stay quiet', () => {
  const fx = new PlaybackEffects();
  const frames = [frame(12), frame(13, 0, { score_away: 2, ball_flags: 16, game_phase: 7 }),
    frame(14, 0, { score_away: 2, game_phase: 7 }), frame(15, 1, { score_away: 2, game_phase: 4 })];
  fx.consume(frames, 0, 3, new Map());
  fx.consume(frames, 0, 3, scoreEventsByTick([made(1, 13, 2, 1)]));
  const output = scores(fx, 15);
  assert.equal(output.length, 1);
  assert.equal(output[0].end, -1);
  assert.equal(output[0].pts, 2);
});
