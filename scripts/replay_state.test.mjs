import assert from 'node:assert/strict';
import { test } from 'node:test';
import { sampleReplay } from '../viewer/replay-state.js';

const frame = (tick, owner = 5, options = {}) => ({
  tick, quarter: 1, game_phase: 1, possession_side: 1, ball_state: owner < 0 ? 2 : 0,
  ball_owner_slot: owner, players: Array.from({ length: 10 }, (_, i) => ({ roster_idx: i + (i >= 5 ? 10 : 0) })),
  ...options,
});
const sidecar = (tick, owner = 5, options = {}) => ({
  tick, side: 1, handler_slot: owner < 0 ? -1 : owner % 5, decision_action: 0, decision_tick: 40, possession_id: 9,
  pass1_slot: 6, pass1_value_centi: 100, pass1_intercept_permille: 50,
  pass2_slot: 9, pass2_value_centi: 70, pass2_intercept_permille: 80, matchups: [0, 1, 2, 3, 4], ...options,
});
const byTick = (...sc) => new Map(sc.map((item) => [item.tick, item]));

test('same displayed tick supplies all discrete state, even in the second half of an interpolation', () => {
  const first = frame(40);
  const second = frame(41, -1);
  const debug = { tick: 40 };
  const sc = sidecar(40);
  const s = sampleReplay([first, second], [debug], byTick(sc), 0.75, 1);
  assert.equal(s.frame, first);
  assert.equal(s.next, second);
  assert.equal(s.alpha, 0.75);
  assert.equal(s.debug, debug);
  assert.equal(s.sidecar, sc);
  assert.equal(s.handlerSlot, 5);
  assert.deepEqual(s.candidates.map((p) => p.slot), [6, 9]);
  assert.equal(sampleReplay([first, second], [{ tick: 41 }], byTick(sc), 0.75, 1).debug, null);
  assert.equal(sampleReplay([first, frame(42)], null, byTick(sc), 0.75, 1).next, first);
  assert.equal(sampleReplay([first, frame(41, 5, { game_phase: 7 })], null, byTick(sc), 0.75, 1).next, first);
});

test('old Sidecar decisions never transfer with the slot, return pass, restart, gap, or missing history', () => {
  const before = frame(40);
  const passes = frame(41, -1);
  const receiver = frame(42, 6);
  const returned = frame(43);
  const sidecars = byTick(sidecar(40), sidecar(41, -1), sidecar(42, 6), sidecar(43));
  for (const index of [1, 2, 3]) {
    const s = sampleReplay([before, passes, receiver, returned], null, sidecars, index, 1);
    assert.equal(s.decisionValid, false);
    assert.deepEqual(s.candidates, []);
  }
  const substitute = frame(41);
  substitute.players[5] = { roster_idx: 24 };
  assert.equal(sampleReplay([before, substitute], null, byTick(sidecar(40), sidecar(41)), 1, 1).decisionValid, false);
  assert.equal(sampleReplay([receiver], null, sidecars, 0, 1).decisionValid, false);
  assert.equal(sampleReplay([before, returned], null, sidecars, 1, 1).decisionValid, false);
  assert.equal(sampleReplay([before, frame(41)], null, byTick(sidecar(40), sidecar(41, 5, { possession_id: 10 })), 1, 1).decisionValid, false);
  assert.equal(sampleReplay([before], null, sidecars, 0, 0).sidecar, null);
  assert.equal(sampleReplay([before], null, sidecars, 0, null).sidecar, null);
});

test('valid fresh decisions use global court slots and omit self, foe, vacant, and duplicate targets', () => {
  const home = frame(40, 2, { possession_side: 0 });
  const away = frame(40);
  assert.deepEqual(sampleReplay([home], null, byTick(sidecar(40, 2, { side: 0, pass1_slot: 2, pass2_slot: 3 })), 0, 0).candidates.map(p => p.slot), [3]);
  assert.deepEqual(sampleReplay([away], null, byTick(sidecar(40, 5, { pass1_slot: 7, pass2_slot: 7 })), 0, 1).candidates.map(p => p.slot), [7]);
  away.players[6] = { roster_idx: 255 };
  const s = sampleReplay([away], null, byTick(sidecar(40, 5, { pass1_slot: 1, pass2_slot: 6 })), 0, 1);
  assert.equal(s.decisionValid, true);
  assert.deepEqual(s.candidates, []);
});

test('matchup highlights only the changed assignments while the coach is defending', () => {
  const frames = Array.from({ length: 7 }, (_, i) => frame(40 + i, 0, { possession_side: 0 }));
  const statuses = frames.map((f, i) => sidecar(f.tick, -1, { matchups: i === 0 ? [0, 1, 2, 3, 4] : [1, 0, 2, 3, 4] }));
  const sidecars = byTick(...statuses);
  const changes = (index) => sampleReplay(frames, null, sidecars, index, 1).matchups.filter(m => m.changed).map(m => m.defender);
  assert.deepEqual(changes(1), [5, 6]);
  assert.deepEqual(changes(4), [5, 6]);
  assert.deepEqual(changes(5), []);
  frames[6] = frame(46, 5);
  assert.deepEqual(sampleReplay(frames, null, sidecars, 6, 1).matchups, []);
});
