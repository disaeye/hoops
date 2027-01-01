import assert from 'node:assert/strict';
import { test } from 'node:test';
import { PlaybackEffects, scoreEventsByTick, timelineMarkersFromPbp } from '../viewer/playback-fx.js';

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

test('ViolationTriggered only emits oob for rule_code === 1 (not 2 shot clock or 6 def 3s)', () => {
  const index = scoreEventsByTick([
    { tick: 10, payload: { ViolationTriggered: { rule_code: 1, team_side: 0 } } },
    { tick: 20, payload: { ViolationTriggered: { rule_code: 2, team_side: 1 } } },
    { tick: 30, payload: { ViolationTriggered: { rule_code: 6, team_side: 0 } } },
  ]);
  assert.deepEqual(index.get(10)?.map(e => e.kind), ['oob']);
  assert.equal(index.get(20), undefined);
  assert.equal(index.get(30), undefined);
});

test('TurnoverCommitted live steals emit steal and deduplicate with same-tick PassIntercepted', () => {
  const index = scoreEventsByTick([
    { tick: 40, payload: { TurnoverCommitted: { is_live_steal: 1, team_side: 1 } } },
    { tick: 41, payload: { TurnoverCommitted: { is_live_steal: 0, team_side: 1 } } },
    { tick: 50, payload: { PassIntercepted: { is_deflection_loose: false } } },
    { tick: 50, payload: { TurnoverCommitted: { is_live_steal: 1, team_side: 0 } } },
  ]);
  assert.deepEqual(index.get(40)?.map(e => e.kind), ['steal']);
  assert.equal(index.get(41), undefined);
  assert.equal(index.get(50)?.filter(e => e.kind === 'steal').length, 1);
});

test('timelineMarkersFromPbp excludes releases and misses, detects 3PT makes and RefereeInitialCall', () => {
  const markers = timelineMarkersFromPbp([
    { tick: 10, event_type: 'ShotReleased', summary: '库里 三分出手' },
    { tick: 12, event_type: 'ShotResolved', summary: '库里 三分未中' },
    { tick: 15, event_type: 'ShotResolved', summary: '库里 跳投被封盖' },
    { tick: 20, event_type: 'ShotResolved', summary: '库里 弧顶三分命中' },
    { tick: 25, event_type: 'ShotResolved', summary: '詹姆斯 突破上篮命中' },
    { tick: 30, event_type: 'RefereeInitialCall', summary: '防守打手犯规' },
    { tick: 35, event_type: 'TurnoverCommitted', summary: '传球失误被抢断' },
  ]);
  assert.deepEqual(markers, [
    { tick: 20, kind: 'score', pts: 3 },
    { tick: 25, kind: 'score', pts: 2 },
    { tick: 30, kind: 'foul' },
    { tick: 35, kind: 'turnover' },
  ]);
});
