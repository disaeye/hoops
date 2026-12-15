import test from 'node:test';
import assert from 'node:assert/strict';

import { samplePlayerMotion } from '../viewer/motion-projection.js';
import {
  HIGH_SIGNAL_ACTIONS,
  extractRecentPassLinks,
  heldBallScreenPos,
  resolvePassKind,
} from '../viewer/fm-visuals.js';
import { passEventsByTick } from '../viewer/playback-fx.js';

function makeFrame(tick, players, extras = {}) {
  return {
    tick,
    quarter: 1,
    game_phase: 1,
    possession_side: 0,
    ball_state: 1,
    ball_owner_slot: 0,
    ball_x_mm: 0,
    ball_y_mm: 0,
    ball_z_mm: 900,
    players,
    ...extras,
  };
}

function p(roster_idx, x_mm, y_mm, facing_bin = 0, public_flags = 0) {
  return { roster_idx, x_mm, y_mm, facing_bin, public_flags, visible_action: 1 };
}

test('samplePlayerMotion smooths curved trajectory with Catmull-Rom without overshooting collisions', () => {
  const f0 = makeFrame(10, [p(0, 0, 0)]);
  const f1 = makeFrame(11, [p(0, 500, 0)]);
  const f2 = makeFrame(12, [p(0, 1000, 500)]);
  const f3 = makeFrame(13, [p(0, 1000, 1000)]);

  const mid = samplePlayerMotion([f0, f1], f1, f2, f3, 0, 0.5);
  assert.ok(mid.xm > 0.75 && mid.xm < 0.90, `curved X should bulge smoothly: ${mid.xm}`);
  assert.ok(mid.ym > 0.12 && mid.ym < 0.28, `curved Y should bend smoothly: ${mid.ym}`);
  assert.ok(mid.speedMps > 6.5 && mid.speedMps < 7.5);
  assert.ok(mid.cutIntensity > 0.3, `90-degree cut should trigger cutIntensity: ${mid.cutIntensity}`);

  const fc1 = makeFrame(11, [p(0, 500, 0, 0, 0x40)]);
  const fc2 = makeFrame(12, [p(0, 1000, 500, 0, 0x40)]);
  const contactMid = samplePlayerMotion([f0, fc1], fc1, fc2, f3, 0, 0.5);
  assert.equal(contactMid.xm, 0.75);
  assert.equal(contactMid.ym, 0.25);
});

test('heldBallScreenPos anchors ball to handler hand and scales gently with recorded height', () => {
  const geom = { px: 100, drawY: 200, drawRad: 12, ang: 0 };
  const low = heldBallScreenPos(geom, false, 0.2, 30, 1);
  const high = heldBallScreenPos(geom, false, 1.05, 30, 1);
  assert.ok(low.bxPx > geom.px && low.byPx > geom.drawY, 'dribbling sits at front-right hand');
  assert.ok(high.radius > low.radius, 'higher recorded dribble height slightly increases ball radius');
  const airborne = heldBallScreenPos(geom, true, 2.2, 30, 1);
  assert.equal(airborne.byPx, geom.drawY, 'airborne shooting pocket centers in front of handler');
});

test('passEventsByTick and resolvePassKind distinguish Chest, Bounce, Lob, Outlet, and Handoff', () => {
  const events = [
    { tick: 21, payload: { PassReleased: { pass_kind: 1, is_extra_pass: false, passer_slot: 0, target_slot: 1 } } },
    { tick: 35, payload: { PassReleased: { pass_kind: 2, is_extra_pass: true, passer_slot: 1, target_slot: 2 } } },
  ];
  const map = passEventsByTick(events);
  assert.equal(resolvePassKind([], [], 22, map), 1);
  assert.equal(resolvePassKind([], [], 36, map), 2);
  // Fallback inference when event stream is absent
  assert.equal(resolvePassKind([{ x: 0, y: 0, z: 1.0 }, { x: 2, y: 0, z: 0.15 }, { x: 4, y: 0, z: 1.0 }], [], 50, null), 1);
  assert.equal(resolvePassKind([{ x: 0, y: 0, z: 1.2 }, { x: 3, y: 0, z: 2.8 }, { x: 6, y: 0, z: 1.4 }], [], 50, null), 2);
  assert.equal(resolvePassKind([{ x: 0, y: 0, z: 1.2 }, { x: 11, y: 0, z: 1.5 }], [], 50, null), 3);

  const history = [
    makeFrame(20, [p(0, 0, 0), p(1, 5000, 2000)], { ball_state: 1, ball_owner_slot: 0 }),
    makeFrame(21, [p(0, 100, 0), p(1, 5100, 2000)], { ball_state: 2, ball_owner_slot: -1 }),
    makeFrame(22, [p(0, 200, 0), p(1, 5200, 2000)], { ball_state: 1, ball_owner_slot: 1 }),
  ];
  const fresh = extractRecentPassLinks(history, 25, map);
  assert.equal(fresh.length, 1);
  assert.equal(fresh[0].passKind, 1);
  assert.ok(HIGH_SIGNAL_ACTIONS.has(6) && HIGH_SIGNAL_ACTIONS.has(10) && !HIGH_SIGNAL_ACTIONS.has(0));
});
