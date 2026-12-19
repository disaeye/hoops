// HD-2D GBA 16-Bit Pixel Sprite Engine (M15).
// Pure math helpers (resolveSpriteViewDir, resolveGbaAnimState, palette shading) have zero DOM/WebGL
// dependencies so they run directly in Node unit tests.
// Supports both the built-in 16-bit modular pixel renderer (32x44 integer pixel grid + 1px dark outline)
// and hot-swapping external Aseprite/PNG Sprite Sheets via setExternalSpriteSheet().

import { ACTION_IDS, BALL_RADIUS, clamp, lerp } from './kinematics3d.js';

export const GBA_SPRITE_W = 32;
export const GBA_SPRITE_H = 44;

// Roster-deterministic skin & hair palettes (16-bit warm GBA tones)
const SKIN_PALETTES = [
  { base: '#f4c7a1', shadow: '#d49a6e', hi: '#ffe0c4' },
  { base: '#d99b6c', shadow: '#b37246', hi: '#f0b88b' },
  { base: '#a86b43', shadow: '#7d4928', hi: '#c7885e' },
  { base: '#78462a', shadow: '#522c18', hi: '#965d3d' },
  { base: '#eab48a', shadow: '#c5875c', hi: '#fcd0ad' },
];

const HAIR_COLORS = ['#1d1824', '#3b2418', '#5c3a21', '#26202e', '#784824'];

// Physical stature templates by position (PG, SG, SF, PF, C)
const GBA_SLOT_STATURE = [
  { hScale: 0.93, wScale: 0.92, torsoW: 10, legH: 12 }, // PG
  { hScale: 0.98, wScale: 0.97, torsoW: 11, legH: 13 }, // SG
  { hScale: 1.01, wScale: 1.00, torsoW: 11, legH: 13 }, // SF
  { hScale: 1.06, wScale: 1.07, torsoW: 12, legH: 14 }, // PF
  { hScale: 1.11, wScale: 1.12, torsoW: 13, legH: 14 }, // C
];

// 3x5 pixel bitmap font for crisp GBA jersey numbers
const DIGIT_3X5 = {
  '0': ['111', '101', '101', '101', '111'],
  '1': ['010', '110', '010', '010', '111'],
  '2': ['111', '001', '111', '100', '111'],
  '3': ['111', '001', '111', '001', '111'],
  '4': ['101', '101', '111', '001', '001'],
  '5': ['111', '100', '111', '001', '111'],
  '6': ['111', '100', '111', '101', '111'],
  '7': ['111', '001', '010', '010', '010'],
  '8': ['111', '101', '111', '101', '111'],
  '9': ['111', '101', '111', '001', '111'],
};

function parseHexRgb(hex) {
  const s = String(hex || '#1d4ed8').replace('#', '');
  const n = parseInt(s.length === 3 ? s.split('').map((c) => c + c).join('') : s, 16);
  return { r: (n >> 16) & 255, g: (n >> 8) & 255, b: n & 255 };
}

function shadeHex(hex, factor) {
  const { r, g, b } = parseHexRgb(hex);
  const cr = clamp(Math.round(r * factor), 0, 255);
  const cg = clamp(Math.round(g * factor), 0, 255);
  const cb = clamp(Math.round(b * factor), 0, 255);
  return `rgb(${cr},${cg},${cb})`;
}

/**
 * Pure camera-relative 4-direction sprite view resolver (HD-2D billboard orientation).
 * Three.js world coordinates: player forward = (cos(facing), -sin(facing)), right = (sin(facing), cos(facing)).
 * Returns { dir: 'front' | 'back' | 'side', flipX: boolean } where flipX=true means facing screen-left.
 */
export function resolveSpriteViewDir(playerFacing, camX, camZ, playerX, playerZ) {
  const toCamX = camX - playerX;
  const toCamZ = camZ - playerZ;
  const dist = Math.hypot(toCamX, toCamZ);
  if (dist < 1e-4) return { dir: 'front', flipX: false };

  const cosF = Math.cos(playerFacing || 0);
  const sinF = Math.sin(playerFacing || 0);
  const dotFwd = (toCamX * cosF + toCamZ * (-sinF)) / dist;
  const dotRight = (toCamX * sinF + toCamZ * cosF) / dist;

  if (dotFwd > 0.56) {
    return { dir: 'front', flipX: false };
  }
  if (dotFwd < -0.56) {
    return { dir: 'back', flipX: false };
  }
  // Camera on player's right (dotRight > 0) => player faces screen-right (flipX = false)
  // Camera on player's left (dotRight < 0) => player faces screen-left (flipX = true)
  return { dir: 'side', flipX: dotRight < 0 };
}

/**
 * Pure M12-M14 pose -> quantized GBA 16-bit animation state mapper.
 * Quantizes continuous stridePhase and dribble bounce01 into crisp GBA keyframe indices.
 */
export function resolveGbaAnimState(pose) {
  const tech = pose.technique || 'idle_relaxed';
  const speed = pose.speed || 0;
  const airborne = Boolean(pose.airborne);
  const strideFrame = Math.floor((((pose.stridePhase || 0) / (Math.PI * 0.5)) % 4 + 4) % 4);
  const bc = pose.ballControl || { mode: 'none', bounce01: 0, dribbleHandBlend: 1 };
  const dribFrame = bc.bounce01 > 0.72 ? 0 : bc.bounce01 > 0.36 ? 1 : 2; // 0=palm apex, 1=push, 2=low pound

  if (tech === 'one_hand_tomahawk' || tech === 'windmill_fastbreak') {
    return { anim: 'dunk_tomahawk', frame: airborne ? 1 : 0, crouch: 0, lean: 1 };
  }
  if (tech === 'two_hand_power_dunk' || tech === 'putback_dunk') {
    return { anim: 'dunk_two_hand', frame: airborne ? 1 : 0, crouch: 0, lean: 1 };
  }
  if (
    tech === 'finger_roll' ||
    tech === 'euro_step_layup' ||
    tech === 'reverse_layup' ||
    tech === 'acrobatic_contact_layup' ||
    tech === 'floater_runner'
  ) {
    return { anim: 'layup', frame: airborne ? 1 : 0, crouch: 0, lean: 1 };
  }
  if (tech === 'fadeaway' || tech === 'stepback_three') {
    return { anim: 'shoot_fade', frame: airborne ? 1 : 0, crouch: 0, lean: -1 };
  }
  if (tech === 'catch_and_shoot' || tech === 'pullup_jumper') {
    return { anim: 'shoot', frame: airborne ? 1 : 0, crouch: 0, lean: 0 };
  }
  if (tech === 'pump_fake_or_prep' || tech === 'free_throw_routine' || tech === 'step_back_gather' || tech === 'triple_threat_jab') {
    return { anim: 'gather', frame: 0, crouch: 1, lean: 0 };
  }
  if (
    tech === 'chest_pass' ||
    tech === 'bounce_pass' ||
    tech === 'lob_skip_pass' ||
    tech === 'pocket_pass' ||
    tech === 'outlet_baseball_pass' ||
    tech === 'behind_the_back_pass' ||
    tech === 'no_look_pass'
  ) {
    return { anim: 'pass', frame: tech === 'bounce_pass' ? 1 : 0, crouch: tech === 'bounce_pass' ? 1 : 0, lean: 1 };
  }
  if (tech === 'wide_wall_screen' || tech === 'slip_screen') {
    return { anim: 'screen', frame: 0, crouch: 1, lean: 0 };
  }
  if (tech === 'seal_boxout') {
    return { anim: 'boxout', frame: 0, crouch: 2, lean: 0 };
  }
  if (tech === 'vertical_block_jump' || tech === 'chase_down_block' || tech === 'standing_contest') {
    return { anim: 'block', frame: airborne ? 1 : 0, crouch: 0, lean: 0 };
  }
  if (tech === 'two_hand_snatch' || tech === 'aerial_catch' || tech === 'one_hand_tip' || tech === 'catch_reach') {
    return { anim: 'rebound', frame: airborne ? 1 : 0, crouch: airborne ? 0 : 1, lean: 0 };
  }
  if (tech === 'mirror_slide' || tech === 'hand_in_face_pressure' || tech === 'closeout_chop' || tech === 'flyby_overshoot') {
    return {
      anim: 'defend',
      frame: speed > 0.4 ? (strideFrame % 2) : 0,
      crouch: 2,
      lean: 0,
    };
  }
  if (tech === 'screen_hit_recoil') {
    return { anim: 'recoil', frame: 0, crouch: 1, lean: -1 };
  }
  if (tech === 'power_backdown' || tech === 'post_faceup') {
    return { anim: 'post', frame: strideFrame % 2, crouch: 2, lean: 1 };
  }
  if (bc.mode === 'dribble' || tech === 'crossover' || tech === 'hesitation_dribble' || tech === 'protect_dribble' || tech === 'retreat_dribble' || tech === 'speed_burst_drive') {
    return {
      anim: tech === 'crossover' ? 'crossover' : 'dribble',
      frame: (strideFrame % 2) * 3 + dribFrame,
      crouch: tech === 'hesitation_dribble' ? 1 : 2,
      lean: tech === 'retreat_dribble' ? -1 : 1,
      dribFrame,
      strideFrame,
      dribRight: bc.dribbleHandBlend >= 0,
    };
  }
  if (speed > 0.55) {
    return {
      anim: speed > 3.2 ? 'sprint' : 'jog',
      frame: strideFrame,
      crouch: speed > 3.2 ? 1 : 0,
      lean: speed > 3.2 ? 1 : 0,
      strideFrame,
    };
  }
  return { anim: 'idle', frame: 0, crouch: 0, lean: 0, strideFrame: 0 };
}

/**
 * Draw a crisp 32x44 16-bit GBA pixel basketball player onto an offscreen canvas,
 * followed by a 4-neighbor 1px dark outline pass (#161220) for authentic handheld clarity.
 */
export function renderGbaPlayerPixels(ctx, {
  dir = 'side',
  flipX = false,
  animState = { anim: 'idle', frame: 0, crouch: 0, lean: 0 },
  primary = '#1d4ed8',
  accent = '#93c5fd',
  text = '#ffffff',
  jersey = '1',
  slotPos = 2,
  rosterSeed = 0,
}) {
  const W = GBA_SPRITE_W;
  const H = GBA_SPRITE_H;
  ctx.clearRect(0, 0, W, H);

  const skin = SKIN_PALETTES[Math.abs(rosterSeed) % SKIN_PALETTES.length];
  const hair = HAIR_COLORS[Math.abs(rosterSeed * 3 + 1) % HAIR_COLORS.length];
  const hairStyle = Math.abs(rosterSeed) % 4; // 0=fade, 1=afro, 2=spiky, 3=buzz
  const stature = GBA_SLOT_STATURE[slotPos % 5] || GBA_SLOT_STATURE[2];

  const jBase = primary;
  const jDark = shadeHex(primary, 0.72);
  const jHi = shadeHex(primary, 1.24);
  const sDark = shadeHex(primary, 0.64);
  const shoeMain = '#f8fafc';
  const shoeSole = '#94a3b8';

  const px = (x, y, w, h, col) => {
    ctx.fillStyle = col;
    ctx.fillRect(Math.round(x), Math.round(y), Math.round(w), Math.round(h));
  };

  ctx.save();
  if (flipX) {
    ctx.translate(W, 0);
    ctx.scale(-1, 1);
  }

  const { anim, frame = 0, crouch = 0, lean = 0, dribFrame = 0, strideFrame = 0 } = animState;
  const isAir =
    (anim === 'dunk_tomahawk' || anim === 'dunk_two_hand' || anim === 'layup' || anim === 'shoot' || anim === 'shoot_fade' || anim === 'block' || anim === 'rebound') &&
    frame === 1;

  // Vertical anchor (feet near y = 41 when grounded, lifted slightly when crouching/airborne)
  const bob = (anim === 'sprint' || anim === 'jog' || anim === 'dribble' || anim === 'crossover')
    ? (strideFrame % 2 === 1 ? -1 : 0)
    : 0;
  const baseY = 41 - (isAir ? 2 : 0) + bob;
  const crouchPx = crouch;
  const cx = 16 + (dir === 'side' ? lean : 0);

  const legH = stature.legH - crouchPx;
  const hipY = baseY - legH;
  const torsoH = 11;
  const torsoW = dir === 'side' ? Math.max(7, stature.torsoW - 3) : stature.torsoW;
  const torsoTop = hipY - torsoH;
  const headY = torsoTop - 9;

  // --- 1. LEGS & SNEAKERS ---
  const drawLeg = (hipX, footX, footY, isBack) => {
    const legSkin = isBack ? skin.shadow : skin.base;
    const shortCol = isBack ? sDark : jDark;
    const midX = Math.round((hipX + footX) * 0.5) + (dir === 'side' ? 1 : 0);
    const midY = Math.round((hipY + footY) * 0.5);
    // Shorts thigh
    px(hipX - 2, hipY, 4, Math.max(3, midY - hipY + 1), shortCol);
    // Shin
    px(midX - 1, midY, 3, Math.max(3, footY - midY), legSkin);
    // Sneaker
    const shoeW = dir === 'side' ? 5 : 4;
    const shoeX = dir === 'side' ? footX - 1 : footX - 2;
    px(shoeX, footY - 2, shoeW, 2, shoeMain);
    px(shoeX, footY, shoeW, 1, shoeSole);
    px(shoeX + (dir === 'side' ? 2 : 1), footY - 2, 1, 1, accent);
  };

  let lFootX = cx - 3;
  let rFootX = cx + 3;
  let lFootY = baseY;
  let rFootY = baseY;

  if (isAir) {
    if (anim === 'layup') {
      lFootX = cx - 3; lFootY = baseY - 1;
      rFootX = cx + 4; rFootY = baseY - 5; // Lead knee driven up
    } else if (anim === 'shoot_fade') {
      lFootX = cx - 4; lFootY = baseY - 2;
      rFootX = cx + 5; rFootY = baseY - 3; // Fadeaway kick-out
    } else {
      lFootX = cx - 3; lFootY = baseY - 3;
      rFootX = cx + 3; rFootY = baseY - 3; // Athletic tuck
    }
  } else if (anim === 'screen' || anim === 'boxout' || anim === 'defend') {
    const spread = anim === 'screen' ? 5 : 4;
    const shift = (anim === 'defend' && frame === 1) ? 1 : 0;
    lFootX = cx - spread + shift;
    rFootX = cx + spread + shift;
  } else if (anim === 'sprint' || anim === 'jog' || anim === 'dribble' || anim === 'crossover' || anim === 'post') {
    const amp = anim === 'sprint' ? 5 : anim === 'dribble' || anim === 'crossover' ? 4 : 3;
    if (strideFrame === 0) {
      lFootX = cx - amp; rFootX = cx + amp; rFootY = baseY - 2;
    } else if (strideFrame === 1) {
      lFootX = cx - 1; rFootX = cx + 1; lFootY = baseY - 1;
    } else if (strideFrame === 2) {
      lFootX = cx + amp; rFootX = cx - amp; lFootY = baseY - 2;
    } else {
      lFootX = cx + 1; rFootX = cx - 1; rFootY = baseY - 1;
    }
  }

  drawLeg(cx - (dir === 'side' ? 1 : 2), lFootX, lFootY, true);
  drawLeg(cx + (dir === 'side' ? 1 : 2), rFootX, rFootY, false);

  // --- 2. BACK ARM (behind torso in side view) ---
  const shY = torsoTop + 2;
  const drawArm = (sx, sy, rawHx, rawHy, isBack) => {
    // Clamp centers inside [3, W-4] x [3, H-4] so painted pixels stay in [2, W-3] x [2, H-3]
    // guaranteeing a full 4-neighbor 1px dark outline within [1, W-2] x [1, H-2]
    const hx = clamp(Math.round(rawHx), 3, W - 4);
    const hy = clamp(Math.round(rawHy), 3, H - 4);
    const col = isBack ? skin.shadow : skin.base;
    const steps = Math.max(Math.abs(hx - sx), Math.abs(hy - sy), 1);
    for (let i = 0; i <= steps; i++) {
      const t = i / steps;
      const ax = clamp(Math.round(lerp(sx, hx, t)), 3, W - 4);
      const ay = clamp(Math.round(lerp(sy, hy, t)), 3, H - 4);
      px(ax - 1, ay - 1, 2, 2, col);
    }
    px(hx - 1, hy - 1, 3, 2, isBack ? skin.shadow : skin.hi);
  };

  // Compute hand pixel coordinates by animation state
  let rHx = cx + (dir === 'side' ? 5 : 6);
  let rHy = shY + 6;
  let lHx = cx + (dir === 'side' ? -3 : -6);
  let lHy = shY + 6;

  if (anim === 'dunk_tomahawk') {
    rHx = cx + (dir === 'side' ? -2 : 4);
    rHy = headY - 4;
    lHx = cx + (dir === 'side' ? 4 : -6);
    lHy = shY + 5;
  } else if (anim === 'dunk_two_hand') {
    rHx = cx + (dir === 'side' ? 4 : 3);
    rHy = headY - 4;
    lHx = cx + (dir === 'side' ? 1 : -3);
    lHy = headY - 4;
  } else if (anim === 'layup') {
    rHx = cx + (dir === 'side' ? 6 : 4);
    rHy = headY - 3;
    lHx = cx + (dir === 'side' ? -2 : -5);
    lHy = shY + 4;
  } else if (anim === 'shoot' || anim === 'shoot_fade') {
    rHx = cx + (dir === 'side' ? 4 : 3);
    rHy = headY - 3;
    lHx = cx + (dir === 'side' ? 2 : -2);
    lHy = headY;
  } else if (anim === 'gather') {
    rHx = cx + (dir === 'side' ? 5 : 3);
    rHy = shY + 1;
    lHx = cx + (dir === 'side' ? 4 : -3);
    lHy = shY + 2;
  } else if (anim === 'pass') {
    rHx = cx + (dir === 'side' ? 8 : 4);
    rHy = shY + (frame === 1 ? 5 : 2);
    lHx = cx + (dir === 'side' ? 7 : -4);
    lHy = shY + (frame === 1 ? 5 : 2);
  } else if (anim === 'dribble' || anim === 'crossover') {
    const pushY = dribFrame === 0 ? shY + 4 : dribFrame === 1 ? shY + 7 : shY + 9;
    rHx = cx + (dir === 'side' ? 6 : (anim === 'crossover' ? 2 : 5));
    rHy = pushY;
    lHx = cx + (dir === 'side' ? -3 : -6);
    lHy = shY + 4;
  } else if (anim === 'screen') {
    // Arms crossed over chest
    rHx = cx - 2; rHy = shY + 4;
    lHx = cx + 2; lHy = shY + 4;
  } else if (anim === 'boxout' || anim === 'defend') {
    rHx = cx + (dir === 'side' ? 6 : 7);
    rHy = shY + (anim === 'defend' ? 1 : 4);
    lHx = cx + (dir === 'side' ? -4 : -7);
    lHy = shY + 3;
  } else if (anim === 'block' || anim === 'rebound') {
    rHx = cx + (dir === 'side' ? 4 : 4);
    rHy = headY - 4;
    lHx = cx + (dir === 'side' ? 1 : -4);
    lHy = headY - 3;
  } else if (anim === 'sprint' || anim === 'jog') {
    const sw = (strideFrame % 2 === 0 ? 1 : -1) * (anim === 'sprint' ? 4 : 2);
    rHx = cx + (dir === 'side' ? sw : 6);
    rHy = shY + 5 - Math.abs(sw) * 0.4;
    lHx = cx + (dir === 'side' ? -sw : -6);
    lHy = shY + 5 - Math.abs(sw) * 0.4;
  }

  if (dir === 'side') {
    drawArm(cx - 1, shY, lHx, lHy, true);
  }

  // --- 3. JERSEY TORSO & SHORTS WAISTBAND ---
  const tLeft = Math.round(cx - torsoW / 2);
  px(tLeft, torsoTop, torsoW, torsoH, jBase);
  // Cel shading highlight & shadow
  px(tLeft, torsoTop, 2, torsoH, jHi);
  px(tLeft + torsoW - 2, torsoTop, 2, torsoH, jDark);
  // Side accent stripes & collar
  px(tLeft, torsoTop + 1, 1, torsoH - 2, accent);
  px(tLeft + torsoW - 1, torsoTop + 1, 1, torsoH - 2, accent);
  px(cx - 2, torsoTop, 4, 1, accent);
  // Shorts waistband
  px(tLeft - 1, hipY - 1, torsoW + 2, 3, jDark);
  px(tLeft - 1, hipY - 1, torsoW + 2, 1, accent);

  // Crisp 3x5 jersey number on front/back views
  if (dir !== 'side') {
    const numStr = String(jersey ?? '1').slice(-2);
    const totalW = numStr.length * 4 - 1;
    let nx = Math.round(cx - totalW / 2);
    const ny = torsoTop + 3;
    for (const ch of numStr) {
      const glyph = DIGIT_3X5[ch];
      if (!glyph) continue;
      for (let ry = 0; ry < 5; ry++) {
        for (let rx = 0; rx < 3; rx++) {
          if (glyph[ry][rx] === '1') px(nx + rx, ny + ry, text);
        }
      }
      nx += 4;
    }
  }

  // --- 4. HEAD, HAIR, HEADBAND & FACE ---
  const headW = 8;
  const headH = 8;
  const hLeft = Math.round(cx - headW / 2);
  px(hLeft, headY, headW, headH, skin.base);
  px(hLeft, headY, 2, headH - 1, skin.hi);
  px(hLeft + headW - 2, headY + 1, 2, headH - 1, skin.shadow);

  // Hair cap
  if (hairStyle === 1) {
    // Classic GBA mini-afro
    px(hLeft - 1, headY - 2, headW + 2, 4, hair);
    if (dir === 'back') px(hLeft, headY + 2, headW, 4, hair);
  } else if (hairStyle === 2) {
    // Spiky top
    px(hLeft, headY - 1, headW, 3, hair);
    px(hLeft + 1, headY - 2, 2, 1, hair);
    px(hLeft + 5, headY - 2, 2, 1, hair);
    if (dir === 'back') px(hLeft, headY + 2, headW, 3, hair);
  } else {
    // Clean fade / buzz
    px(hLeft, headY - 1, headW, 2, hair);
    if (dir === 'back') px(hLeft, headY + 1, headW, 4, hair);
    else if (dir === 'side') px(hLeft, headY + 1, 3, 3, hair);
  }

  // Team accent headband
  px(hLeft, headY + 1, headW, 2, accent);

  // Expressive GBA pixel eyes
  if (dir === 'front') {
    px(cx - 2, headY + 4, 1, 2, '#14101c');
    px(cx + 1, headY + 4, 1, 2, '#14101c');
  } else if (dir === 'side') {
    px(cx + 2, headY + 4, 1, 2, '#14101c');
  }

  // --- 5. FRONT ARM(S) ---
  if (dir !== 'side') {
    drawArm(tLeft, shY, lHx, lHy, false);
    drawArm(tLeft + torsoW - 1, shY, rHx, rHy, false);
  } else {
    drawArm(cx + 1, shY, rHx, rHy, false);
  }

  ctx.restore();

  // --- 6. AUTOMATIC 1PX CRISP GBA DARK OUTLINE PASS (#161220) ---
  const img = ctx.getImageData(0, 0, W, H);
  const d = img.data;
  const outlineMask = new Uint8Array(W * H);
  for (let y = 1; y < H - 1; y++) {
    for (let x = 1; x < W - 1; x++) {
      const idx = (y * W + x) * 4;
      if (d[idx + 3] > 0) continue;
      if (
        d[((y - 1) * W + x) * 4 + 3] > 0 ||
        d[((y + 1) * W + x) * 4 + 3] > 0 ||
        d[(y * W + (x - 1)) * 4 + 3] > 0 ||
        d[(y * W + (x + 1)) * 4 + 3] > 0
      ) {
        outlineMask[y * W + x] = 1;
      }
    }
  }
  for (let i = 0; i < W * H; i++) {
    if (outlineMask[i]) {
      const o = i * 4;
      d[o] = 22;
      d[o + 1] = 18;
      d[o + 2] = 32;
      d[o + 3] = 255;
    }
  }
  ctx.putImageData(img, 0, 0);
}

/**
 * Create a 4-frame 16x16 pixel-art GBA basketball texture atlas (NearestFilter, crisp 1px outline).
 */
export function createPixelBallTexture(THREE, frameIdx = 0) {
  const S = 16;
  const canvas = document.createElement('canvas');
  canvas.width = S;
  canvas.height = S;
  const ctx = canvas.getContext('2d');
  ctx.imageSmoothingEnabled = false;

  const cx = 7.5;
  const cy = 7.5;
  const r = 5.6;
  const img = ctx.createImageData(S, S);
  const d = img.data;

  const setPx = (x, y, rC, gC, bC, aC = 255) => {
    if (x < 0 || x >= S || y < 0 || y >= S) return;
    const o = (y * S + x) * 4;
    d[o] = rC; d[o + 1] = gC; d[o + 2] = bC; d[o + 3] = aC;
  };

  const seamShift = (frameIdx % 4) - 1.5;
  for (let y = 0; y < S; y++) {
    for (let x = 0; x < S; x++) {
      const dx = x - cx;
      const dy = y - cy;
      const dist = Math.hypot(dx, dy);
      if (dist <= r) {
        // 2-tone cel shaded GBA orange basketball
        if (dx + dy < -2.4) setPx(x, y, 253, 186, 116); // Highlight
        else if (dx + dy > 2.6) setPx(x, y, 194, 65, 12); // Shadow
        else setPx(x, y, 249, 115, 22); // Base orange

        // Rotating pixel seam lines
        if (Math.abs(dy - seamShift * 0.7) < 0.65 || Math.abs(dx - seamShift * 0.9) < 0.65) {
          setPx(x, y, 74, 28, 12);
        }
      } else if (dist <= r + 1.15) {
        setPx(x, y, 22, 18, 32); // 1px crisp dark outline
      }
    }
  }
  ctx.putImageData(img, 0, 0);

  const tex = new THREE.CanvasTexture(canvas);
  tex.colorSpace = THREE.SRGBColorSpace;
  tex.magFilter = THREE.NearestFilter;
  tex.minFilter = THREE.NearestFilter;
  tex.generateMipmaps = false;
  tex.needsUpdate = true;
  return tex;
}

/**
 * Create a crisp HD-2D 16-bit pixelated hardwood court texture (NearestFilter, warm GBA palette).
 */
export function createPixelHardwoodCourtTexture(THREE, geom) {
  const w = 512;
  const h = 272;
  const canvas = document.createElement('canvas');
  canvas.width = w;
  canvas.height = h;
  const ctx = canvas.getContext('2d');
  ctx.imageSmoothingEnabled = false;

  // Warm 16-bit GBA hardwood planks
  ctx.fillStyle = '#d4a366';
  ctx.fillRect(0, 0, w, h);
  const plankRows = 34;
  const rowH = Math.floor(h / plankRows);
  for (let r = 0; r < plankRows; r++) {
    const y0 = r * rowH;
    const tone = (r % 3 === 0) ? '#d9aa6c' : (r % 3 === 1) ? '#cf9d5e' : '#c69354';
    ctx.fillStyle = tone;
    ctx.fillRect(0, y0, w, rowH);
    ctx.fillStyle = '#9c6c38';
    ctx.fillRect(0, y0 + rowH - 1, w, 1);
    // Staggered plank end-joints
    const offset = (r * 37) % 64;
    for (let x = offset; x < w; x += 64) {
      ctx.fillRect(x, y0, 1, rowH);
    }
  }

  const halfL = geom.length / 2;
  const halfW = geom.width / 2;
  const toX = (mx) => Math.round(((mx + halfL) / geom.length) * w);
  const toY = (my) => Math.round(((halfW - my) / geom.width) * h);
  const sx = w / geom.length;
  const sy = h / geom.width;

  const paintW = geom.freeThrow;
  const paintH = geom.lane;
  ctx.fillStyle = 'rgba(29, 78, 216, 0.34)';
  ctx.fillRect(toX(-halfL), toY(paintH / 2), Math.round(paintW * sx), Math.round(paintH * sy));
  ctx.fillStyle = 'rgba(220, 38, 38, 0.34)';
  ctx.fillRect(toX(halfL - paintW), toY(paintH / 2), Math.round(paintW * sx), Math.round(paintH * sy));

  ctx.strokeStyle = '#fffbeb';
  ctx.lineWidth = 2;
  ctx.strokeRect(2, 2, w - 4, h - 4);
  ctx.beginPath();
  ctx.moveTo(toX(0), 2);
  ctx.lineTo(toX(0), h - 2);
  ctx.stroke();

  ctx.beginPath();
  ctx.arc(toX(0), toY(0), Math.round(1.83 * sx), 0, Math.PI * 2);
  ctx.stroke();

  ctx.strokeRect(toX(-halfL), toY(paintH / 2), Math.round(paintW * sx), Math.round(paintH * sy));
  ctx.strokeRect(toX(halfL - paintW), toY(paintH / 2), Math.round(paintW * sx), Math.round(paintH * sy));

  for (const dir of [-1, 1]) {
    const ftX = dir * (halfL - paintW);
    ctx.beginPath();
    ctx.arc(toX(ftX), toY(0), Math.round(1.83 * sx), 0, Math.PI * 2);
    ctx.stroke();

    const rimX = dir * (halfL - geom.rim);
    const r3 = geom.three;
    const cornerY = geom.corner;
    const cornerDx = Math.sqrt(Math.max(0.01, r3 * r3 - cornerY * cornerY));
    const cornerX = rimX - dir * cornerDx;
    ctx.beginPath();
    ctx.moveTo(toX(dir * halfL), toY(cornerY));
    ctx.lineTo(toX(cornerX), toY(cornerY));
    ctx.moveTo(toX(dir * halfL), toY(-cornerY));
    ctx.lineTo(toX(cornerX), toY(-cornerY));
    ctx.stroke();

    const startAng = dir > 0 ? Math.PI - Math.asin(cornerY / r3) : -Math.asin(cornerY / r3);
    const endAng = dir > 0 ? Math.PI + Math.asin(cornerY / r3) : Math.asin(cornerY / r3);
    ctx.beginPath();
    ctx.arc(toX(rimX), toY(0), Math.round(r3 * sx), startAng, endAng);
    ctx.stroke();
  }

  const tex = new THREE.CanvasTexture(canvas);
  tex.colorSpace = THREE.SRGBColorSpace;
  tex.magFilter = THREE.NearestFilter;
  tex.minFilter = THREE.NearestFilter;
  tex.generateMipmaps = false;
  tex.needsUpdate = true;
  return tex;
}

/**
 * HD-2D GBA Pixel Sprite Rig (Route A):
 * Renders a crisp Nearest-Neighbor 32x44 16-bit pixel basketball player billboard on the 3D court,
 * with camera-relative 4-direction orientation, elliptical ground shadow/ring, screen wall indicator,
 * exact world-space hand sockets for BallCoupler, and external PNG Sprite Sheet hot-swap support.
 */
export class GbaPixelSpriteRig {
  constructor(THREE, { primary = '#1d4ed8', accent = '#93c5fd', text = '#ffffff', jersey = '1', slotPos = 2 } = {}) {
    this.THREE = THREE;
    this.slotPos = slotPos % 5;
    const st = GBA_SLOT_STATURE[this.slotPos] || GBA_SLOT_STATURE[2];
    this.heightScale = st.hScale;
    this.widthScale = st.wScale;

    this.primary = primary;
    this.accent = accent;
    this.text = text;
    this.jersey = String(jersey);
    this.rosterSeed = slotPos;
    this.externalSheet = null;

    this.root = new THREE.Group();

    // Crisp dark elliptical pixel drop shadow on the hardwood
    const shadowGeo = new THREE.CircleGeometry(0.32, 16);
    shadowGeo.rotateX(-Math.PI / 2);
    this.shadowMat = new THREE.MeshBasicMaterial({
      color: 0x0f172a,
      transparent: true,
      opacity: 0.42,
      depthWrite: false,
    });
    this.shadow = new THREE.Mesh(shadowGeo, this.shadowMat);
    this.shadow.position.y = 0.012;
    this.shadow.scale.set(0.85 * this.widthScale, 1, 1.05 * this.widthScale);
    this.root.add(this.shadow);

    // Subtle team-colored elliptical floor indicator ring
    const ringGeo = new THREE.RingGeometry(0.28, 0.35, 24);
    ringGeo.rotateX(-Math.PI / 2);
    this.ringMat = new THREE.MeshBasicMaterial({
      color: primary,
      transparent: true,
      opacity: 0.72,
      side: THREE.DoubleSide,
      depthWrite: false,
    });
    this.ring = new THREE.Mesh(ringGeo, this.ringMat);
    this.ring.position.y = 0.016;
    this.ringBaseScaleX = 0.78 * this.widthScale;
    this.ringBaseScaleZ = 1.04 * this.widthScale;
    this.ring.scale.set(this.ringBaseScaleX, 1, this.ringBaseScaleZ);
    this.root.add(this.ring);

    // Planted screen wide-wall shield arc
    const shieldGeo = new THREE.RingGeometry(0.44, 0.54, 20, 1, -Math.PI * 0.42, Math.PI * 0.84);
    shieldGeo.rotateX(-Math.PI / 2);
    this.shieldMat = new THREE.MeshBasicMaterial({
      color: 0xfacc15,
      transparent: true,
      opacity: 0.88,
      side: THREE.DoubleSide,
    });
    this.screenShield = new THREE.Mesh(shieldGeo, this.shieldMat);
    this.screenShield.position.y = 0.022;
    this.screenShield.visible = false;
    this.root.add(this.screenShield);

    // Offscreen 32x44 pixel canvas & NearestFilter texture
    this.canvas = document.createElement('canvas');
    this.canvas.width = GBA_SPRITE_W;
    this.canvas.height = GBA_SPRITE_H;
    this.ctx = this.canvas.getContext('2d', { willReadFrequently: true });
    this.ctx.imageSmoothingEnabled = false;

    this.tex = new THREE.CanvasTexture(this.canvas);
    this.tex.colorSpace = THREE.SRGBColorSpace;
    this.tex.magFilter = THREE.NearestFilter;
    this.tex.minFilter = THREE.NearestFilter;
    this.tex.generateMipmaps = false;

    this.spriteMat = new THREE.SpriteMaterial({
      map: this.tex,
      transparent: true,
      alphaTest: 0.15,
    });
    this.sprite = new THREE.Sprite(this.spriteMat);
    this.sprite.center.set(0.5, 0.04); // Feet anchored directly on floor
    this.spriteWorldH = 2.02 * this.heightScale;
    this.spriteWorldW = this.spriteWorldH * (GBA_SPRITE_W / GBA_SPRITE_H);
    this.sprite.scale.set(this.spriteWorldW, this.spriteWorldH, 1);
    this.root.add(this.sprite);

    this._lastFrameKey = '';
    this._lastPose = null;
    this._wRight = new THREE.Vector3();
    this._wLeft = new THREE.Vector3();
    this._wTorso = new THREE.Vector3();
    this._wForward = new THREE.Vector3();
    this._worldSockets = {
      right: this._wRight,
      left: this._wLeft,
      torso: this._wTorso,
      forward: this._wForward,
    };
  }

  /**
   * Hot-swap an external PNG Sprite Sheet (e.g. Aseprite export) without changing engine code.
   * @param {{ image: HTMLImageElement|HTMLCanvasElement, frameW: number, frameH: number, mapFrame?: (viewDir: string, animState: object) => { col: number, row: number } } | null} sheet
   */
  setExternalSpriteSheet(sheet) {
    this.externalSheet = sheet || null;
    this._lastFrameKey = '';
  }

  setTeamStyle({ primary, accent, text = '#ffffff', jersey, rosterIdx = null }) {
    const nextJ = String(jersey ?? this.jersey);
    const nextSeed = Number.isInteger(rosterIdx) ? rosterIdx : this.rosterSeed;
    if (
      this.primary === primary &&
      this.accent === accent &&
      this.text === text &&
      this.jersey === nextJ &&
      this.rosterSeed === nextSeed
    ) {
      return;
    }
    this.primary = primary;
    this.accent = accent;
    this.text = text;
    this.jersey = nextJ;
    this.rosterSeed = nextSeed;
    this.ringMat.color.set(primary);
    this._lastFrameKey = '';
  }

  update(pose, _dt = 0, cameraPos = null) {
    this._lastPose = pose;
    const worldX = pose.x;
    const worldZ = -pose.y;
    const jumpZ = pose.z || 0;

    this.root.position.set(worldX, 0, worldZ);
    this.ring.rotation.y = pose.facing || 0;
    this.screenShield.rotation.y = pose.facing || 0;
    this.screenShield.visible = Boolean(pose.plantedScreen);

    this.sprite.position.y = jumpZ;
    // Shrink & soften ground shadow as player jumps higher
    const shScale = clamp(1.0 - jumpZ * 0.35, 0.55, 1.0);
    this.shadow.scale.set(0.85 * this.widthScale * shScale, 1, 1.05 * this.widthScale * shScale);
    this.shadowMat.opacity = clamp(0.42 - jumpZ * 0.22, 0.14, 0.42);

    const ringScale = pose.isOwner ? 1.15 : 1.0 + (pose.ringPulse || 0) * 0.10;
    this.ring.scale.set(this.ringBaseScaleX * ringScale, 1, this.ringBaseScaleZ * ringScale);
    this.ringMat.opacity = pose.isOwner ? 0.94 : 0.55;

    const camX = cameraPos ? cameraPos.x : worldX;
    const camZ = cameraPos ? cameraPos.z : worldZ + 18;
    const view = resolveSpriteViewDir(pose.facing || 0, camX, camZ, worldX, worldZ);
    const animState = resolveGbaAnimState(pose);

    const extImg = this.externalSheet && this.externalSheet.image;
    const extReady = Boolean(extImg && (!('complete' in extImg) || (extImg.complete && extImg.naturalWidth > 0)));
    const frameKey = `${this.primary}|${this.jersey}|${this.rosterSeed}|${view.dir}|${view.flipX ? 1 : 0}|${animState.anim}|${animState.frame}|${extReady ? 'ext' : 'int'}`;
    if (frameKey !== this._lastFrameKey) {
      this._lastFrameKey = frameKey;
      if (extReady) {
        this._drawExternalFrame(view, animState);
      } else {
        renderGbaPlayerPixels(this.ctx, {
          dir: view.dir,
          flipX: view.flipX,
          animState,
          primary: this.primary,
          accent: this.accent,
          text: this.text,
          jersey: this.jersey,
          slotPos: this.slotPos,
          rosterSeed: this.rosterSeed,
        });
      }
      this.tex.needsUpdate = true;
    }
  }

  _drawExternalFrame(view, animState) {
    const sh = this.externalSheet;
    const fw = sh.frameW || GBA_SPRITE_W;
    const fh = sh.frameH || GBA_SPRITE_H;
    const mapped = typeof sh.mapFrame === 'function' ? sh.mapFrame(view.dir, animState) : { col: animState.frame || 0, row: 0 };
    const sx = (mapped.col || 0) * fw;
    const sy = (mapped.row || 0) * fh;
    this.ctx.clearRect(0, 0, GBA_SPRITE_W, GBA_SPRITE_H);
    this.ctx.save();
    if (view.flipX) {
      this.ctx.translate(GBA_SPRITE_W, 0);
      this.ctx.scale(-1, 1);
    }
    this.ctx.drawImage(sh.image, sx, sy, fw, fh, 0, 0, GBA_SPRITE_W, GBA_SPRITE_H);
    this.ctx.restore();
  }

  /**
   * Exact world-space hand & torso socket positions derived from pose + facing
   * so BallCoupler locks the pixel basketball seamlessly to the pixel player's hands.
   */
  getHandWorldSockets() {
    const pose = this._lastPose;
    if (!pose) return this._worldSockets;
    const f = pose.facing || 0;
    const cosF = Math.cos(f);
    const sinF = Math.sin(f);
    const wx = pose.x;
    const wz = -pose.y;
    const jumpZ = pose.z || 0;
    const h = this.heightScale;

    // Transform local (+X forward, +Y up, +Z right) -> Three.js world
    const toWorld = (out, lx, ly, lz) => {
      out.set(
        wx + lx * cosF + lz * sinF,
        Math.max(BALL_RADIUS, ly * h + jumpZ),
        wz - lx * sinF + lz * cosF,
      );
    };

    toWorld(this._wRight, pose.rightHand.x, pose.rightHand.y, pose.rightHand.z);
    toWorld(this._wLeft, pose.leftHand.x, pose.leftHand.y, pose.leftHand.z);
    this._wTorso.set(wx, (pose.torsoElevation || 0.9) * h + jumpZ, wz);
    this._wForward.set(cosF, 0, -sinF);
    return this._worldSockets;
  }

  dispose() {
    if (this.tex) this.tex.dispose();
    const geos = new Set();
    const mats = new Set();
    this.root.traverse((obj) => {
      if (obj.geometry) geos.add(obj.geometry);
      if (obj.material) {
        if (Array.isArray(obj.material)) {
          for (const m of obj.material) mats.add(m);
        } else {
          mats.add(obj.material);
        }
      }
    });
    for (const g of geos) g.dispose();
    for (const m of mats) m.dispose();
  }
}
