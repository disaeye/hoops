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
  // 6-frame athletic GBA run/dribble cycle (0: extended, 1: absorb/down, 2: drive/pass, 3: opp extended, 4: opp down, 5: opp pass)
  const rawStride = Number.isFinite(pose.stridePhase) ? pose.stridePhase : 0;
  const strideFrame = Math.floor((((rawStride / (Math.PI / 3)) % 6) + 6) % 6);
  const bc = pose.ballControl || { mode: 'none', bounce01: 0, dribbleHandBlend: 1 };
  const dribFrame = bc.bounce01 > 0.72 ? 0 : bc.bounce01 > 0.36 ? 1 : 2; // 0=palm apex, 1=push, 2=low pound
  const dribRight = (bc.dribbleHandBlend ?? 1) >= 0;

  // Quantize continuous biomechanical torso angles from kinematics3d into crisp GBA integer pixel offsets
  const rawLeanFwd = Number.isFinite(pose.leanForward) ? pose.leanForward : 0;
  const rawLeanSide = Number.isFinite(pose.leanSide) ? pose.leanSide : 0;
  const rawTwist = Number.isFinite(pose.torsoTwist) ? pose.torsoTwist : 0;
  const rawElev = Number.isFinite(pose.torsoElevation) ? pose.torsoElevation : 0.92;

  const qLeanFwd = (base) => clamp(Math.round(base + rawLeanFwd * 8), -3, 3);
  const qLeanSide = (base) => clamp(Math.round(base + rawLeanSide * 8), -2, 2);
  const qTwist = (base) => clamp(Math.round(base + rawTwist * 3.5), -2, 2);
  const qCrouch = (base) => clamp(Math.round(base + clamp((0.92 - rawElev) * 14, -1, 2)), 0, 4);

  if (tech === 'one_hand_tomahawk' || tech === 'windmill_fastbreak') {
    return {
      anim: 'dunk_tomahawk',
      frame: airborne ? 1 : 0,
      crouch: airborne ? 0 : 2,
      lean: 2,
      leanFwd: airborne ? 3 : 2,
      leanSide: qLeanSide(0),
      twist: airborne ? -2 : -1,
      strideFrame,
      dribFrame,
      dribRight,
    };
  }
  if (tech === 'two_hand_power_dunk' || tech === 'putback_dunk') {
    return {
      anim: 'dunk_two_hand',
      frame: airborne ? 1 : 0,
      crouch: airborne ? 0 : 2,
      lean: 2,
      leanFwd: airborne ? 3 : 2,
      leanSide: qLeanSide(0),
      twist: 0,
      strideFrame,
      dribFrame,
      dribRight,
    };
  }
  if (
    tech === 'finger_roll' ||
    tech === 'euro_step_layup' ||
    tech === 'reverse_layup' ||
    tech === 'acrobatic_contact_layup' ||
    tech === 'floater_runner'
  ) {
    const euroSway = tech === 'euro_step_layup' ? (strideFrame < 3 ? 2 : -2) : 0;
    const revTwist = tech === 'reverse_layup' ? -2 : 1;
    return {
      anim: 'layup',
      frame: airborne ? 1 : 0,
      crouch: airborne ? 0 : 2,
      lean: 2,
      leanFwd: airborne ? 2 : 1,
      leanSide: qLeanSide(euroSway),
      twist: qTwist(revTwist),
      strideFrame,
      dribFrame,
      dribRight,
    };
  }
  if (tech === 'fadeaway' || tech === 'stepback_three') {
    return {
      anim: 'shoot_fade',
      frame: airborne ? 1 : 0,
      crouch: airborne ? 0 : 2,
      lean: -2,
      leanFwd: airborne ? -3 : -2,
      leanSide: qLeanSide(0),
      twist: qTwist(1),
      strideFrame,
      dribFrame,
      dribRight,
    };
  }
  if (tech === 'catch_and_shoot' || tech === 'pullup_jumper') {
    return {
      anim: 'shoot',
      frame: airborne ? 1 : 0,
      crouch: airborne ? 0 : 2,
      lean: 0,
      leanFwd: airborne ? -1 : 1,
      leanSide: qLeanSide(0),
      twist: qTwist(0),
      strideFrame,
      dribFrame,
      dribRight,
    };
  }
  if (tech === 'pump_fake_or_prep' || tech === 'free_throw_routine' || tech === 'step_back_gather' || tech === 'triple_threat_jab') {
    return {
      anim: 'gather',
      frame: 0,
      crouch: qCrouch(2),
      lean: 1,
      leanFwd: qLeanFwd(1),
      leanSide: qLeanSide(0),
      twist: qTwist(0),
      strideFrame,
      dribFrame,
      dribRight,
    };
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
    return {
      anim: 'pass',
      frame: tech === 'bounce_pass' ? 1 : 0,
      crouch: tech === 'bounce_pass' ? 2 : 1,
      lean: 2,
      leanFwd: tech === 'bounce_pass' ? 3 : 2,
      leanSide: qLeanSide(0),
      twist: tech === 'behind_the_back_pass' || tech === 'no_look_pass' ? 2 : qTwist(1),
      strideFrame,
      dribFrame,
      dribRight,
    };
  }
  if (tech === 'wide_wall_screen' || tech === 'slip_screen') {
    return {
      anim: 'screen',
      frame: 0,
      crouch: 2,
      lean: 0,
      leanFwd: 1,
      leanSide: 0,
      twist: 0,
      strideFrame,
      dribFrame,
      dribRight,
    };
  }
  if (tech === 'seal_boxout') {
    return {
      anim: 'boxout',
      frame: 0,
      crouch: 3,
      lean: -1,
      leanFwd: 2,
      leanSide: qLeanSide(0),
      twist: qTwist(0),
      strideFrame,
      dribFrame,
      dribRight,
    };
  }
  if (tech === 'vertical_block_jump' || tech === 'chase_down_block' || tech === 'standing_contest') {
    return {
      anim: 'block',
      frame: airborne ? 1 : 0,
      crouch: airborne ? 0 : 1,
      lean: 0,
      leanFwd: tech === 'chase_down_block' ? 2 : 0,
      leanSide: qLeanSide(0),
      twist: qTwist(0),
      strideFrame,
      dribFrame,
      dribRight,
    };
  }
  if (tech === 'two_hand_snatch' || tech === 'aerial_catch' || tech === 'one_hand_tip' || tech === 'catch_reach') {
    return {
      anim: 'rebound',
      frame: airborne ? 1 : 0,
      crouch: airborne ? 0 : 2,
      lean: 0,
      leanFwd: airborne ? 1 : 1,
      leanSide: qLeanSide(0),
      twist: qTwist(0),
      strideFrame,
      dribFrame,
      dribRight,
    };
  }
  if (tech === 'mirror_slide' || tech === 'hand_in_face_pressure' || tech === 'closeout_chop' || tech === 'flyby_overshoot') {
    const slideShift = speed > 0.4 ? (strideFrame < 3 ? 1 : -1) : 0;
    return {
      anim: 'defend',
      frame: speed > 0.4 ? (strideFrame % 3) : 0,
      crouch: qCrouch(3),
      lean: 1,
      leanFwd: 2,
      leanSide: qLeanSide(slideShift),
      twist: qTwist(slideShift),
      strideFrame,
      dribFrame,
      dribRight,
    };
  }
  if (tech === 'screen_hit_recoil') {
    return {
      anim: 'recoil',
      frame: 0,
      crouch: 2,
      lean: -2,
      leanFwd: -3,
      leanSide: qLeanSide(0),
      twist: -2,
      strideFrame,
      dribFrame,
      dribRight,
    };
  }
  if (tech === 'power_backdown' || tech === 'post_faceup') {
    const bump = strideFrame < 3 ? 1 : -1;
    return {
      anim: 'post',
      frame: strideFrame % 3,
      crouch: 3,
      lean: 2,
      leanFwd: 2,
      leanSide: qLeanSide(bump),
      twist: qTwist(bump * 2),
      strideFrame,
      dribFrame,
      dribRight,
    };
  }
  if (
    bc.mode === 'dribble' ||
    tech === 'crossover' ||
    tech === 'hesitation_dribble' ||
    tech === 'protect_dribble' ||
    tech === 'retreat_dribble' ||
    tech === 'speed_burst_drive'
  ) {
    const isCross = tech === 'crossover';
    const isRetreat = tech === 'retreat_dribble';
    const isHesi = tech === 'hesitation_dribble';
    const handSign = dribRight ? 1 : -1;
    const poundCrouch = dribFrame === 2 ? 1 : 0;
    const baseLeanFwd = isRetreat ? -1 : isHesi ? 1 : (speed > 2.6 ? 3 : 2);
    const baseLeanSide = isCross ? handSign * 2 : handSign * 1;
    const baseTwist = isCross ? handSign * 2 : (strideFrame < 3 ? 1 : -1);
    return {
      anim: isCross ? 'crossover' : 'dribble',
      frame: strideFrame * 3 + dribFrame,
      crouch: qCrouch((isHesi ? 1 : 2) + poundCrouch),
      lean: baseLeanFwd,
      leanFwd: qLeanFwd(baseLeanFwd),
      leanSide: qLeanSide(baseLeanSide),
      twist: qTwist(baseTwist),
      dribFrame,
      strideFrame,
      dribRight,
    };
  }
  if (speed > 0.55) {
    const isSprint = speed > 3.0;
    const counterTwist = strideFrame < 3 ? 1 : -1;
    const sway = (strideFrame === 1 || strideFrame === 2) ? 1 : (strideFrame === 4 || strideFrame === 5) ? -1 : 0;
    return {
      anim: isSprint ? 'sprint' : 'jog',
      frame: strideFrame,
      crouch: qCrouch(isSprint ? 2 : 2),
      lean: isSprint ? 3 : 2,
      leanFwd: qLeanFwd(isSprint ? 3 : 2),
      leanSide: qLeanSide(sway),
      twist: qTwist(isSprint ? counterTwist * 2 : counterTwist),
      strideFrame,
      dribFrame,
      dribRight,
    };
  }
  return {
    anim: 'idle',
    frame: 0,
    crouch: qCrouch(0),
    lean: 0,
    leanFwd: qLeanFwd(0),
    leanSide: qLeanSide(0),
    twist: qTwist(0),
    strideFrame: 0,
    dribFrame: 0,
    dribRight,
  };
}

/**
 * Draw a crisp 32x44 16-bit GBA pixel basketball player onto an offscreen canvas with:
 * - Scanline-sheared leaning & twisting torso (shoulders vs pelvis decoupling)
 * - Articulated 2-bone legs (hip -> knee -> ankle -> angled sneaker) with 6-frame gait
 * - Articulated 2-bone arms (shoulder -> elbow -> hand)
 * - Automatic 4-neighbor 1px dark outline pass (#161220) guaranteed inside [1, W-2] x [1, H-2]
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
  const jDark = shadeHex(primary, 0.70);
  const jHi = shadeHex(primary, 1.24);
  const sDark = shadeHex(primary, 0.58);
  const shoeMain = '#f8fafc';
  const shoeSole = '#94a3b8';
  const sockCol = '#e2e8f0';

  // Safe pixel helper: strictly clamps painted pixels inside [2, W-3] x [2, H-3]
  // so the 4-neighbor 1px dark outline ALWAYS fits cleanly inside [1, W-2] x [1, H-2].
  const px = (x, y, w, h, col) => {
    const x0 = clamp(Math.round(x), 2, W - 3);
    const y0 = clamp(Math.round(y), 2, H - 3);
    const x1 = clamp(Math.round(x) + Math.round(w), 2, W - 2);
    const y1 = clamp(Math.round(y) + Math.round(h), 2, H - 2);
    if (x1 <= x0 || y1 <= y0) return;
    ctx.fillStyle = col;
    ctx.fillRect(x0, y0, x1 - x0, y1 - y0);
  };

  // Rasterized articulated pixel limb segment from (x0, y0) to (x1, y1) with shading
  const drawLimbSeg = (x0, y0, x1, y1, thick, col, hiCol = null) => {
    const rx0 = Math.round(x0);
    const ry0 = Math.round(y0);
    const rx1 = Math.round(x1);
    const ry1 = Math.round(y1);
    const steps = Math.max(Math.abs(rx1 - rx0), Math.abs(ry1 - ry0), 1);
    const half = Math.floor(thick / 2);
    for (let i = 0; i <= steps; i++) {
      const t = i / steps;
      const cxP = Math.round(lerp(rx0, rx1, t));
      const cyP = Math.round(lerp(ry0, ry1, t));
      px(cxP - half, cyP - half, thick, thick, col);
      if (hiCol && thick >= 3 && i > 0 && i < steps) {
        px(cxP - half, cyP - half, 1, 1, hiCol);
      }
    }
  };

  ctx.save();
  if (flipX) {
    ctx.translate(W, 0);
    ctx.scale(-1, 1);
  }

  const st = animState || {};
  const finiteOr = (v, fb) => (Number.isFinite(v) ? v : fb);
  const anim = typeof st.anim === 'string' ? st.anim : 'idle';
  const frame = finiteOr(st.frame, 0);
  const crouch = finiteOr(st.crouch, 0);
  const lean = finiteOr(st.lean, 0);
  const leanFwd = finiteOr(st.leanFwd, lean);
  const leanSide = finiteOr(st.leanSide, 0);
  const twist = finiteOr(st.twist, 0);
  const dribFrame = finiteOr(st.dribFrame, 0);
  const strideFrame = finiteOr(st.strideFrame, 0);
  const dribRight = st.dribRight !== undefined ? Boolean(st.dribRight) : true;

  const sf = ((Math.floor(strideFrame) % 6) + 6) % 6;
  const isAir =
    (anim === 'dunk_tomahawk' ||
      anim === 'dunk_two_hand' ||
      anim === 'layup' ||
      anim === 'shoot' ||
      anim === 'shoot_fade' ||
      anim === 'block' ||
      anim === 'rebound') &&
    frame === 1;
  const isRunLike = anim === 'sprint' || anim === 'jog' || anim === 'dribble' || anim === 'crossover';

  // Vertical gait bounce & athletic crouch compression
  let bob = 0;
  if (isRunLike) {
    // 6-frame vertical rhythm: extended=up(-1), down/absorb=down(+1), passing=mid(0)
    bob = (sf === 0 || sf === 3) ? -1 : (sf === 1 || sf === 4) ? 1 : 0;
  } else if (anim === 'defend' || anim === 'post') {
    bob = (sf % 3 === 1) ? 1 : 0;
  }

  const baseY = 41 - (isAir ? (slotPos >= 3 ? 1 : 2) : 0);
  const crouchPx = clamp(crouch + (bob > 0 ? 1 : 0), 0, 4);
  const legH = Math.max(9, stature.legH - crouchPx);
  const hipY = baseY - legH + (bob < 0 ? -1 : 0);

  // Pelvis vs Shoulder horizontal decoupling (true torso lean & lateral sway!)
  const pelvisX = 16 + (dir === 'side' ? clamp(Math.round(leanFwd * 0.35), -1, 1) : clamp(Math.round(leanSide * 0.4), -1, 1));
  const torsoShiftX = dir === 'side'
    ? clamp(leanFwd, -3, 3)
    : clamp(leanSide + (isRunLike ? (sf < 3 ? 1 : -1) : 0), -2, 2);
  const shoulderX = clamp(pelvisX + torsoShiftX, 11, 21);

  // Torso stretch when airborne / compression when crouched deeply
  const torsoH = isAir ? (slotPos >= 3 ? 11 : 12) : (crouchPx >= 3 ? 10 : 11);
  const torsoW = dir === 'side' ? Math.max(7, stature.torsoW - 3) : stature.torsoW;
  const shoulderY = hipY - torsoH;
  const headLeadX = dir === 'side' ? clamp(Math.round(torsoShiftX * 0.55), -2, 2) : clamp(Math.round(torsoShiftX * 0.5), -1, 1);
  const headCx = clamp(shoulderX + headLeadX, 10, 22);
  const headY = shoulderY - 8 + (crouchPx >= 3 ? 1 : 0);

  // --- 1. ARTICULATED 2-BONE LEGS (HIP -> KNEE -> ANKLE -> SNEAKER) ---
  const drawArticulatedLeg = (hipX, hipYPos, kneeX, kneeY, footX, footY, isBack, heelUp = false) => {
    const legSkin = isBack ? skin.shadow : skin.base;
    const legHi = isBack ? null : skin.hi;
    const shortCol = isBack ? sDark : jDark;
    const shortHi = isBack ? null : jBase;

    // Upper thigh (shorts) from hip -> knee (stops 1px above knee for crisp shorts hem)
    const hemX = Math.round(lerp(hipX, kneeX, 0.78));
    const hemY = Math.round(lerp(hipYPos, kneeY, 0.78));
    drawLimbSeg(hipX, hipYPos, hemX, hemY, 4, shortCol, shortHi);
    // Shorts hem accent trim on front leg
    if (!isBack) {
      px(hemX - 1, hemY + 1, 3, 1, accent);
    }

    // Knee + lower shin from knee -> ankle
    drawLimbSeg(kneeX, kneeY, footX, footY - 2, 3, legSkin, legHi);
    // Athletic crew sock above sneaker
    px(footX - 1, footY - 3, 3, 2, isBack ? '#cbd5e1' : sockCol);

    // Sneaker (angled slightly if heelUp during sprint push-off)
    const shoeW = dir === 'side' ? 5 : 4;
    const shoeX = dir === 'side' ? footX - 1 : footX - 2;
    if (dir === 'side' && heelUp) {
      px(shoeX, footY - 2, 3, 2, shoeMain);
      px(shoeX + 2, footY - 1, 3, 1, shoeMain);
      px(shoeX + 1, footY, 4, 1, shoeSole);
      px(shoeX + 2, footY - 2, 1, 1, accent);
    } else {
      px(shoeX, footY - 2, shoeW, 2, shoeMain);
      px(shoeX, footY, shoeW, 1, shoeSole);
      px(shoeX + (dir === 'side' ? 2 : 1), footY - 2, 1, 1, accent);
    }
  };

  // Compute left (back in side view) & right (front in side view) hip, knee, and foot joints
  const hipSpread = dir === 'side' ? 1 : 3;
  const hipTilt = isRunLike ? (sf < 3 ? 1 : -1) : 0;
  const lHipX = pelvisX - hipSpread;
  const rHipX = pelvisX + hipSpread;
  const lHipY = hipY + (dir !== 'side' && hipTilt > 0 ? 1 : 0);
  const rHipY = hipY + (dir !== 'side' && hipTilt < 0 ? 1 : 0);

  let lFootX = pelvisX - 3;
  let rFootX = pelvisX + 3;
  let lFootY = baseY;
  let rFootY = baseY;
  let lKneeX = Math.round((lHipX + lFootX) * 0.5) + (dir === 'side' ? 2 : -1);
  let rKneeX = Math.round((rHipX + rFootX) * 0.5) + (dir === 'side' ? 2 : 1);
  let lKneeY = Math.round((lHipY + lFootY) * 0.5);
  let rKneeY = Math.round((rHipY + rFootY) * 0.5);
  let lHeelUp = false;
  let rHeelUp = false;

  if (isAir) {
    if (anim === 'layup') {
      // Classic GBA layup: front knee driven high up, trail leg extended back-down
      lFootX = pelvisX - 4; lFootY = baseY - 1;
      lKneeX = pelvisX - 1; lKneeY = hipY + 5;
      rKneeX = pelvisX + (dir === 'side' ? 5 : 4); rKneeY = hipY + 2;
      rFootX = pelvisX + (dir === 'side' ? 2 : 3); rFootY = hipY + 6;
      lHeelUp = true;
    } else if (anim === 'shoot_fade') {
      // Fadeaway kick-out: lead leg kicks forward while torso leans back
      lFootX = pelvisX - 3; lFootY = baseY - 2;
      lKneeX = pelvisX - 1; lKneeY = hipY + 5;
      rKneeX = pelvisX + (dir === 'side' ? 4 : 3); rKneeY = hipY + 4;
      rFootX = pelvisX + (dir === 'side' ? 7 : 5); rFootY = baseY - 3;
    } else if (anim === 'dunk_tomahawk' || anim === 'dunk_two_hand') {
      // Athletic mid-air dunk tuck: knees forward, feet tucked behind
      lKneeX = pelvisX + (dir === 'side' ? 3 : -3); lKneeY = hipY + 4;
      lFootX = pelvisX + (dir === 'side' ? -3 : -4); lFootY = hipY + 8;
      rKneeX = pelvisX + (dir === 'side' ? 4 : 3); rKneeY = hipY + 3;
      rFootX = pelvisX + (dir === 'side' ? -1 : 4); rFootY = hipY + 7;
      lHeelUp = true; rHeelUp = true;
    } else {
      // Jumper / block / rebound: balanced athletic air tuck
      lKneeX = pelvisX + (dir === 'side' ? 2 : -3); lKneeY = hipY + 5;
      lFootX = pelvisX + (dir === 'side' ? -1 : -3); lFootY = baseY - 3;
      rKneeX = pelvisX + (dir === 'side' ? 3 : 3); rKneeY = hipY + 4;
      rFootX = pelvisX + (dir === 'side' ? 1 : 3); rFootY = baseY - 3;
    }
  } else if (anim === 'screen' || anim === 'boxout' || anim === 'defend' || anim === 'post') {
    // Wide, low bent-knee athletic stance (visible knee bend in all directions!)
    const spread = anim === 'screen' || anim === 'defend' ? 5 : 4;
    const slideOff = (anim === 'defend' || anim === 'post') ? ((sf % 3) - 1) : 0;
    lFootX = pelvisX - spread + slideOff;
    rFootX = pelvisX + spread + slideOff;
    if (dir === 'side') {
      lKneeX = lFootX + 3; lKneeY = Math.round((lHipY + lFootY) * 0.5) - 1;
      rKneeX = rFootX + 2; rKneeY = Math.round((rHipY + rFootY) * 0.5) - 1;
    } else {
      // Outward bent knees in front/back defensive crouch
      lKneeX = lFootX - 1; lKneeY = Math.round((lHipY + lFootY) * 0.5);
      rKneeX = rFootX + 1; rKneeY = Math.round((rHipY + rFootY) * 0.5);
    }
  } else if (anim === 'gather' || anim === 'pass' || anim === 'recoil') {
    const spread = anim === 'pass' ? 5 : 4;
    lFootX = pelvisX - spread;
    rFootX = pelvisX + spread;
    lKneeX = lFootX + (dir === 'side' ? 3 : -1);
    rKneeX = rFootX + (dir === 'side' ? 2 : 1);
    lKneeY = Math.round((lHipY + lFootY) * 0.5);
    rKneeY = Math.round((rHipY + rFootY) * 0.5);
    if (anim === 'pass') lHeelUp = true;
  } else if (isRunLike) {
    // 6-frame articulated athletic stride (distinct hip->knee->ankle geometry on every frame!)
    const amp = anim === 'sprint' ? 6 : 5;
    if (dir === 'side') {
      if (sf === 0) {
        // Right leg forward reach, left leg rear push-off
        rFootX = pelvisX + amp; rFootY = baseY - 1;
        rKneeX = pelvisX + Math.round(amp * 0.75); rKneeY = hipY + Math.round(legH * 0.45);
        lFootX = pelvisX - amp; lFootY = baseY - 2; lHeelUp = true;
        lKneeX = pelvisX - Math.round(amp * 0.3); lKneeY = hipY + Math.round(legH * 0.55);
      } else if (sf === 1) {
        // Right leg plants & absorbs weight (deep knee bend), left leg swings forward tucked
        rFootX = pelvisX + 2; rFootY = baseY;
        rKneeX = pelvisX + 4; rKneeY = hipY + Math.round(legH * 0.5);
        lFootX = pelvisX - 3; lFootY = baseY - 3; lHeelUp = true;
        lKneeX = pelvisX + 1; lKneeY = hipY + Math.round(legH * 0.4);
      } else if (sf === 2) {
        // Left knee drives high forward, right leg extends straight down-back
        rFootX = pelvisX - 2; rFootY = baseY;
        rKneeX = pelvisX; rKneeY = hipY + Math.round(legH * 0.5);
        lKneeX = pelvisX + 4; lKneeY = hipY + Math.round(legH * 0.35);
        lFootX = pelvisX + 1; lFootY = baseY - 4; lHeelUp = true;
      } else if (sf === 3) {
        // Left leg forward reach, right leg rear push-off
        lFootX = pelvisX + amp; lFootY = baseY - 1;
        lKneeX = pelvisX + Math.round(amp * 0.75); lKneeY = hipY + Math.round(legH * 0.45);
        rFootX = pelvisX - amp; rFootY = baseY - 2; rHeelUp = true;
        rKneeX = pelvisX - Math.round(amp * 0.3); rKneeY = hipY + Math.round(legH * 0.55);
      } else if (sf === 4) {
        // Left leg plants & absorbs weight, right leg swings forward tucked
        lFootX = pelvisX + 2; lFootY = baseY;
        lKneeX = pelvisX + 4; lKneeY = hipY + Math.round(legH * 0.5);
        rFootX = pelvisX - 3; rFootY = baseY - 3; rHeelUp = true;
        rKneeX = pelvisX + 1; rKneeY = hipY + Math.round(legH * 0.4);
      } else {
        // Right knee drives high forward, left leg extends straight down-back
        lFootX = pelvisX - 2; lFootY = baseY;
        lKneeX = pelvisX; lKneeY = hipY + Math.round(legH * 0.5);
        rKneeX = pelvisX + 4; rKneeY = hipY + Math.round(legH * 0.35);
        rFootX = pelvisX + 1; rFootY = baseY - 4; rHeelUp = true;
      }
    } else {
      // Front / back 6-frame run: pronounced alternating high-knee lift & athletic stance drive (zero rail-skating)
      const baseSp = anim === 'crossover' ? 4 : 3;
      const rLift = (sf === 0 || sf === 5) ? 4 : (sf === 1) ? 2 : 0;
      const lLift = (sf === 3 || sf === 2) ? 4 : (sf === 4) ? 2 : 0;
      lFootX = pelvisX - baseSp - (lLift >= 2 ? 1 : 0);
      rFootX = pelvisX + baseSp + (rLift >= 2 ? 1 : 0);
      lFootY = baseY - lLift;
      rFootY = baseY - rLift;
      lKneeX = lFootX - (lLift >= 2 ? 2 : 0);
      rKneeX = rFootX + (rLift >= 2 ? 2 : 0);
      lKneeY = Math.round((lHipY + lFootY) * 0.5) - (lLift >= 2 ? 2 : 0);
      rKneeY = Math.round((rHipY + rFootY) * 0.5) - (rLift >= 2 ? 2 : 0);
    }
  } else {
    // Relaxed athletic idle (subtle knee flex, not stick-straight)
    lFootX = pelvisX - 3;
    rFootX = pelvisX + 3;
    lKneeX = lFootX + (dir === 'side' ? 1 : 0);
    rKneeX = rFootX + (dir === 'side' ? 1 : 0);
    lKneeY = Math.round((lHipY + lFootY) * 0.5);
    rKneeY = Math.round((rHipY + rFootY) * 0.5);
  }

  drawArticulatedLeg(lHipX, lHipY, lKneeX, lKneeY, lFootX, lFootY, true, lHeelUp);
  drawArticulatedLeg(rHipX, rHipY, rKneeX, rKneeY, rFootX, rFootY, false, rHeelUp);

  // --- 2. ARTICULATED 2-BONE ARMS (SHOULDER -> ELBOW -> HAND) ---
  const shY = shoulderY + 2;
  const drawArticulatedArm = (sx, sy, rawEx, rawEy, rawHx, rawHy, isBack) => {
    const ex = clamp(Math.round(rawEx), 3, W - 4);
    const ey = clamp(Math.round(rawEy), 3, H - 4);
    const hx = clamp(Math.round(rawHx), 3, W - 4);
    const hy = clamp(Math.round(rawHy), 3, H - 4);
    const col = isBack ? skin.shadow : skin.base;
    const hiCol = isBack ? null : skin.hi;
    drawLimbSeg(sx, sy, ex, ey, 2, col, hiCol);
    drawLimbSeg(ex, ey, hx, hy, 2, col, hiCol);
    // Expressive pixel hand
    px(hx - 1, hy - 1, 3, 2, isBack ? skin.shadow : skin.hi);
  };

  const lShX = dir === 'side' ? shoulderX - 1 : Math.round(shoulderX - torsoW / 2);
  const rShX = dir === 'side' ? shoulderX + 1 : Math.round(shoulderX + torsoW / 2) - 1;

  // Compute hand & elbow pixel coordinates anchored to the leaning shoulderX!
  let rHx = shoulderX + (dir === 'side' ? 5 : 6);
  let rHy = shY + 6;
  let lHx = shoulderX + (dir === 'side' ? -3 : -6);
  let lHy = shY + 6;
  let rEx = Math.round((rShX + rHx) * 0.5) + (dir === 'side' ? -1 : 1);
  let rEy = Math.round((shY + rHy) * 0.5) + 1;
  let lEx = Math.round((lShX + lHx) * 0.5) + (dir === 'side' ? -1 : -1);
  let lEy = Math.round((shY + lHy) * 0.5) + 1;

  if (anim === 'dunk_tomahawk') {
    rHx = shoulderX + (dir === 'side' ? -3 : 4);
    rHy = headY - 4;
    rEx = shoulderX + (dir === 'side' ? -4 : 6);
    rEy = headY + 1;
    lHx = shoulderX + (dir === 'side' ? 5 : -6);
    lHy = shY + 5;
    lEx = shoulderX + (dir === 'side' ? 2 : -5);
    lEy = shY + 3;
  } else if (anim === 'dunk_two_hand') {
    rHx = shoulderX + (dir === 'side' ? 5 : 3);
    rHy = headY - 4;
    rEx = shoulderX + (dir === 'side' ? 3 : 5);
    rEy = headY;
    lHx = shoulderX + (dir === 'side' ? 2 : -3);
    lHy = headY - 4;
    lEx = shoulderX + (dir === 'side' ? 0 : -5);
    lEy = headY;
  } else if (anim === 'layup') {
    rHx = shoulderX + (dir === 'side' ? 6 : 4);
    rHy = headY - 3;
    rEx = shoulderX + (dir === 'side' ? 4 : 5);
    rEy = headY + 1;
    lHx = shoulderX + (dir === 'side' ? -2 : -5);
    lHy = shY + 4;
    lEx = shoulderX + (dir === 'side' ? -3 : -5);
    lEy = shY + 2;
  } else if (anim === 'shoot' || anim === 'shoot_fade') {
    rHx = shoulderX + (dir === 'side' ? 4 : 3);
    rHy = headY - 3;
    rEx = shoulderX + (dir === 'side' ? 5 : 5);
    rEy = headY + 2; // Classic 90-degree shooting elbow
    lHx = shoulderX + (dir === 'side' ? 2 : -2);
    lHy = headY;
    lEx = shoulderX + (dir === 'side' ? 1 : -4);
    lEy = headY + 2;
  } else if (anim === 'gather') {
    rHx = shoulderX + (dir === 'side' ? 5 : 3);
    rHy = shY + 1;
    rEx = shoulderX + (dir === 'side' ? 2 : 5);
    rEy = shY + 4;
    lHx = shoulderX + (dir === 'side' ? 4 : -3);
    lHy = shY + 2;
    lEx = shoulderX + (dir === 'side' ? 1 : -5);
    lEy = shY + 4;
  } else if (anim === 'pass') {
    rHx = shoulderX + (dir === 'side' ? 8 : 4);
    rHy = shY + (frame === 1 ? 5 : 2);
    rEx = Math.round((rShX + rHx) * 0.5);
    rEy = shY + (frame === 1 ? 3 : 2);
    lHx = shoulderX + (dir === 'side' ? 7 : -4);
    lHy = shY + (frame === 1 ? 5 : 2);
    lEx = Math.round((lShX + lHx) * 0.5);
    lEy = shY + (frame === 1 ? 3 : 2);
  } else if (anim === 'dribble' || anim === 'crossover') {
    const pushY = dribFrame === 0 ? shY + 4 : dribFrame === 1 ? shY + 7 : shY + 9;
    const dribSign = (dir !== 'side' && !dribRight) ? -1 : 1;
    if (dribSign > 0) {
      rHx = shoulderX + (dir === 'side' ? 6 : (anim === 'crossover' ? 2 : 6));
      rHy = pushY;
      rEx = shoulderX + (dir === 'side' ? 2 : 7);
      rEy = shY + 3;
      lHx = shoulderX + (dir === 'side' ? -3 : -6);
      lHy = shY + 3;
      lEx = shoulderX + (dir === 'side' ? -4 : -7);
      lEy = shY + 2;
    } else {
      lHx = shoulderX - (anim === 'crossover' ? 2 : 6);
      lHy = pushY;
      lEx = shoulderX - 7;
      lEy = shY + 3;
      rHx = shoulderX + 6;
      rHy = shY + 3;
      rEx = shoulderX + 7;
      rEy = shY + 2;
    }
  } else if (anim === 'screen') {
    rHx = shoulderX - 2; rHy = shY + 4;
    rEx = shoulderX + 4; rEy = shY + 4;
    lHx = shoulderX + 2; lHy = shY + 4;
    lEx = shoulderX - 4; lEy = shY + 4;
  } else if (anim === 'boxout' || anim === 'defend') {
    const activeArm = (anim === 'defend' && sf % 3 === 1) ? -2 : 1;
    rHx = shoulderX + (dir === 'side' ? 6 : 7);
    rHy = shY + (anim === 'defend' ? activeArm : 4);
    rEx = shoulderX + (dir === 'side' ? 3 : 6);
    rEy = shY + 3;
    lHx = shoulderX + (dir === 'side' ? -4 : -7);
    lHy = shY + 3;
    lEx = shoulderX + (dir === 'side' ? -3 : -6);
    lEy = shY + 4;
  } else if (anim === 'block' || anim === 'rebound') {
    rHx = shoulderX + (dir === 'side' ? 4 : 4);
    rHy = headY - 4;
    rEx = shoulderX + (dir === 'side' ? 3 : 5);
    rEy = headY + 1;
    lHx = shoulderX + (dir === 'side' ? 1 : -4);
    lHy = headY - 3;
    lEx = shoulderX + (dir === 'side' ? 0 : -5);
    lEy = headY + 1;
  } else if (anim === 'sprint' || anim === 'jog') {
    // True athletic opposite-arm pumping with bent elbows!
    const swing = (sf === 0 ? -5 : sf === 1 ? -2 : sf === 2 ? 2 : sf === 3 ? 5 : sf === 4 ? 2 : -2) * (anim === 'sprint' ? 1 : 0.6);
    if (dir === 'side') {
      rHx = shoulderX + swing;
      rHy = shY + 4 - Math.max(0, swing * 0.45);
      rEx = shoulderX + Math.round(swing * 0.4) - 2;
      rEy = shY + 5;
      lHx = shoulderX - swing;
      lHy = shY + 4 - Math.max(0, -swing * 0.45);
      lEx = shoulderX - Math.round(swing * 0.4) - 2;
      lEy = shY + 5;
    } else {
      const pump = Math.round(swing * 0.75);
      rHx = shoulderX + (pump > 0 ? 5 : 7);
      rHy = shY + 4 - pump;
      rEx = shoulderX + 7;
      rEy = shY + 5 - Math.round(pump * 0.4);
      lHx = shoulderX - (pump < 0 ? 5 : 7);
      lHy = shY + 4 + pump;
      lEx = shoulderX - 7;
      lEy = shY + 5 + Math.round(pump * 0.4);
    }
  }

  if (dir === 'side') {
    drawArticulatedArm(lShX, shY, lEx, lEy, lHx, lHy, true);
  }

  // --- 3. SCANLINE-SHEARED LEANING & TWISTING JERSEY TORSO ---
  const twistShift = dir === 'side' ? 0 : clamp(twist, -2, 2);
  for (let row = 0; row < torsoH; row++) {
    const t = row / Math.max(1, torsoH - 1);
    const rowCx = Math.round(lerp(shoulderX, pelvisX, t));
    // Athletic V-taper: chest slightly broader than waist
    const taper = (dir !== 'side' && row >= torsoH - 3) ? 1 : 0;
    const rowW = Math.max(6, torsoW - taper);
    const rowLeft = Math.round(rowCx - rowW / 2);
    const y = shoulderY + row;

    // Base jersey row
    px(rowLeft, y, rowW, 1, jBase);
    // Twist-reactive cel shading (highlight shifts with shoulder twist)
    const hiW = clamp(2 + (twistShift > 0 ? 1 : 0), 1, 3);
    const dkW = clamp(2 + (twistShift < 0 ? 1 : 0), 1, 3);
    px(rowLeft, y, hiW, 1, jHi);
    px(rowLeft + rowW - dkW, y, dkW, 1, jDark);
    // Side accent stripes follow torso lean curve!
    if (row >= 1 && row <= torsoH - 2) {
      px(rowLeft, y, 1, 1, accent);
      px(rowLeft + rowW - 1, y, 1, 1, accent);
    }
  }
  // Collar anchored to leaning shoulder center
  px(shoulderX - 2 + Math.round(twistShift * 0.5), shoulderY, 4, 1, accent);

  // Shorts waistband anchored to pelvisX (decoupled from leaning shoulders, flush in side profile)
  const wbPad = dir === 'side' ? 0 : 1;
  const pLeft = Math.round(pelvisX - torsoW / 2);
  px(pLeft - wbPad, hipY - 1, torsoW + wbPad * 2, 3, jDark);
  px(pLeft - wbPad, hipY - 1, torsoW + wbPad * 2, 1, accent);

  // Crisp 3x5 jersey number following torso shear & twist on front/back views
  if (dir !== 'side') {
    const numStr = String(jersey ?? '1').slice(-2);
    const totalW = numStr.length * 4 - 1;
    const ny = shoulderY + 3;
    for (let ry = 0; ry < 5; ry++) {
      const tRow = (3 + ry) / Math.max(1, torsoH - 1);
      const rowCx = Math.round(lerp(shoulderX, pelvisX, tRow)) + Math.round(twistShift * 0.6);
      let nx = Math.round(rowCx - totalW / 2);
      for (const ch of numStr) {
        const glyph = DIGIT_3X5[ch];
        if (!glyph) continue;
        for (let rx = 0; rx < 3; rx++) {
          if (glyph[ry][rx] === '1') px(nx + rx, ny + ry, 1, 1, text);
        }
        nx += 4;
      }
    }
  }

  // --- 4. NECK, HEAD, HAIR, HEADBAND & FACE (COUPLED TO LEANING SHOULDERS) ---
  px(Math.round((shoulderX + headCx) * 0.5) - 1, shoulderY - 1, 3, 2, skin.shadow);
  const headW = 8;
  const headH = 8;
  const hLeft = Math.round(headCx - headW / 2);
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

  // Expressive GBA pixel eyes (shifted slightly with twist/head lead)
  if (dir === 'front') {
    const eyeOff = clamp(Math.round(twistShift * 0.5), -1, 1);
    px(headCx - 2 + eyeOff, headY + 4, 1, 2, '#14101c');
    px(headCx + 1 + eyeOff, headY + 4, 1, 2, '#14101c');
  } else if (dir === 'side') {
    px(headCx + 2, headY + 4, 1, 2, '#14101c');
  }

  // --- 5. FRONT ARM(S) ---
  if (dir !== 'side') {
    drawArticulatedArm(lShX, shY, lEx, lEy, lHx, lHy, false);
    drawArticulatedArm(rShX, shY, rEx, rEy, rHx, rHy, false);
  } else {
    drawArticulatedArm(rShX, shY, rEx, rEy, rHx, rHy, false);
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
    this.spriteWorldH = 2.08 * this.heightScale;
    this.spriteWorldW = this.spriteWorldH * (GBA_SPRITE_W / GBA_SPRITE_H) * 0.92;
    this.sprite.scale.set(this.spriteWorldW, this.spriteWorldH, 1);
    this.root.add(this.sprite);

    this._lastFrameKey = '';
    this._lastPose = null;
    this._lastViewDir = 'side';
    this._camDirX = 0;
    this._camDirZ = 1;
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
    this._lastViewDir = view.dir;
    const cDist = Math.hypot(camX - worldX, camZ - worldZ);
    if (cDist > 1e-4) {
      this._camDirX = (camX - worldX) / cDist;
      this._camDirZ = (camZ - worldZ) / cDist;
    }
    const animState = resolveGbaAnimState(pose);

    const extImg = this.externalSheet && this.externalSheet.image;
    const extReady = Boolean(extImg && (!('complete' in extImg) || (extImg.complete && extImg.naturalWidth > 0)));
    const frameKey = `${this.primary}|${this.jersey}|${this.rosterSeed}|${view.dir}|${view.flipX ? 1 : 0}|${animState.anim}|${animState.frame}|${animState.crouch}|${animState.leanFwd}|${animState.leanSide}|${animState.twist}|${animState.dribRight ? 1 : 0}|${extReady ? 'ext' : 'int'}`;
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

    const isDrib = pose.ballControl && pose.ballControl.mode === 'dribble';
    // Prevent pixel basketball from depth-clipping into the flat billboard belly in front/back views
    const latBoost = (isDrib && this._lastViewDir !== 'side') ? 0.16 : 0;
    const depthNudge = this._lastViewDir === 'back' ? -0.14 : 0.16;
    toWorld(this._wRight, pose.rightHand.x, pose.rightHand.y, pose.rightHand.z + latBoost);
    toWorld(this._wLeft, pose.leftHand.x, pose.leftHand.y, pose.leftHand.z - latBoost);
    this._wRight.x += this._camDirX * depthNudge;
    this._wRight.z += this._camDirZ * depthNudge;
    this._wLeft.x += this._camDirX * depthNudge;
    this._wLeft.z += this._camDirZ * depthNudge;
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
