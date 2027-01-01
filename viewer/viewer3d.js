import * as THREE from './vendor/three.module.js';
import { courtGeometry } from './court.js';
import {
  BALL_RADIUS,
  BallCoupler,
  PlayerMotionTracker,
  StylizedJerseyRig,
  classifyShotArcStyle,
  computeBallKinematics,
  computePlayerPose,
  extractWireBall,
  resolveVisualSeparation,
  clamp,
  lerp,
} from './kinematics3d.js';
import {
  GbaPixelSpriteRig,
  createPixelBallTexture,
  createPixelHardwoodCourtTexture,
} from './gba_sprites.js';

const TEAM_PALETTE = [
  { primary: '#1d4ed8', accent: '#93c5fd', text: '#ffffff' },
  { primary: '#dc2626', accent: '#fca5a5', text: '#ffffff' },
];

const ARC_COLORS = {
  dunk: 0xef4444,
  layup: 0xf97316,
  floater: 0x38bdf8,
  three: 0xfacc15,
  jumper: 0xfb923c,
};

const MAX_TRAIL_POINTS = 36;

function disposeObjectTree(root) {
  if (!root) return;
  root.traverse((obj) => {
    if (obj.geometry) obj.geometry.dispose();
    if (obj.material) {
      const mats = Array.isArray(obj.material) ? obj.material : [obj.material];
      for (const m of mats) {
        if (m.map) m.map.dispose();
        m.dispose();
      }
    }
  });
}

function createHardwoodCourtTexture(geom) {
  const w = 2048;
  const h = 1092;
  const canvas = document.createElement('canvas');
  canvas.width = w;
  canvas.height = h;
  const ctx = canvas.getContext('2d');

  // Warm maple hardwood planks
  ctx.fillStyle = '#c89b63';
  ctx.fillRect(0, 0, w, h);
  const plankRows = 42;
  const rowH = h / plankRows;
  for (let r = 0; r < plankRows; r++) {
    const shade = ((r * 37) % 11) - 5;
    ctx.fillStyle = `rgb(${202 + shade * 2}, ${156 + shade * 2}, ${98 + shade * 2})`;
    ctx.fillRect(0, r * rowH, w, rowH - 1);
    ctx.fillStyle = 'rgba(92, 60, 28, 0.14)';
    ctx.fillRect(0, (r + 1) * rowH - 1, w, 1);
  }

  // courtGeometry returns { length, width, freeThrow, lane, rim, three, corner }
  const halfL = geom.length / 2;
  const halfW = geom.width / 2;
  const toX = (mx) => ((mx + halfL) / geom.length) * w;
  const toY = (my) => ((halfW - my) / geom.width) * h;
  const sx = w / geom.length;
  const sy = h / geom.width;

  const paintW = geom.freeThrow;
  const paintH = geom.lane;
  ctx.fillStyle = 'rgba(29, 78, 216, 0.24)';
  ctx.fillRect(toX(-halfL), toY(paintH / 2), paintW * sx, paintH * sy);
  ctx.fillStyle = 'rgba(220, 38, 38, 0.24)';
  ctx.fillRect(toX(halfL - paintW), toY(paintH / 2), paintW * sx, paintH * sy);

  ctx.strokeStyle = '#f8fafc';
  ctx.lineWidth = 4;
  ctx.beginPath();
  ctx.arc(toX(0), toY(0), 1.83 * sx, 0, Math.PI * 2);
  ctx.stroke();

  ctx.strokeRect(4, 4, w - 8, h - 8);
  ctx.beginPath();
  ctx.moveTo(toX(0), 0);
  ctx.lineTo(toX(0), h);
  ctx.stroke();

  ctx.strokeRect(toX(-halfL), toY(paintH / 2), paintW * sx, paintH * sy);
  ctx.strokeRect(toX(halfL - paintW), toY(paintH / 2), paintW * sx, paintH * sy);

  for (const dir of [-1, 1]) {
    const ftX = dir * (halfL - paintW);
    ctx.beginPath();
    ctx.arc(toX(ftX), toY(0), 1.83 * sx, 0, Math.PI * 2);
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
    ctx.arc(toX(rimX), toY(0), r3 * sx, startAng, endAng);
    ctx.stroke();
  }

  const tex = new THREE.CanvasTexture(canvas);
  tex.colorSpace = THREE.SRGBColorSpace;
  tex.anisotropy = 8;
  tex.needsUpdate = true;
  return tex;
}

function createBasketballTexture() {
  const c = document.createElement('canvas');
  c.width = 256;
  c.height = 128;
  const ctx = c.getContext('2d');
  ctx.fillStyle = '#ea580c';
  ctx.fillRect(0, 0, 256, 128);
  ctx.strokeStyle = '#1c1917';
  ctx.lineWidth = 4;
  ctx.beginPath();
  ctx.moveTo(0, 64);
  ctx.lineTo(256, 64);
  ctx.moveTo(64, 0);
  ctx.lineTo(64, 128);
  ctx.moveTo(192, 0);
  ctx.lineTo(192, 128);
  ctx.stroke();
  const tex = new THREE.CanvasTexture(c);
  tex.colorSpace = THREE.SRGBColorSpace;
  return tex;
}

function createHoopAssembly(dir, halfL, rimOffsetM) {
  const group = new THREE.Group();
  const rimX = dir * (halfL - rimOffsetM);
  const rimY = 3.048;
  const boardX = rimX + dir * 0.38;
  const postX = dir * (halfL + 2.25);

  const postMat = new THREE.MeshStandardMaterial({ color: '#1e293b', roughness: 0.4, metalness: 0.6 });
  const post = new THREE.Mesh(new THREE.BoxGeometry(0.32, 3.45, 0.32), postMat);
  post.position.set(postX, 1.725, 0);
  post.castShadow = true;
  group.add(post);

  // Span arm cleanly from stanchion post to backboard rear face
  const armLen = Math.abs(postX - boardX) + 0.08;
  const arm = new THREE.Mesh(new THREE.BoxGeometry(armLen, 0.16, 0.18), postMat);
  arm.position.set((postX + boardX) / 2, rimY + 0.40, 0);
  group.add(arm);

  const boardMat = new THREE.MeshPhysicalMaterial({
    color: 0xe2e8f0,
    transparent: true,
    opacity: 0.34,
    roughness: 0.1,
    metalness: 0.1,
  });
  const board = new THREE.Mesh(new THREE.BoxGeometry(0.05, 1.07, 1.83), boardMat);
  board.position.set(boardX, rimY + 0.45, 0);
  group.add(board);

  const tmpFrameBox = new THREE.BoxGeometry(0.06, 1.07, 1.83);
  const frameEdges = new THREE.LineSegments(
    new THREE.EdgesGeometry(tmpFrameBox),
    new THREE.LineBasicMaterial({ color: 0xffffff }),
  );
  tmpFrameBox.dispose();
  frameEdges.position.copy(board.position);
  group.add(frameEdges);

  const tmpSqBox = new THREE.BoxGeometry(0.07, 0.45, 0.61);
  const sqEdges = new THREE.LineSegments(
    new THREE.EdgesGeometry(tmpSqBox),
    new THREE.LineBasicMaterial({ color: 0xef4444 }),
  );
  tmpSqBox.dispose();
  sqEdges.position.set(boardX - dir * 0.01, rimY + 0.22, 0);
  group.add(sqEdges);

  // Spring-pivoted breakaway rim & nylon net
  const rimPivot = new THREE.Group();
  rimPivot.position.set(rimX + dir * 0.24, rimY, 0);
  group.add(rimPivot);

  const rimGeo = new THREE.TorusGeometry(0.2286, 0.012, 10, 28);
  rimGeo.rotateX(Math.PI / 2);
  const rimMesh = new THREE.Mesh(
    rimGeo,
    new THREE.MeshStandardMaterial({ color: 0xf97316, roughness: 0.3, metalness: 0.7 }),
  );
  rimMesh.position.set(-dir * 0.24, 0, 0);
  rimPivot.add(rimMesh);

  const netGeo = new THREE.CylinderGeometry(0.22, 0.13, 0.44, 14, 4, true);
  const netMat = new THREE.MeshBasicMaterial({
    color: 0xf8fafc,
    wireframe: true,
    transparent: true,
    opacity: 0.78,
  });
  const netMesh = new THREE.Mesh(netGeo, netMat);
  netMesh.position.set(-dir * 0.24, -0.22, 0);
  rimPivot.add(netMesh);

  return { group, rimPivot, netMesh, rimX, dir, flex: 0, netRipple: 0 };
}

export class Viewer3D {
  constructor(canvas) {
    this.canvas = canvas;
    this.ruleId = 'nba';
    this.cameraMode = 'broadcast3d';
    this.renderStyle = 'gba'; // 'gba' (Route A HD-2D pixel sprites) | '3d' (StylizedJerseyRig)
    this.header = null;
    this.geom = null;
    this.rosterByIdx = new Map();
    this.rigs = [];
    this.gbaRigs = [];
    this._pixelBallPhase = 0;
    this.hoops = [];
    this.camTarget = new THREE.Vector3(0, 1.0, 0);
    this.camPos = new THREE.Vector3(0, 14.5, 22.0);
    this._scratchTarget = new THREE.Vector3();
    this._scratchPos = new THREE.Vector3();
    this.lastPossSide = 0; // 0 = Home (+X), 1 = Away (-X)
    this.orbitAngle = Math.PI; // Smooth sideline arc angle for 2K camera
    this.lastClockSec = 0;
    this.motionTracker = new PlayerMotionTracker();
    this._lastCssW = 0;
    this._lastCssH = 0;
    this._lastDpr = 0;
    this._snapCamera = true;

    this.renderer = new THREE.WebGLRenderer({ canvas, antialias: true, powerPreference: 'high-performance' });
    this.renderer.shadowMap.enabled = true;
    this.renderer.shadowMap.type = THREE.PCFSoftShadowMap;
    this.renderer.toneMapping = THREE.ACESFilmicToneMapping;
    this.renderer.toneMappingExposure = 1.08;

    this.scene = new THREE.Scene();
    this.scene.background = new THREE.Color('#0b1120');

    this.camera = new THREE.PerspectiveCamera(42, 16 / 9, 0.2, 140);
    this.camera.position.copy(this.camPos);

    const hemi = new THREE.HemisphereLight(0xf8fafc, 0x334155, 0.85);
    this.scene.add(hemi);

    const keyLight = new THREE.DirectionalLight(0xfff7ed, 1.35);
    keyLight.position.set(8, 22, 12);
    keyLight.castShadow = true;
    keyLight.shadow.mapSize.set(2048, 2048);
    keyLight.shadow.camera.left = -18;
    keyLight.shadow.camera.right = 18;
    keyLight.shadow.camera.top = 12;
    keyLight.shadow.camera.bottom = -12;
    keyLight.shadow.bias = -0.0005;
    this.scene.add(keyLight);

    const fillLight = new THREE.DirectionalLight(0xbfdbfe, 0.45);
    fillLight.position.set(-10, 14, -12);
    this.scene.add(fillLight);

    const apron = new THREE.Mesh(
      new THREE.PlaneGeometry(46, 30),
      new THREE.MeshStandardMaterial({ color: '#0f172a', roughness: 0.85 }),
    );
    apron.rotation.x = -Math.PI / 2;
    apron.position.y = -0.02;
    apron.receiveShadow = true;
    this.scene.add(apron);

    this.ballTex = createBasketballTexture();
    this.ballMesh = new THREE.Mesh(
      new THREE.SphereGeometry(BALL_RADIUS, 20, 16),
      new THREE.MeshStandardMaterial({ map: this.ballTex, roughness: 0.48 }),
    );
    this.ballMesh.castShadow = true;
    this.scene.add(this.ballMesh);

    // M15: 4-frame 16-bit GBA pixel basketball billboard sprite
    this.pixelBallTextures = [0, 1, 2, 3].map((idx) => createPixelBallTexture(THREE, idx));
    this.pixelBallMat = new THREE.SpriteMaterial({
      map: this.pixelBallTextures[0],
      transparent: true,
      alphaTest: 0.15,
    });
    this.pixelBallSprite = new THREE.Sprite(this.pixelBallMat);
    this.pixelBallSprite.scale.set(0.32, 0.32, 1);
    this.pixelBallSprite.visible = false;
    this.scene.add(this.pixelBallSprite);

    this.ballShadow = new THREE.Mesh(
      new THREE.CircleGeometry(0.22, 18),
      new THREE.MeshBasicMaterial({ color: 0x000000, transparent: true, opacity: 0.36 }),
    );
    this.ballShadow.rotation.x = -Math.PI / 2;
    this.ballShadow.position.y = 0.012;
    this.scene.add(this.ballShadow);

    // Pre-allocated shot trajectory line buffer (zero per-frame GPU reallocations)
    this.trailPositions = new Float32Array(MAX_TRAIL_POINTS * 3);
    this.trailCount = 0;
    this.trailGeo = new THREE.BufferGeometry();
    this.trailAttr = new THREE.BufferAttribute(this.trailPositions, 3);
    this.trailGeo.setAttribute('position', this.trailAttr);
    this.trailGeo.setDrawRange(0, 0);
    this.trailMat = new THREE.LineBasicMaterial({ color: ARC_COLORS.jumper, transparent: true, opacity: 0.82 });
    this.trailLine = new THREE.Line(this.trailGeo, this.trailMat);
    this.trailLine.visible = false;
    this.scene.add(this.trailLine);

    for (let slot = 0; slot < 10; slot++) {
      const teamIdx = slot < 5 ? 0 : 1;
      const pal = TEAM_PALETTE[teamIdx];
      const rig3d = new StylizedJerseyRig(THREE, { ...pal, jersey: String((slot % 5) + 1), slotPos: slot % 5 });
      rig3d.root.visible = false;
      this.scene.add(rig3d.root);
      this.rigs.push(rig3d);

      const rigGba = new GbaPixelSpriteRig(THREE, { ...pal, jersey: String((slot % 5) + 1), slotPos: slot % 5 });
      rigGba.root.visible = false;
      this.scene.add(rigGba.root);
      this.gbaRigs.push(rigGba);
    }

    // M13: Hand-ball socket coupler & pre-allocated per-frame buffers (zero per-frame GC)
    this.ballCoupler = new BallCoupler();
    this._framePoses = new Array(10).fill(null);
    this._slotWidthScales = new Float64Array(10);
  }

  setRule(ruleId) {
    if (typeof ruleId === 'string' && ruleId && ruleId !== this.ruleId) {
      this.ruleId = ruleId;
      this._geomDirty = true;
    }
  }

  setRenderStyle(style) {
    const next = style === '3d' ? '3d' : 'gba';
    if (next !== this.renderStyle) {
      this.renderStyle = next;
      this._geomDirty = true;
      for (const r of this.rigs) r.root.visible = false;
      for (const g of this.gbaRigs) g.root.visible = false;
      this.ballMesh.visible = false;
      this.pixelBallSprite.visible = false;
    }
  }

  getFramePoses() {
    return this._framePoses;
  }

  setGbaSpriteSheet(sheet) {
    for (const g of this.gbaRigs) g.setExternalSpriteSheet(sheet);
  }

  setCameraMode(mode) {
    if (mode === 'broadcast3d' || mode === '2k3d') {
      if (mode !== this.cameraMode) {
        this.cameraMode = mode;
        this._snapCamera = true;
      }
    }
  }

  ensureCourt(header) {
    if (!this._geomDirty && this.header === header && this.courtMesh) return;
    this._geomDirty = false;
    const headerChanged = this.header !== header;
    this.header = header;
    if (headerChanged) {
      this.trailCount = 0;
      this.trailGeo.setDrawRange(0, 0);
      this.trailLine.visible = false;
      this.lastClockSec = 0;
      this.motionTracker.reset();
      this.ballCoupler?.reset();
      this._snapCamera = true;
    }
    this.geom = courtGeometry(this.ruleId, header);

    this.rosterByIdx.clear();
    if (Array.isArray(header?.roster)) {
      for (const entry of header.roster) {
        if (entry && Number.isInteger(entry.roster_idx)) {
          this.rosterByIdx.set(entry.roster_idx, entry);
        }
      }
    }

    if (this.courtMesh) {
      this.scene.remove(this.courtMesh);
      disposeObjectTree(this.courtMesh);
      this.courtMesh = null;
    }
    for (const h of this.hoops) {
      this.scene.remove(h.group);
      disposeObjectTree(h.group);
    }
    this.hoops = [];

    const tex = this.renderStyle === 'gba'
      ? createPixelHardwoodCourtTexture(THREE, this.geom)
      : createHardwoodCourtTexture(this.geom);
    this.courtMesh = new THREE.Mesh(
      new THREE.PlaneGeometry(this.geom.length, this.geom.width),
      new THREE.MeshStandardMaterial({
        map: tex,
        roughness: this.renderStyle === 'gba' ? 0.78 : 0.52,
        metalness: this.renderStyle === 'gba' ? 0.02 : 0.06,
      }),
    );
    this.courtMesh.rotation.x = -Math.PI / 2;
    this.courtMesh.receiveShadow = true;
    this.scene.add(this.courtMesh);

    const halfL = this.geom.length / 2;
    this.hoops.push(createHoopAssembly(-1, halfL, this.geom.rim));
    this.hoops.push(createHoopAssembly(1, halfL, this.geom.rim));
    for (const h of this.hoops) this.scene.add(h.group);
  }

  resize() {
    const cw = this.canvas.clientWidth;
    const ch = this.canvas.clientHeight;
    const rect = (cw > 0 && ch > 0) ? null : this.canvas.parentElement?.getBoundingClientRect();
    const w = Math.max(320, Math.floor((cw > 0 ? cw : rect?.width) || 960));
    const h = Math.max(200, Math.floor((ch > 0 ? ch : rect?.height) || 540));
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    if (w !== this._lastCssW || h !== this._lastCssH || dpr !== this._lastDpr) {
      this._lastCssW = w;
      this._lastCssH = h;
      this._lastDpr = dpr;
      this.renderer.setPixelRatio(dpr);
      this.renderer.setSize(w, h, false);
      this.camera.aspect = w / h;
      this.camera.updateProjectionMatrix();
    }
  }

  render(frame, header) {
    if (!frame) {
      this.ensureCourt(header);
      this.resize();
      for (const rig of this.rigs) rig.root.visible = false;
      for (const rig of this.gbaRigs) rig.root.visible = false;
      this.ballCoupler.reset();
      this.ballMesh.visible = false;
      this.pixelBallSprite.visible = false;
      this.ballShadow.visible = false;
      if (this.trailCount > 0) {
        this.trailCount = 0;
        this.trailGeo.setDrawRange(0, 0);
        this.trailLine.visible = false;
      }
      if (this.cameraMode === 'broadcast3d') {
        this.camPos.set(0, 13.8, 21.5);
        this.camTarget.set(0, 1.1, 0);
      } else {
        this.orbitAngle = this.lastPossSide === 0 ? Math.PI : 0;
        this.camPos.set(Math.cos(this.orbitAngle) * 19.5, 11.2, 0);
        this.camTarget.set(0, 1.4, 0);
      }
      this._snapCamera = true;
      this.camera.position.copy(this.camPos);
      this.camera.lookAt(this.camTarget);
      this.renderer.render(this.scene, this.camera);
      return;
    }
    this.renderInterpolated(frame, frame, 0, header, null, null, null, null);
  }

  renderInterpolated(first, second, alpha, header, _debug, _sample, _history, effects) {
    if (!first) {
      this.render(null, header);
      return;
    }
    this.ensureCourt(header);
    this.resize();
    const isGba = this.renderStyle === 'gba';
    this.ballMesh.visible = !isGba;
    this.pixelBallSprite.visible = isGba;
    this.ballShadow.visible = true;

    const next = second || first;
    const clockSec = ((first.tick ?? 0) + alpha) * 0.1;
    const rawDelta = clockSec - this.lastClockSec;
    const timeDiscontinuity = rawDelta < -1e-4 || rawDelta > 0.25;
    if (timeDiscontinuity) {
      this.motionTracker.reset();
      this.ballCoupler.reset();
      if (this.trailCount > 0) {
        this.trailCount = 0;
        this.trailGeo.setDrawRange(0, 0);
        this.trailLine.visible = false;
      }
    }
    const dt = timeDiscontinuity ? 0 : clamp(rawDelta, 0, 0.1);
    this.lastClockSec = clockSec;

    const ballK = computeBallKinematics(first, next, alpha);

    // Track attacking possession side before shot-arc & player loop so backcourt rimX targets attacking basket
    if (first.possession_side === 0 || first.possession_side === 1) {
      this.lastPossSide = first.possession_side;
    }
    const attackRimX = (this.lastPossSide === 0 ? 1 : -1) * (this.geom.length / 2 - this.geom.rim);

    const activeRigs = isGba ? this.gbaRigs : this.rigs;
    const inactiveRigs = isGba ? this.rigs : this.gbaRigs;
    for (let i = 0; i < 10; i++) {
      if (inactiveRigs[i]) inactiveRigs[i].root.visible = false;
    }

    // Pass 1: Compute all 10 player poses (with world-space ball Reach IK & variable-tempo dribble cadence)
    for (let i = 0; i < 10; i++) {
      const p0 = first.players?.[i];
      const p1 = next.players?.[i] || p0;
      const rig = activeRigs[i];
      if (!rig || !p0 || p0.roster_idx === 0xff) {
        if (rig) rig.root.visible = false;
        this._framePoses[i] = null;
        this._slotWidthScales[i] = 1.0;
        continue;
      }
      rig.root.visible = true;
      const teamIdx = p0.roster_idx < 15 ? 0 : 1;
      const pal = TEAM_PALETTE[teamIdx];
      const info = this.rosterByIdx.get(p0.roster_idx);
      const jerseyCode = info?.jersey_number_code;
      const jersey = jerseyCode === 100 ? '00' : Number.isInteger(jerseyCode) ? String(jerseyCode) : String((i % 5) + 1);
      rig.setTeamStyle({ ...pal, jersey, rosterIdx: p0.roster_idx });

      this._framePoses[i] = computePlayerPose(i, p0, p1, alpha, {
        ownerSlot: ballK.ownerSlot,
        ballX: ballK.x,
        ballY: ballK.y,
        ballZ: ballK.z,
        ballVx: ballK.vx,
        ballVy: ballK.vy,
        ballVz: ballK.vz,
        isDribble: ballK.isDribble,
        phase: first.game_phase ?? 1,
        clockSec,
        rimX: attackRimX,
        tracker: this.motionTracker,
      });
      this._slotWidthScales[i] = isGba ? rig.widthScale * 1.18 : rig.widthScale;
    }

    // Pass 2: Read-only elliptical visual contact separation (eliminates torso & ground-ring interpenetration)
    resolveVisualSeparation(this._framePoses, this._slotWidthScales);

    // Update smooth camera target first so GBA billboards project cleanly relative to current camera position
    if (this.cameraMode === 'broadcast3d') {
      const targetX = isGba ? clamp(ballK.x * 0.72, -9.8, 9.8) : clamp(ballK.x * 0.58, -7.8, 7.8);
      const targetZ = isGba ? clamp(-ballK.y * 0.35, -3.2, 3.2) : clamp(-ballK.y * 0.25, -2.5, 2.5);
      this._scratchTarget.set(targetX, 1.15, targetZ);
      if (isGba) {
        this._scratchPos.set(targetX * 0.88, 9.8, 14.8);
      } else {
        this._scratchPos.set(targetX * 0.82, 13.8, 21.5);
      }
      if (this._snapCamera) {
        this.camTarget.copy(this._scratchTarget);
        this.camPos.copy(this._scratchPos);
        this._snapCamera = false;
      } else {
        this.camTarget.lerp(this._scratchTarget, 0.12);
        this.camPos.lerp(this._scratchPos, 0.10);
      }
    } else {
      const targetAngle = this.lastPossSide === 0 ? Math.PI : 0;
      this.orbitAngle = this._snapCamera ? targetAngle : lerp(this.orbitAngle, targetAngle, 0.06);
      const camX = Math.cos(this.orbitAngle) * 19.5;
      const camZ = Math.sin(this.orbitAngle) * 14.0;
      this._scratchPos.set(camX, 11.2, camZ);
      this._scratchTarget.set(clamp(ballK.x * 0.55, -8, 8), 1.4, clamp(-ballK.y * 0.35, -3.5, 3.5));
      if (this._snapCamera) {
        this.camPos.copy(this._scratchPos);
        this.camTarget.copy(this._scratchTarget);
        this._snapCamera = false;
      } else {
        this.camPos.lerp(this._scratchPos, 0.08);
        this.camTarget.lerp(this._scratchTarget, 0.12);
      }
    }

    // Pass 3: Update active player rigs (GBA HD-2D sprites or 3D IK rigs) and identify ball owner
    let ownerPose = null;
    let ownerRig = null;
    for (let i = 0; i < 10; i++) {
      const pose = this._framePoses[i];
      const rig = activeRigs[i];
      if (!pose || !rig) continue;
      rig.update(pose, dt, this.camPos);
      if (pose.isOwner) {
        ownerPose = pose;
        ownerRig = rig;
      }
    }

    // Pass 4: Couple ball directly to owner's 3D hand sockets (or smooth release/catch blend into flight)
    const ownerSockets = ownerRig ? ownerRig.getHandWorldSockets() : null;
    const coupledBall = this.ballCoupler.update(ballK, ownerPose, ownerSockets, dt);

    if (isGba) {
      this.pixelBallSprite.position.set(coupledBall.x, coupledBall.y, coupledBall.z);
      if (dt > 0) {
        this._pixelBallPhase += coupledBall.spinRate * dt * 0.85;
      }
      const bFrame = Math.floor(((this._pixelBallPhase % 4) + 4) % 4);
      if (this.pixelBallMat.map !== this.pixelBallTextures[bFrame]) {
        this.pixelBallMat.map = this.pixelBallTextures[bFrame];
      }
    } else {
      this.ballMesh.position.set(coupledBall.x, coupledBall.y, coupledBall.z);
      if (dt > 0) {
        this.ballMesh.rotation.z -= coupledBall.spinRate * dt;
        this.ballMesh.rotation.x += coupledBall.spinRate * 0.45 * dt;
      }
    }

    const shadowScale = clamp(1.0 + coupledBall.y * 0.12, 1.0, 1.65);
    this.ballShadow.position.set(coupledBall.x, 0.012, coupledBall.z);
    this.ballShadow.scale.set(shadowScale, shadowScale, 1);
    this.ballShadow.material.opacity = clamp(0.42 - coupledBall.y * 0.065, 0.08, 0.42);

    // Shot-arc trajectory ribbon (starts smoothly from exact shooting hand release point)
    if (first.game_phase === 2 || ballK.state === 3) {
      const rimX = attackRimX;
      const b0 = extractWireBall(first);
      const b1 = extractWireBall(next);
      const arcStyle = classifyShotArcStyle(b0, b1, rimX, false);
      this.trailMat.color.setHex(ARC_COLORS[arcStyle] ?? ARC_COLORS.jumper);
      if (dt > 0 || this.trailCount === 0) {
        if (this.trailCount >= MAX_TRAIL_POINTS) {
          this.trailPositions.copyWithin(0, 3, MAX_TRAIL_POINTS * 3);
          this.trailCount = MAX_TRAIL_POINTS - 1;
        }
        const off = this.trailCount * 3;
        this.trailPositions[off] = coupledBall.x;
        this.trailPositions[off + 1] = coupledBall.y;
        this.trailPositions[off + 2] = coupledBall.z;
        this.trailCount += 1;
        this.trailAttr.needsUpdate = true;
        this.trailGeo.setDrawRange(0, this.trailCount);
      }
      this.trailLine.visible = true;
    } else if (this.trailCount > 0) {
      this.trailCount = 0;
      this.trailGeo.setDrawRange(0, 0);
      this.trailLine.visible = false;
    }

    // Rim & net spring animation (downward breakaway flex + swish ripple from playbackEffects)
    const fxList = Array.isArray(effects) ? effects : [];
    for (const h of this.hoops) {
      const dRim = Math.hypot(coupledBall.x - h.rimX, -coupledBall.z);
      if (dRim < 0.42 && Math.abs(coupledBall.y - 3.048) < 0.36) {
        h.flex = Math.max(h.flex, 0.18);
        h.netRipple = Math.max(h.netRipple, 1.0);
      }
      if (fxList.some((fx) => fx && fx.kind === 'swish' && fx.end === h.dir)) {
        h.netRipple = Math.max(h.netRipple, 1.0);
      }
      h.flex *= 0.86;
      h.netRipple *= 0.90;
      // Positive dir * flex rotates rim offset (-dir * 0.24, 0, 0) downward (-Y) on both ends
      h.rimPivot.rotation.z = h.dir * h.flex;
      const netS = 1.0 + Math.sin(clockSec * 28) * h.netRipple * 0.14;
      h.netMesh.scale.set(netS, 1.0 - h.netRipple * 0.08, netS);
    }

    this.camera.position.copy(this.camPos);
    this.camera.lookAt(this.camTarget);
    this.renderer.render(this.scene, this.camera);
  }

  dispose() {
    for (const r of this.rigs) {
      this.scene.remove(r.root);
      r.dispose();
    }
    this.rigs.length = 0;
    for (const g of this.gbaRigs) {
      this.scene.remove(g.root);
      g.dispose();
    }
    this.gbaRigs.length = 0;
    if (this.pixelBallMat) this.pixelBallMat.map = null;
    for (const t of this.pixelBallTextures) t.dispose();
    this.pixelBallTextures.length = 0;
    disposeObjectTree(this.scene);
    this.renderer.dispose();
  }
}
