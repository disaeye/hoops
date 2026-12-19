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
assert.ok(negRun.frame >= 0 && negRun.frame <= 3);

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
for (const anim of ['dunk_tomahawk', 'dunk_two_hand', 'layup', 'shoot', 'shoot_fade', 'block', 'rebound', 'dribble', 'screen']) {
  for (const slotPos of [0, 2, 4]) {
    for (const dir of ['front', 'side', 'back']) {
      renderGbaPlayerPixels(mockCtx, {
        dir, flipX: false, animState: { anim, frame: 1, crouch: 0, lean: 1 }, slotPos, rosterSeed: slotPos,
      });
      const b = mockCtx.bounds();
      assert.ok(b.minY >= 2 && b.maxY <= GBA_SPRITE_H - 3, `Outline margin violated vertically for ${anim}/slot${slotPos}/${dir}: [${b.minY}, ${b.maxY}]`);
      assert.ok(b.minX >= 2 && b.maxX <= GBA_SPRITE_W - 3, `Outline margin violated horizontally for ${anim}/slot${slotPos}/${dir}: [${b.minX}, ${b.maxX}]`);
    }
  }
}

console.log('test_gba_sprites.mjs: ALL PASS (GBA HD-2D 4-dir projection, micro-technique mapping & pixel outline bounds)');
