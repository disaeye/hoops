// 60fps procedural basketball kinematics & pluggable PlayerRig architecture (V3).
// Consumes the exact `decodePublicFrameV1` wire schema from `viewer/codec.js`
// (`ball_x_mm`, `ball_y_mm`, `ball_z_mm`, `ball_state`, `ball_owner_slot`, `game_phase`,
//  `players[i]` with `roster_idx`, `x_mm`, `y_mm`, `vx_dm_s`, `vy_dm_s`, `facing_bin`, `visible_action`).
// Pure math helpers have zero DOM/WebGL dependency so they run directly in Node tests.

export const ACTION_IDS = Object.freeze({
  IDLE: 0,
  JOG: 1,
  SPRINT: 2,
  DRIBBLE: 3,
  DRIVE: 4,
  POST_UP: 5,
  SET_SCREEN: 6,
  NAV_SCREEN: 7,
  PASS: 8,
  CATCH: 9,
  JUMP_SHOT: 10,
  LAYUP: 11,
  DUNK: 12,
  DEF_SLIDE: 13,
  CLOSEOUT: 14,
  CONTEST: 15,
  BOX_OUT: 16,
  REBOUND: 17,
  DIVE: 18,
  FALL: 19,
});

export function lerp(a, b, t) {
  return a + (b - a) * t;
}

export function clamp(v, lo, hi) {
  return Math.max(lo, Math.min(hi, v));
}

export function lerpAngle(a, b, t) {
  let diff = ((b - a + Math.PI) % (Math.PI * 2)) - Math.PI;
  if (diff < -Math.PI) diff += Math.PI * 2;
  return a + diff * t;
}

/**
 * Normalize a wire `decodePublicFrameV1` frame's ball fields into meters.
 */
export function extractWireBall(frame) {
  if (!frame || !Number.isFinite(frame.ball_x_mm)) return null;
  return {
    x_m: frame.ball_x_mm / 1000,
    y_m: frame.ball_y_mm / 1000,
    z_m: frame.ball_z_mm / 1000,
    state: frame.ball_state ?? 0,
    owner_slot: Number.isInteger(frame.ball_owner_slot) ? frame.ball_owner_slot : -1,
  };
}

/**
 * Classify shot trajectory arc style from normalized ball flight kinematics so 3D
 * visual trails & shooting poses differentiate Dunk, Layup, Floater, 3PT, and Jumper.
 */
export function classifyShotArcStyle(ball, nextBall, rimX, isThreeRange) {
  if (!ball) return 'jumper';
  const z = Number.isFinite(ball.z_m) ? ball.z_m : 0;
  const nz = nextBall && Number.isFinite(nextBall.z_m) ? nextBall.z_m : z;
  const vz = (nz - z) * 10;
  const distRim = Math.hypot((ball.x_m || 0) - rimX, ball.y_m || 0);
  if (distRim < 1.35 && z >= 2.65 && vz <= 1.2) return 'dunk';
  if (distRim < 2.65 && z < 3.65 && vz < 3.4) return 'layup';
  if (distRim >= 2.0 && distRim <= 4.8 && (z >= 3.95 || vz >= 4.4)) return 'floater';
  if (isThreeRange || distRim >= 6.6) return 'three';
  return 'jumper';
}

/**
 * Compute smooth 60fps interpolated ball state from `decodePublicFrameV1` frames.
 */
export function computeBallKinematics(firstFrame, nextFrame, alpha) {
  const b0 = extractWireBall(firstFrame);
  if (!b0) {
    return {
      x: 0,
      y: 0,
      z: 0.12,
      vx: 0,
      vy: 0,
      vz: 0,
      speed: 0,
      spinRate: 0,
      inFlight: false,
      isDribble: false,
      state: 0,
      ownerSlot: -1,
    };
  }
  const b1 = extractWireBall(nextFrame) || b0;
  const t = clamp(alpha, 0, 1);
  const x = lerp(b0.x_m, b1.x_m, t);
  const y = lerp(b0.y_m, b1.y_m, t);
  // BallState: 0=Held, 1=Dribble, 2=PassFlight, 3=ShotFlight, 4=Loose, 5=Dead
  const inFlight = b0.state === 2 || b0.state === 3 || b0.state === 4;
  let z = lerp(b0.z_m, b1.z_m, t);
  if (inFlight && b1 !== b0) {
    // Analytic gravity midpoint lift: 0.5 * g * dt^2 * t * (1 - t) for dt = 0.1s
    z += 0.5 * 9.81 * 0.01 * t * (1 - t);
  }
  const vx = (b1.x_m - b0.x_m) * 10;
  const vy = (b1.y_m - b0.y_m) * 10;
  const vz = (b1.z_m - b0.z_m) * 10;
  const speed = Math.hypot(vx, vy, vz);
  const isDribble = b0.state === 1;
  return {
    x,
    y,
    z: Math.max(0.12, z),
    vx,
    vy,
    vz,
    speed,
    spinRate: inFlight ? clamp(speed * 1.4, 4, 18) : isDribble ? 6.5 : 1.2,
    inFlight,
    isDribble,
    state: b0.state,
    ownerSlot: b0.owner_slot,
  };
}

/**
 * Compute 60fps procedural upper-body pose state for a single `decodePlayerFrameSlotV1` slot.
 * Output is rig-agnostic: consumed by StylizedJerseyRig today and future GLB rigs tomorrow.
 */
export function computePlayerPose(slot, p0, p1, alpha, context = {}) {
  const t = clamp(alpha, 0, 1);
  const next = (p1 && p1.roster_idx !== 0xff && p1.roster_idx === p0.roster_idx) ? p1 : p0;
  const x = lerp(p0.x_mm / 1000, next.x_mm / 1000, t);
  const y = lerp(p0.y_mm / 1000, next.y_mm / 1000, t);
  const vx = lerp((p0.vx_dm_s || 0) / 10, (next.vx_dm_s || 0) / 10, t);
  const vy = lerp((p0.vy_dm_s || 0) / 10, (next.vy_dm_s || 0) / 10, t);
  const speed = Math.hypot(vx, vy);
  const f0 = ((p0.facing_bin || 0) / 256) * Math.PI * 2;
  const f1 = ((next.facing_bin || 0) / 256) * Math.PI * 2;
  const facing = lerpAngle(f0, f1, t);
  const action = p0.visible_action ?? ACTION_IDS.IDLE;
  const isOwner = Number.isInteger(context.ownerSlot) && context.ownerSlot >= 0 && context.ownerSlot === slot;
  const ballZ = context.ballZ ?? 1.0;
  const phase = context.phase ?? 1;
  const clockSec = context.clockSec ?? 0;

  let torsoElevation = 0.92;
  let jumpZ = 0;
  let leanForward = clamp(speed * 0.045, 0, 0.28);
  let leanSide = 0;

  // Hand targets in player-local space: +X forward, +Y up, +Z right
  let rightHand = { x: 0.24, y: 1.02, z: 0.26 };
  let leftHand = { x: 0.20, y: 1.02, z: -0.26 };
  let ringPulse = 0;

  if (action === ACTION_IDS.DEF_SLIDE || action === ACTION_IDS.CLOSEOUT || action === ACTION_IDS.BOX_OUT) {
    torsoElevation = 0.80;
    leanForward = 0.16;
    const wave = Math.sin(clockSec * 7.5 + slot) * 0.05;
    rightHand = { x: 0.34, y: 1.12 + wave, z: 0.44 };
    leftHand = { x: 0.34, y: 1.12 - wave, z: -0.44 };
  } else if (action === ACTION_IDS.CONTEST) {
    torsoElevation = 0.96;
    jumpZ = 0.28;
    rightHand = { x: 0.28, y: 1.92, z: 0.16 };
    leftHand = { x: 0.24, y: 1.56, z: -0.24 };
  } else if (action === ACTION_IDS.JUMP_SHOT) {
    torsoElevation = 0.96;
    jumpZ = 0.38;
    leanForward = -0.06;
    rightHand = { x: 0.24, y: 1.98, z: 0.10 };
    leftHand = { x: 0.22, y: 1.72, z: -0.14 };
    ringPulse = 0.85;
  } else if (action === ACTION_IDS.LAYUP) {
    torsoElevation = 0.96;
    jumpZ = 0.46;
    leanForward = 0.18;
    rightHand = { x: 0.44, y: 2.04, z: 0.14 };
    leftHand = { x: 0.12, y: 1.24, z: -0.30 };
    ringPulse = 0.9;
  } else if (action === ACTION_IDS.DUNK) {
    torsoElevation = 0.98;
    jumpZ = 0.68;
    leanForward = 0.22;
    rightHand = { x: 0.46, y: 2.18, z: 0.14 };
    leftHand = { x: 0.44, y: 2.12, z: -0.14 };
    ringPulse = 1.0;
  } else if (action === ACTION_IDS.SET_SCREEN) {
    torsoElevation = 0.86;
    leanForward = 0.04;
    rightHand = { x: 0.24, y: 1.08, z: -0.08 };
    leftHand = { x: 0.24, y: 1.05, z: 0.08 };
  } else if (action === ACTION_IDS.PASS) {
    torsoElevation = 0.90;
    leanForward = 0.14;
    rightHand = { x: 0.48, y: 1.26, z: 0.16 };
    leftHand = { x: 0.44, y: 1.24, z: -0.16 };
  } else if (action === ACTION_IDS.POST_UP) {
    torsoElevation = 0.82;
    leanForward = 0.20;
    rightHand = { x: 0.30, y: 0.98, z: 0.34 };
    leftHand = { x: -0.18, y: 1.04, z: -0.36 };
  } else if (isOwner && (action === ACTION_IDS.DRIBBLE || action === ACTION_IDS.DRIVE || context.isDribble)) {
    const handY = clamp(ballZ + 0.12, 0.58, 1.16);
    torsoElevation = action === ACTION_IDS.DRIVE ? 0.80 : 0.86;
    leanForward = action === ACTION_IDS.DRIVE ? 0.24 : 0.10;
    rightHand = { x: 0.32, y: handY, z: 0.28 };
    leftHand = { x: 0.28, y: 1.04, z: -0.34 };
    ringPulse = 0.45;
  } else if (isOwner) {
    torsoElevation = phase === 6 ? 0.94 : 0.88;
    const ftOsc = phase === 6 ? Math.sin(clockSec * 5.0) * 0.08 : 0;
    rightHand = { x: 0.30, y: 1.18 + ftOsc, z: 0.14 };
    leftHand = { x: 0.30, y: 1.18 + ftOsc, z: -0.14 };
  } else if (speed > 0.6) {
    const stride = Math.sin(clockSec * (4.5 + speed * 1.1) + slot * 1.7);
    const bob = Math.abs(Math.cos(clockSec * (4.5 + speed * 1.1) + slot * 1.7)) * 0.05;
    torsoElevation = 0.90 + bob;
    rightHand = { x: 0.18 + stride * 0.20, y: 1.02 - stride * 0.08, z: 0.30 };
    leftHand = { x: 0.18 - stride * 0.20, y: 1.02 + stride * 0.08, z: -0.30 };
  }

  return {
    slot,
    x,
    y,
    z: jumpZ,
    facing,
    speed,
    action,
    isOwner,
    torsoElevation,
    leanForward,
    leanSide,
    rightHand,
    leftHand,
    ringPulse,
  };
}

function makeJerseyTexture(THREE, jerseyNum, primaryHex, accentHex, textHex) {
  const canvas = document.createElement('canvas');
  canvas.width = 256;
  canvas.height = 256;
  const ctx = canvas.getContext('2d');
  ctx.fillStyle = primaryHex;
  ctx.fillRect(0, 0, 256, 256);

  // Symmetric side accent stripes: right side split across u=0/1 seam (0..11 & 245..256),
  // left side centered at u=0.5 (117..139), plus collar trim at top.
  ctx.fillStyle = accentHex;
  ctx.fillRect(0, 0, 11, 256);
  ctx.fillRect(245, 0, 11, 256);
  ctx.fillRect(117, 0, 22, 256);
  ctx.fillRect(0, 0, 256, 18);

  // Crisp jersey number on front (u=0.25 -> x=64) & back (u=0.75 -> x=192)
  ctx.fillStyle = textHex;
  ctx.font = '900 92px system-ui, -apple-system, sans-serif';
  ctx.textAlign = 'center';
  ctx.textBaseline = 'middle';
  const label = String(jerseyNum ?? '');
  ctx.fillText(label, 64, 134);
  ctx.fillText(label, 192, 134);

  const tex = new THREE.CanvasTexture(canvas);
  tex.colorSpace = THREE.SRGBColorSpace;
  tex.needsUpdate = true;
  return tex;
}

/**
 * Route 1 Default PlayerRig: StylizedJerseyRig
 * Legless stylized athletic jersey torso + minimal head + expressive floating hands
 * + directional ground ring. Zero uncanny-valley leg skating, plug-compatible with
 * future Route 2 low-poly GLB rigs via the exact same `update(pose, dt)` contract.
 */
export class StylizedJerseyRig {
  constructor(THREE, { primary = '#1d4ed8', accent = '#93c5fd', text = '#ffffff', jersey = '0' } = {}) {
    this.THREE = THREE;
    this.root = new THREE.Group();
    this.bodyPivot = new THREE.Group();
    this.root.add(this.bodyPivot);

    const ringGeo = new THREE.RingGeometry(0.32, 0.42, 28);
    ringGeo.rotateX(-Math.PI / 2);
    this.ringMat = new THREE.MeshBasicMaterial({
      color: primary,
      transparent: true,
      opacity: 0.72,
      side: THREE.DoubleSide,
    });
    this.ring = new THREE.Mesh(ringGeo, this.ringMat);
    this.ring.position.y = 0.015;
    this.root.add(this.ring);

    const arrowShape = new THREE.Shape();
    arrowShape.moveTo(0.56, 0);
    arrowShape.lineTo(0.38, 0.13);
    arrowShape.lineTo(0.38, -0.13);
    arrowShape.closePath();
    const arrowGeo = new THREE.ShapeGeometry(arrowShape);
    arrowGeo.rotateX(-Math.PI / 2);
    this.arrowMat = new THREE.MeshBasicMaterial({ color: accent, side: THREE.DoubleSide });
    this.arrow = new THREE.Mesh(arrowGeo, this.arrowMat);
    this.arrow.position.y = 0.018;
    this.root.add(this.arrow);

    this.jerseyTex = makeJerseyTexture(THREE, jersey, primary, accent, text);
    const torsoGeo = new THREE.CylinderGeometry(0.24, 0.18, 0.74, 20, 1, false);
    this.torsoMat = new THREE.MeshStandardMaterial({
      map: this.jerseyTex,
      roughness: 0.55,
      metalness: 0.05,
    });
    this.torso = new THREE.Mesh(torsoGeo, this.torsoMat);
    this.torso.castShadow = true;
    this.torso.position.y = 0.37;
    this.bodyPivot.add(this.torso);

    const headGeo = new THREE.SphereGeometry(0.145, 18, 14);
    this.headMat = new THREE.MeshStandardMaterial({
      color: '#e6c2a5',
      roughness: 0.62,
      metalness: 0.02,
    });
    this.head = new THREE.Mesh(headGeo, this.headMat);
    this.head.castShadow = true;
    this.head.position.y = 0.89;
    this.bodyPivot.add(this.head);

    const bandGeo = new THREE.TorusGeometry(0.142, 0.018, 8, 20);
    bandGeo.rotateX(Math.PI / 2);
    this.bandMat = new THREE.MeshStandardMaterial({ color: accent, roughness: 0.4 });
    this.headband = new THREE.Mesh(bandGeo, this.bandMat);
    this.headband.position.y = 0.94;
    this.bodyPivot.add(this.headband);

    const handGeo = new THREE.SphereGeometry(0.072, 12, 10);
    this.handMat = new THREE.MeshStandardMaterial({
      color: '#e6c2a5',
      roughness: 0.55,
    });
    this.rightHand = new THREE.Mesh(handGeo, this.handMat);
    this.leftHand = new THREE.Mesh(handGeo, this.handMat);
    this.rightHand.castShadow = true;
    this.leftHand.castShadow = true;
    this.bodyPivot.add(this.rightHand);
    this.bodyPivot.add(this.leftHand);

    this._jerseyKey = `${primary}|${accent}|${jersey}`;
  }

  setTeamStyle({ primary, accent, text = '#ffffff', jersey }) {
    const key = `${primary}|${accent}|${jersey}`;
    if (key === this._jerseyKey) return;
    this._jerseyKey = key;
    if (this.jerseyTex) this.jerseyTex.dispose();
    this.jerseyTex = makeJerseyTexture(this.THREE, jersey, primary, accent, text);
    this.torsoMat.map = this.jerseyTex;
    this.torsoMat.needsUpdate = true;
    this.ringMat.color.set(primary);
    this.arrowMat.color.set(accent);
    this.bandMat.color.set(accent);
  }

  /**
   * Coordinate mapping: Sim (x_m, y_m, z_m) -> Three.js (X = x_m, Y = z_m, Z = -y_m).
   * Facing angle in Sim is CCW from +X in XY plane -> in Three.js Y-up, rotation.y = facing.
   */
  update(pose) {
    this.root.position.set(pose.x, 0, -pose.y);
    this.root.rotation.y = pose.facing;

    this.bodyPivot.position.y = (pose.torsoElevation - 0.37) + pose.z;
    this.bodyPivot.rotation.z = -pose.leanForward;
    this.bodyPivot.rotation.x = pose.leanSide;

    const baseY = pose.torsoElevation - 0.37;
    this.rightHand.position.set(pose.rightHand.x, pose.rightHand.y - baseY, pose.rightHand.z);
    this.leftHand.position.set(pose.leftHand.x, pose.leftHand.y - baseY, pose.leftHand.z);

    const scale = pose.isOwner ? 1.16 : 1.0 + pose.ringPulse * 0.12;
    this.ring.scale.set(scale, 1, scale);
    this.ringMat.opacity = pose.isOwner ? 0.95 : 0.65;
  }

  dispose() {
    if (this.jerseyTex) this.jerseyTex.dispose();
    this.root.traverse((obj) => {
      if (obj.geometry) obj.geometry.dispose();
      if (obj.material) obj.material.dispose();
    });
  }
}
