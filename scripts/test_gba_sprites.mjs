import assert from 'node:assert/strict';
import {
  GBA_SPRITE_H,
  GBA_SPRITE_W,
  resolveGbaAnimState,
  renderGbaPlayerPixels,
  resolveSpriteViewDir,
} from '../viewer/gba_sprites.js';

// 1. Sprite resolution contract
assert.equal(GBA_SPRITE_W, 32);
assert.equal(GBA_SPRITE_H, 44);

// 2. Camera-relative 4-direction billboard projection (camera at +Z = +20 looking toward origin)
// Player facing +X (0 rad) => right-facing side profile (flipX = false)
const vRight = resolveSpriteViewDir(0, 0, 20, 0, 0);
assert.equal(vRight.dir, 'side');
assert.equal(vRight.flipX, false);

// Player facing -X (PI rad) => left-facing side profile (flipX = true)
const vLeft = resolveSpriteViewDir(Math.PI, 0, 20, 0, 0);
assert.equal(vLeft.dir, 'side');
assert.equal(vLeft.flipX, true);

// Player facing toward camera (-PI/2 rad in Sim => +Z in Three.js) => front view
const vFront = resolveSpriteViewDir(-Math.PI / 2, 0, 20, 0, 0);
assert.equal(vFront.dir, 'front');
assert.equal(vFront.flipX, false);

// Player facing away from camera (+PI/2 rad in Sim => -Z in Three.js) => back view
const vBack = resolveSpriteViewDir(Math.PI / 2, 0, 20, 0, 0);
assert.equal(vBack.dir, 'back');
assert.equal(vBack.flipX, false);

// Degenerate zero-distance guard
const vZero = resolveSpriteViewDir(0, 0, 0, 0, 0);
assert.equal(vZero.dir, 'front');

// 3. M12-M14 micro-technique -> GBA quantized animation state mapping
assert.equal(resolveGbaAnimState({ technique: 'one_hand_tomahawk', airborne: true }).anim, 'dunk_tomahawk');
assert.equal(resolveGbaAnimState({ technique: 'two_hand_power_dunk', airborne: true }).anim, 'dunk_two_hand');
assert.equal(resolveGbaAnimState({ technique: 'euro_step_layup', airborne: true }).anim, 'layup');
assert.equal(resolveGbaAnimState({ technique: 'fadeaway', airborne: true }).anim, 'shoot_fade');
assert.equal(resolveGbaAnimState({ technique: 'catch_and_shoot', airborne: true }).anim, 'shoot');
assert.equal(resolveGbaAnimState({ technique: 'wide_wall_screen' }).anim, 'screen');
assert.equal(resolveGbaAnimState({ technique: 'seal_boxout' }).anim, 'boxout');
assert.equal(resolveGbaAnimState({ technique: 'mirror_slide', speed: 2.0, stridePhase: 1.6 }).anim, 'defend');
assert.equal(resolveGbaAnimState({ technique: 'vertical_block_jump', airborne: true }).anim, 'block');
assert.equal(resolveGbaAnimState({ technique: 'two_hand_snatch', airborne: true }).anim, 'rebound');
assert.equal(resolveGbaAnimState({ technique: 'bounce_pass' }).anim, 'pass');
assert.equal(resolveGbaAnimState({ technique: 'crossover', ballControl: { mode: 'dribble', bounce01: 0.2, dribbleHandBlend: -1 } }).anim, 'crossover');

// Variable-tempo dribble bounce quantization (apex=0, mid=1, floor=2)
const dApex = resolveGbaAnimState({ technique: 'hesitation_dribble', ballControl: { mode: 'dribble', bounce01: 0.9, dribbleHandBlend: 1 } });
const dLow = resolveGbaAnimState({ technique: 'hesitation_dribble', ballControl: { mode: 'dribble', bounce01: 0.1, dribbleHandBlend: 1 } });
assert.equal(dApex.dribFrame, 0);
assert.equal(dLow.dribFrame, 2);

// Negative stridePhase safety
const negRun = resolveGbaAnimState({ technique: 'sprint_cut', speed: 4.5, stridePhase: -2.5 });
assert.equal(negRun.anim, 'sprint');
assert.ok(negRun.frame >= 0 && negRun.frame <= 5);

// 4. Exhaustive pixel outline margin check (every painted pixel must stay inside [2, W-3] x [2, H-3])
function makeMockCtx() {
  let flip = false;
  let minX = 999, maxX = -1, minY = 999, maxY = -1;
  const buf = new Uint8ClampedArray(GBA_SPRITE_W * GBA_SPRITE_H * 4);
  return {
    fillStyle: '#000',
    clearRect() { buf.fill(0); minX = 999; maxX = -1; minY = 999; maxY = -1; },
    save() {},
    restore() { flip = false; },
    translate() {},
    scale(sx) { if (sx < 0) flip = true; },
    fillRect(x, y, w, h) {
      for (let py = y; py < y + h; py++) {
        for (let px = x; px < x + w; px++) {
          const rx = flip ? (GBA_SPRITE_W - 1 - px) : px;
          if (rx < minX) minX = rx;
          if (rx > maxX) maxX = rx;
          if (py < minY) minY = py;
          if (py > maxY) maxY = py;
          if (rx >= 0 && rx < GBA_SPRITE_W && py >= 0 && py < GBA_SPRITE_H) {
            buf[(py * GBA_SPRITE_W + rx) * 4 + 3] = 255;
          }
        }
      }
    },
    getImageData() { return { data: buf }; },
    putImageData() {},
    bounds() { return { minX, maxX, minY, maxY }; },
  };
}
const mockCtx = makeMockCtx();
const ALL_ANIMS = [
  'idle', 'sprint', 'jog', 'dribble', 'crossover', 'defend', 'post', 'screen', 'boxout',
  'gather', 'pass', 'shoot', 'shoot_fade', 'layup', 'dunk_tomahawk', 'dunk_two_hand',
  'block', 'rebound', 'recoil',
];
for (const anim of ALL_ANIMS) {
  for (const slotPos of [0, 2, 4]) {
    for (const dir of ['front', 'side', 'back']) {
      for (const flipX of [false, true]) {
        for (const sf of [0, 3]) {
          renderGbaPlayerPixels(mockCtx, {
            dir, flipX, animState: { anim, frame: 1, strideFrame: sf, crouch: 0, leanFwd: 2, leanSide: 1, twist: 1 }, slotPos, rosterSeed: slotPos,
          });
          const b = mockCtx.bounds();
          assert.ok(b.minY >= 2 && b.maxY <= GBA_SPRITE_H - 3, `Outline margin violated vertically for ${anim}/slot${slotPos}/${dir}/flip${flipX}: [${b.minY}, ${b.maxY}]`);
          assert.ok(b.minX >= 2 && b.maxX <= GBA_SPRITE_W - 3, `Outline margin violated horizontally for ${anim}/slot${slotPos}/${dir}/flip${flipX}: [${b.minX}, ${b.maxX}]`);
        }
      }
    }
  }
}

// NaN / non-finite resilience check on direct renderGbaPlayerPixels call
renderGbaPlayerPixels(mockCtx, {
  dir: 'side', flipX: false, animState: { anim: 'sprint', frame: NaN, strideFrame: NaN, crouch: NaN, lean: NaN, leanFwd: NaN, leanSide: NaN, twist: NaN }, slotPos: 4, rosterSeed: 1,
});
const bNan = mockCtx.bounds();
assert.ok(bNan.minY >= 2 && bNan.maxY <= GBA_SPRITE_H - 3 && bNan.minX >= 2 && bNan.maxX <= GBA_SPRITE_W - 3, `NaN input corrupted sprite bounds: ${JSON.stringify(bNan)}`);


// 5. Biomechanical torso lean/twist quantization & visual articulation checks
const sprintState = resolveGbaAnimState({
  technique: 'sprint_cut',
  speed: 5.5,
  stridePhase: 0.4,
  leanForward: 0.24,
  leanSide: 0.14,
  torsoTwist: 0.25,
  torsoElevation: 0.86,
});
assert.equal(sprintState.anim, 'sprint');
assert.ok(sprintState.leanFwd >= 2, `Expected forward torso lean on sprint, got ${sprintState.leanFwd}`);

const fadeState = resolveGbaAnimState({
  technique: 'fadeaway',
  airborne: true,
  leanForward: -0.22,
  torsoTwist: 0.18,
});
assert.equal(fadeState.anim, 'shoot_fade');
assert.ok(fadeState.leanFwd <= -2, `Expected backward torso lean on fadeaway, got ${fadeState.leanFwd}`);

// Verify upper torso X-centroid actually shifts forward on sprint vs backward on fadeaway (not a rigid box!)
function rowCentroidX(buf, yMin, yMax) {
  let sumX = 0, cnt = 0;
  for (let y = yMin; y <= yMax; y++) {
    for (let x = 0; x < GBA_SPRITE_W; x++) {
      if (buf[(y * GBA_SPRITE_W + x) * 4 + 3] > 0) {
        sumX += x;
        cnt++;
      }
    }
  }
  return cnt > 0 ? sumX / cnt : 0;
}

renderGbaPlayerPixels(mockCtx, {
  dir: 'side', flipX: false, animState: { anim: 'sprint', frame: 0, strideFrame: 0, crouch: 2, leanFwd: 3, leanSide: 0, twist: 1 }, slotPos: 2, rosterSeed: 2,
});
const sprintTorsoX = rowCentroidX(mockCtx.getImageData().data, 16, 23);

renderGbaPlayerPixels(mockCtx, {
  dir: 'side', flipX: false, animState: { anim: 'shoot_fade', frame: 1, strideFrame: 0, crouch: 0, leanFwd: -3, leanSide: 0, twist: 1 }, slotPos: 2, rosterSeed: 2,
});
const fadeTorsoX = rowCentroidX(mockCtx.getImageData().data, 14, 21);
assert.ok(sprintTorsoX - fadeTorsoX >= 2.5, `Expected clear torso lean shift between sprint (${sprintTorsoX.toFixed(2)}) and fadeaway (${fadeTorsoX.toFixed(2)})`);

// Verify 6-frame articulated leg pixel geometry actually varies across stride frames
const legHashes = new Set();
for (let sf = 0; sf < 6; sf++) {
  renderGbaPlayerPixels(mockCtx, {
    dir: 'side', flipX: false, animState: { anim: 'sprint', frame: sf, strideFrame: sf, crouch: 2, leanFwd: 3, leanSide: 0, twist: sf < 3 ? 1 : -1 }, slotPos: 2, rosterSeed: 2,
  });
  const d = mockCtx.getImageData().data;
  let sig = '';
  for (let y = 28; y <= 41; y++) {
    for (let x = 2; x <= 29; x++) {
      sig += d[(y * GBA_SPRITE_W + x) * 4 + 3] > 0 ? '1' : '0';
    }
  }
  legHashes.add(sig);
  const b = mockCtx.bounds();
  assert.ok(b.minY >= 2 && b.maxY <= GBA_SPRITE_H - 3 && b.minX >= 2 && b.maxX <= GBA_SPRITE_W - 3, `Sprint frame ${sf} outline margin violated`);
}
assert.ok(legHashes.size >= 5, `Expected at least 5 distinct articulated leg poses across 6-frame sprint, got ${legHashes.size}`);

console.log('test_gba_sprites.mjs: ALL PASS (GBA HD-2D 4-dir projection, micro-technique mapping & pixel outline bounds)');
