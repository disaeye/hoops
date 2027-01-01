import assert from 'node:assert/strict';
import {
  buildShotTrajectory,
  drawBasketball3D,
  drawFmPlayer,
  drawPassFlight,
  heldBallScreenPos,
} from '../viewer/fm-visuals.js';
import { sortPlayersForDraw } from '../viewer/renderer.js';

function makeMock2dCtx() {
  const ops = [];
  return {
    ops,
    fillStyle: '',
    strokeStyle: '',
    lineWidth: 1,
    lineCap: 'butt',
    lineJoin: 'miter',
    font: '',
    textAlign: 'left',
    textBaseline: 'alphabetic',
    save() { ops.push('save'); },
    restore() { ops.push('restore'); },
    translate(x, y) { assert.ok(Number.isFinite(x) && Number.isFinite(y)); ops.push('translate'); },
    rotate(a) { assert.ok(Number.isFinite(a)); ops.push('rotate'); },
    beginPath() { ops.push('beginPath'); },
    arc(x, y, r) { assert.ok(Number.isFinite(x) && Number.isFinite(y) && Number.isFinite(r) && r >= 0); ops.push('arc'); },
    ellipse(x, y, rx, ry) { assert.ok(Number.isFinite(x) && Number.isFinite(y) && rx >= 0 && ry >= 0); ops.push('ellipse'); },
    moveTo(x, y) { assert.ok(Number.isFinite(x) && Number.isFinite(y)); ops.push('moveTo'); },
    lineTo(x, y) { assert.ok(Number.isFinite(x) && Number.isFinite(y)); ops.push('lineTo'); },
    fill() { ops.push('fill'); },
    stroke() { ops.push('stroke'); },
    clip() { ops.push('clip'); },
    setLineDash() {},
    fillText() { ops.push('fillText'); },
    createRadialGradient() {
      return { addColorStop() {} };
    },
  };
}

// 1. Anisotropic oriented shoulders + sprint wake + airborne ring + screen/contest/post cues
const geom = { px: 200, py: 150, drawY: 146, rad: 14, drawRad: 15, ang: 0.4 };
const baseState = {
  isHome: true, jersey: '23', hasBall: true, isScreening: false, isAirborne: false,
  isFinishing: false, inContact: false, contactAngle: 0, landed: false, lift: 0,
  alpha: 0.5, action: 3, speedMps: 4.8, vx: 4.2, vy: 2.3, tick: 100,
};

const ctxSprint = makeMock2dCtx();
drawFmPlayer(ctxSprint, geom, baseState, 1, 35, false, false);
assert.ok(ctxSprint.ops.filter((o) => o === 'ellipse').length >= 2, 'Expected ground shadow + anisotropic oriented-shoulder ellipse');

const ctxAir = makeMock2dCtx();
drawFmPlayer(ctxAir, geom, { ...baseState, isAirborne: true, lift: 6.5, action: 12 }, 1, 35, false, false);
assert.ok(ctxAir.ops.filter((o) => o === 'arc').length >= 5, 'Expected airborne altitude ring + possession halo + disc');

for (const special of [
  { isScreening: true, action: 6 },
  { action: 14 },
  { action: 15 },
  { action: 17 },
  { action: 5 },
  { action: 16 },
  { action: 19 },
  { inContact: true, contactAngle: NaN },
]) {
  const ctxSp = makeMock2dCtx();
  drawFmPlayer(ctxSp, geom, { ...baseState, ...special }, 1, 35, false, false);
  assert.ok(ctxSp.ops.includes('fillText'), 'Expected jersey number rendered');
}

// 2. heldBallScreenPos floorHit detection & finite geometry
const lowDrib = heldBallScreenPos(geom, false, 0.18, 35, 1, 1.2);
const highDrib = heldBallScreenPos(geom, false, 0.95, 35, 1, 1.2);
assert.equal(lowDrib.floorHit, true, 'Expected floorHit=true at low dribble bounce');
assert.equal(highDrib.floorHit, false, 'Expected floorHit=false at apex');
assert.ok(highDrib.radius > lowDrib.radius, 'Expected higher ball to render slightly larger');

// 3. drawBasketball3D seam spinAngle support & NaN guard
const ctxBall = makeMock2dCtx();
drawBasketball3D(ctxBall, 210, 150, 212, 154, 7.5, 0.9, true, 1, 1.25);
assert.ok(ctxBall.ops.includes('rotate'), 'Expected spinAngle rotation on basketball seams');

const ctxBallNan = makeMock2dCtx();
drawBasketball3D(ctxBallNan, 210, 150, 212, 154, 7.5, 0.9, true, 1, NaN);
assert.ok(!ctxBallNan.ops.includes('rotate'), 'Expected NaN spinAngle safely skipped');

// 4. buildShotTrajectory anchors shot trail to shooter release position
const shotHist = [
  { tick: 100, ball_state: 0, ball_owner_slot: 2, ball_z_mm: 2150, players: [null, null, { roster_idx: 2, x_mm: 6000, y_mm: -2000 }] },
  { tick: 101, ball_state: 3, ball_owner_slot: -1, ball_z_mm: 2900, players: [] },
];
const anchoredShot = buildShotTrajectory(shotHist, [{ x: 7.4, y: -1.5, z: 2.9, state: 3 }]);
assert.equal(anchoredShot.length, 2, 'Expected shooter release point prepended to shot trail');
assert.equal(anchoredShot[0].x, 6.0);
assert.equal(anchoredShot[0].y, -2.0);
// Null/undefined history & trail elements must never throw
assert.equal(buildShotTrajectory([null, { tick: 2, ball_state: 3, ball_owner_slot: -1, players: [] }], [{ x: 1, y: 1, z: 2.5, state: 3 }]).length, 1);
assert.equal(buildShotTrajectory(shotHist, [null]).length, 1);

// 5. drawPassFlight renders leading velocity chevron cleanly
const ctxPass = makeMock2dCtx();
drawPassFlight(
  ctxPass,
  [{ x: 0, y: 0, z: 1.4, state: 2 }, { x: 4.0, y: 1.5, z: 1.5, state: 2 }],
  [],
  0,
  (x, y) => [400 + x * 30, 300 - y * 30],
  30,
  1,
  false,
);
assert.ok(ctxPass.ops.filter((o) => o === 'lineTo').length >= 3, 'Expected pass line + leading chevron wings');

// 6. sortPlayersForDraw enforces grounded off-ball (by py) -> ball-handler -> airborne
const sorted = sortPlayersForDraw([
  { slot: 0, geom: { py: 220 }, state: { hasBall: false, isAirborne: true } },
  { slot: 1, geom: { py: 300 }, state: { hasBall: false, isAirborne: false } },
  { slot: 2, geom: { py: 180 }, state: { hasBall: true, isAirborne: false } },
  { slot: 3, geom: { py: 120 }, state: { hasBall: false, isAirborne: false } },
]);
assert.deepEqual(sorted.map((e) => e.slot), [3, 1, 2, 0], 'Expected painter Z-order: grounded(py) -> handler -> airborne');

console.log('test_fm_visuals.mjs: ALL PASS (M18-M20 broadcast 2D visuals, shot anchoring, pass chevron & Z-order)');
