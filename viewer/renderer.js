import { courtGeometry, drawCourt } from './court.js';
import { COVERAGE_LABELS, DECISION_LABELS } from './codec.js';
import { continuousTrack, createCourtLabelMeasurer, drawCourtLabel, placeCourtLabels } from './court-labels.js';
import { ballTrailFor, playerLift, projectBall, sampleBall } from './motion-projection.js';
import { activeDefenseLabel } from './defense-labels.js';
import { displayPlayerName } from './display-name.js';

export const ACTION_LABELS = [
  '站位', '慢跑', '冲刺', '运球', '突破', '背打', '掩护', '绕掩护',
  '传球', '接球', '跳投', '上篮', '扣篮', '滑步', '扑防', '封堵',
  '卡位', '篮板', '扑抢', '倒地',
];

export const PHASE_NAMES = [
  '跳球准备', '活球进攻', '投篮飞行', '篮板争抢', '鸣哨待裁',
  '挑战复核', '罚球回合', '发球回合', '暂停中', '节间休息', '比赛结束',
];

const PLAYBOOK_LABELS = {
  spread_pnr: '拉开空间挡拆',
  horns_flare: '牛角外弹掩护',
  split_action: '弱侧无球传切',
  high_post_hub: '高位策应',
  five_out_delay: '五外手递手',
  spain_pnr: '西班牙挡拆',
  post_iso: '低位单打',
  ato_quick_three: '暂停后三分',
  freelance: '自由流动进攻',
};

function lerp(a, b, t) {
  return a + (b - a) * t;
}

function shortDisplayName(info, jersey) {
  const cleaned = displayPlayerName(info);
  if (!cleaned) return `#${jersey}`;
  return cleaned.split(/\s+/).pop() || `#${jersey}`;
}

function lerpAngle(angA, angB, t) {
  let diff = angB - angA;
  while (diff > Math.PI) diff -= Math.PI * 2;
  while (diff < -Math.PI) diff += Math.PI * 2;
  return angA + diff * t;
}

export class CourtRenderer {
  constructor(canvas) {
    this.canvas = canvas;
    this.ctx = canvas.getContext('2d');
    this.labelMeasurer = createCourtLabelMeasurer(this.ctx);
    document.fonts?.addEventListener('loadingdone', () => this.labelMeasurer.clear());
    document.fonts?.addEventListener('loadingerror', () => this.labelMeasurer.clear());
    this.floor = document.createElement('canvas');
    this.court = null;
    this.header = null;
    this.rosterMap = new Map();
    this.showDebug = false;
    // Tactical layers (ARCH §10.5): each independently toggleable.
    this.layers = { cone: true, screen: true, matchup: true, trail: true, gravity: true, pass: true };
    this.labelSlots = new Map();
    this.setRule('nba');
  }

  setRule(ruleId) {
    this.ruleId = ruleId;
    this.updateGeometry(null);
  }

  updateGeometry(header) {
    this.header = header;
    this.resetLabelLayout();
    this.rosterMap = new Map((header?.roster ?? []).map((player) => [player.roster_idx, player]));
    this.court = courtGeometry(this.ruleId, header);
    const { length, width, apronX, apronY } = this.court;
    this.canvas.style.setProperty('--court-aspect', (length + 2 * apronX) / (width + 2 * apronY));
    this.floor.width = 0;
  }

  resetLabelLayout() {
    this.labelSlots.clear();
  }

  render(frame, header, debugFrame = null) {
    this.renderInterpolated(frame, frame, 0, header, debugFrame);
  }

  renderInterpolated(frameA, frameB, alpha, header, debugFrame = null, coach = null, history = [], effects = []) {
    if (header !== this.header) this.updateGeometry(header);
    const ctx = this.ctx;
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    const cssW = this.canvas.clientWidth;
    const cssH = this.canvas.clientHeight;
    if (!cssW || !cssH) return;
    const w = Math.round(cssW * dpr);
    const h = Math.round(cssH * dpr);
    const compact = cssW < 600;
    const { length, width, apronX, apronY } = this.court;
    const scale = Math.min(w / (length + apronX * 2), h / (width + apronY * 2));
    const ox = w / 2;
    const oy = h / 2;
    const toPx = (xm, ym) => [ox + xm * scale, oy - ym * scale];
    if (this.canvas.width !== w || this.canvas.height !== h) {
      this.resetLabelLayout();
      this.canvas.width = w;
      this.canvas.height = h;
    }
    if (this.floor.width !== w || this.floor.height !== h) {
      this.floor.width = w;
      this.floor.height = h;
      drawCourt(this.floor.getContext('2d'), this.court, ox, oy, scale);
    }
    ctx.clearRect(0, 0, w, h);
    ctx.drawImage(this.floor, 0, 0);

    const baseFrame = frameA ?? frameB;
    if (!baseFrame) return;

    const fA = frameA || baseFrame;
    const fB = frameB || baseFrame;
    const t = fA === fB ? 0 : Math.max(0, Math.min(1, alpha));

    // Interpolated player states
    const interpPlayers = [];
    for (let s = 0; s < 10; s++) {
      const pB = fB.players[s];
      const pA = fA.players[s];
      const pCur = pA;
      if (!pCur || pCur.roster_idx === 0xff) {
        interpPlayers.push(null);
        continue;
      }
      let xm = pCur.x_mm / 1000;
      let ym = pCur.y_mm / 1000;
      let ang = (pCur.facing_bin / 256) * Math.PI * 2;
      if (pA && pB && pA.roster_idx === pB.roster_idx && pA.roster_idx !== 0xff) {
        const ax = pA.x_mm / 1000;
        const ay = pA.y_mm / 1000;
        const bx = pB.x_mm / 1000;
        const by = pB.y_mm / 1000;
        if (Math.hypot(bx - ax, by - ay) < 3.5) {
          xm = lerp(ax, bx, t);
          ym = lerp(ay, by, t);
          const angA = (pA.facing_bin / 256) * Math.PI * 2;
          const angB = (pB.facing_bin / 256) * Math.PI * 2;
          ang = lerpAngle(angA, angB, t);
        }
      }
      interpPlayers.push({ slot: s, p: pCur, xm, ym, ang });
    }

    // Film-room debug target lines
    if (this.showDebug && debugFrame) {
      for (const item of interpPlayers) {
        if (!item) continue;
        const ds = debugFrame.player_debug[item.slot];
        if (!ds) continue;
        const [px, py] = toPx(item.xm, item.ym);
        const [tx, ty] = toPx(ds.target_x_cm / 100, ds.target_y_cm / 100);
        ctx.strokeStyle = item.p.roster_idx < 15 ? 'rgba(96,165,250,0.45)' : 'rgba(248,113,113,0.45)';
        ctx.setLineDash([4 * dpr, 4 * dpr]);
        ctx.beginPath();
        ctx.moveTo(px, py);
        ctx.lineTo(tx, ty);
        ctx.stroke();
        ctx.setLineDash([]);
      }
    }

    // Rings and impact cues stay under the action; score text is placed last.
    const reduced = window.matchMedia('(prefers-reduced-motion: reduce)').matches;
    for (const f of effects) {
      const p = reduced ? 0 : f.progress;
      const a = 1 - f.progress;
      if (f.kind === 'bounce') {
        const [fxPx, fyPx] = toPx(f.x, f.y);
        ctx.strokeStyle = `rgba(251, 191, 36, ${(0.55 * a).toFixed(2)})`;
        ctx.lineWidth = 1.8 * dpr;
        ctx.beginPath();
        ctx.arc(fxPx, fyPx, (0.20 + p * 0.45) * scale, 0, Math.PI * 2);
        ctx.stroke();
      } else if (f.kind === 'whistle') {
        const [wxPx, wyPx] = toPx(f.x, f.y);
        ctx.strokeStyle = `rgba(250, 204, 21, ${(0.90 * a).toFixed(2)})`;
        ctx.lineWidth = 2.8 * dpr;
        ctx.beginPath();
        ctx.arc(wxPx, wyPx, (0.35 + p * 1.15) * scale, 0, Math.PI * 2);
        ctx.stroke();
      } else if (f.kind === 'board') {
        const boardX = f.end * (length / 2 - this.court.board);
        const [bxPx, by0] = toPx(boardX, -this.court.boardWidth * 0.5);
        const [, by1] = toPx(boardX, this.court.boardWidth * 0.5);
        ctx.strokeStyle = `rgba(224, 242, 254, ${(0.88 * a).toFixed(2)})`;
        ctx.lineWidth = (4.0 * dpr) * (0.6 + 0.5 * a);
        ctx.beginPath();
        ctx.moveTo(bxPx, by0);
        ctx.lineTo(bxPx, by1);
        ctx.stroke();
      } else if (f.kind === 'rim') {
        const [rxPx, ryPx] = toPx(f.end * (length / 2 - this.court.rim), 0);
        const rBase = this.court.rimRadius * scale;
        ctx.strokeStyle = `rgba(251, 146, 60, ${(0.90 * a).toFixed(2)})`;
        ctx.lineWidth = 3.0 * dpr;
        ctx.beginPath();
        ctx.arc(rxPx, ryPx, rBase * (1 + p * 1.6), 0, Math.PI * 2);
        ctx.stroke();
      } else if (f.kind === 'swish') {
        const [rxPx, ryPx] = toPx(f.end * (length / 2 - this.court.rim), 0);
        const rBase = this.court.rimRadius * scale;
        ctx.strokeStyle = `rgba(74, 222, 128, ${(0.92 * a).toFixed(2)})`;
        ctx.lineWidth = 3.2 * dpr;
        ctx.beginPath();
        ctx.arc(rxPx, ryPx, rBase * (1 + p * 2.4), 0, Math.PI * 2);
        ctx.stroke();
      }
    }

    // Tactical underlays (ARCH §10.5): 1.5 s player trails, own matchups / domino, facing cones.
    const sidecar = coach?.sidecar;
    if (this.layers.trail && history && history.length > 1) {
      for (const item of interpPlayers) {
        if (!item) continue;
        const track = continuousTrack(history, item.slot, item.p.roster_idx, baseFrame.tick);
        for (let k = 0; k < track.length - 1; k += 1) {
          const q = track[k];
          const [qx, qy] = toPx(q.x_mm / 1000, q.y_mm / 1000);
          const fade = (k + 1) / track.length;
          ctx.fillStyle = `rgba(${q.roster_idx < 15 ? '96,165,250' : '248,113,113'},${0.08 + 0.22 * fade})`;
          ctx.beginPath();
          ctx.arc(qx, qy, Math.max(1.2, 2.6 * fade) * dpr, 0, Math.PI * 2);
          ctx.fill();
        }
      }
    }
    if (this.layers.matchup) {
      for (const { defender, attacker, changed } of coach?.matchups ?? []) {
        const def = interpPlayers[defender];
        const off = interpPlayers[attacker];
        if (!def || !off) continue;
        const [ax, ay] = toPx(def.xm, def.ym);
        const [bx, by] = toPx(off.xm, off.ym);
        ctx.strokeStyle = changed ? 'rgba(251,146,60,0.85)' : 'rgba(226,232,240,0.28)';
        ctx.lineWidth = (changed ? 2 : 1) * dpr;
        ctx.setLineDash(changed ? [6 * dpr, 4 * dpr] : []);
        ctx.beginPath();
        ctx.moveTo(ax, ay);
        ctx.lineTo(bx, by);
        ctx.stroke();
        ctx.setLineDash([]);
      }
    }
    if (this.layers.cone) {
      for (const item of interpPlayers) {
        if (!item) continue;
        const [px, py] = toPx(item.xm, item.ym);
        const reach = 1.6 * scale;
        const half = Math.PI / 4;
        const home = item.p.roster_idx < 15;
        const grad = ctx.createRadialGradient(px, py, 0, px, py, reach);
        grad.addColorStop(0, home ? 'rgba(96,165,250,0.30)' : 'rgba(248,113,113,0.30)');
        grad.addColorStop(1, 'rgba(0,0,0,0)');
        ctx.fillStyle = grad;
        ctx.beginPath();
        ctx.moveTo(px, py);
        ctx.arc(px, py, reach, -(item.ang + half), -(item.ang - half));
        ctx.closePath();
        ctx.fill();
      }
    }

    // Draw players (circles first, collision-aware labels in second pass so bodies are never covered)
    const playerCircles = [];
    const pendingLabels = [];
    const reservedLabelAreas = [];
    const previous = history.at(-2);
    const samePhase = previous?.tick === baseFrame.tick - 1 && previous.quarter === baseFrame.quarter
      && previous.game_phase === baseFrame.game_phase;
    const queueLabel = (id, x, y, r, priority, color, texts, size) => {
      const font = `600 ${size}px -apple-system, BlinkMacSystemFont, "PingFang SC", sans-serif`;
      const variants = [...new Set(texts.filter(Boolean))].map((text) => this.labelMeasurer.measure(text, font, dpr));
      if (variants.length) pendingLabels.push({ id, x, y, r, priority, color, variants });
    };
    for (const item of interpPlayers) {
      if (!item) continue;
      const { slot: s, p, xm, ym, ang } = item;
      const isHome = p.roster_idx < 15;
      const [px, py] = toPx(xm, ym);
      const rad = Math.max(0.40 * scale, (compact ? 6 : 8) * dpr);
      const hasBall = baseFrame.ball_owner_slot === s;
      const isScreening = p.visible_action === 6 || (p.public_flags & 0x02) !== 0;
      const isAirborne = (p.public_flags & 0x04) !== 0;
      const inContact = (p.public_flags & 0x40) !== 0;
      const isFinishing = isAirborne && (p.visible_action === 11 || p.visible_action === 12);
      const prevPlayer = samePhase ? previous.players[s] : null;
      const lift = playerLift(p, prevPlayer, t, reduced);
      const drawY = py - lift * dpr;
      const drawRad = isAirborne ? rad * (isFinishing ? 1.14 : 1.08) : rad;
      const info = this.rosterMap.get(p.roster_idx);
      const jersey = info?.jersey_number_code === 100 ? '00' : (info?.jersey_number_code ?? p.roster_idx);
      playerCircles.push({ x: px, y: drawY, r: drawRad });

      // Show first grounded contact through the shadow, never through a
      // fabricated player height on a grounded frame.
      const landed = !isAirborne && prevPlayer?.roster_idx === p.roster_idx && (prevPlayer.public_flags & 4);
      if (isAirborne || (landed && !reduced)) {
        const opacity = isAirborne ? 0.45 - lift * 0.018 : 0.27 * (1 - t);
        ctx.fillStyle = `rgba(0, 0, 0, ${opacity.toFixed(2)})`;
        ctx.beginPath();
        ctx.ellipse(px, py + rad * 0.28, rad * (1.03 - lift * 0.018), rad * 0.43, 0, 0, Math.PI * 2);
        ctx.fill();
      }

      // Subtle tactical action halos
      if (p.visible_action === 4) {
        ctx.strokeStyle = 'rgba(56, 189, 248, 0.65)';
        ctx.lineWidth = 2.2 * dpr;
        ctx.beginPath();
        ctx.arc(px, drawY, drawRad * 1.38, -ang - 0.85, -ang + 0.85);
        ctx.stroke();
      } else if (p.visible_action === 5) {
        ctx.strokeStyle = 'rgba(251, 146, 60, 0.72)';
        ctx.lineWidth = 2.4 * dpr;
        ctx.beginPath();
        ctx.arc(px, drawY, drawRad * 1.32, 0, Math.PI * 2);
        ctx.stroke();
      } else if (p.visible_action === 7) {
        ctx.strokeStyle = 'rgba(34, 211, 238, 0.65)';
        ctx.lineWidth = 1.8 * dpr;
        ctx.setLineDash([3 * dpr, 3 * dpr]);
        ctx.beginPath();
        ctx.arc(px, drawY, drawRad * 1.32, 0, Math.PI * 2);
        ctx.stroke();
        ctx.setLineDash([]);
      } else if (p.visible_action === 12 && isAirborne) {
        ctx.strokeStyle = 'rgba(250, 204, 21, 0.88)';
        ctx.lineWidth = 2.6 * dpr;
        ctx.beginPath();
        ctx.arc(px, drawY, drawRad * 1.42, 0, Math.PI * 2);
        ctx.stroke();
      } else if (p.visible_action === 14 || p.visible_action === 15) {
        ctx.strokeStyle = 'rgba(248, 113, 113, 0.65)';
        ctx.lineWidth = 2.0 * dpr;
        ctx.beginPath();
        ctx.arc(px, drawY, drawRad * 1.34, -ang - 1.0, -ang + 1.0);
        ctx.stroke();
      }

      // Facing vector
      ctx.strokeStyle = hasBall ? '#fde047' : 'rgba(255,255,255,0.68)';
      ctx.lineWidth = (hasBall ? 2.8 : 1.4) * dpr;
      ctx.beginPath();
      ctx.moveTo(px, drawY);
      ctx.lineTo(px + Math.cos(ang) * drawRad * 1.42, drawY - Math.sin(ang) * drawRad * 1.42);
      ctx.stroke();

      // Screen Wall T-Bar visual cue (#facc15)
      if (isScreening) {
        const fx = Math.cos(ang);
        const fy = -Math.sin(ang);
        const bx = -fy;
        const by = fx;
        const barX = px + fx * drawRad * 1.38;
        const barY = drawY + fy * drawRad * 1.38;
        const halfBar = drawRad * 1.2;
        ctx.strokeStyle = '#facc15';
        ctx.lineWidth = 2.6 * dpr;
        ctx.lineCap = 'round';
        ctx.beginPath();
        ctx.moveTo(px + fx * drawRad * 0.95, drawY + fy * drawRad * 0.95);
        ctx.lineTo(barX, barY);
        ctx.moveTo(barX - bx * halfBar, barY - by * halfBar);
        ctx.lineTo(barX + bx * halfBar, barY + by * halfBar);
        ctx.stroke();
        ctx.lineCap = 'butt';
      }

      // Player halo when holding ball
      if (hasBall) {
        ctx.strokeStyle = 'rgba(250, 204, 21, 0.42)';
        ctx.lineWidth = 3 * dpr;
        ctx.beginPath();
        ctx.arc(px, drawY, drawRad * 1.3, 0, Math.PI * 2);
        ctx.stroke();
      }

      // Player circle
      ctx.fillStyle = isHome ? '#1d4ed8' : '#b91c1c';
      ctx.beginPath();
      ctx.arc(px, drawY, drawRad, 0, Math.PI * 2);
      ctx.fill();
      ctx.strokeStyle = hasBall ? '#facc15' : (isScreening ? '#fde047' : (inContact ? '#fb923c' : '#f8fafc'));
      ctx.lineWidth = (hasBall || inContact ? 2.4 : 1.6) * dpr;
      ctx.stroke();

      // Jersey number
      ctx.fillStyle = '#ffffff';
      ctx.font = `700 ${Math.max(8, Math.round(drawRad * 0.92))}px -apple-system, sans-serif`;
      ctx.textAlign = 'center';
      ctx.textBaseline = 'middle';
      ctx.fillText(String(jersey), px, drawY + 0.5 * dpr);

      if (!compact || hasBall || isScreening) {
        const shortName = shortDisplayName(info, jersey);
        const inJump = baseFrame.game_phase === 0 ||
          (baseFrame.game_phase === 1 && baseFrame.possession_side === 2 && baseFrame.ball_state === 4);
        const act = p.visible_action === 17 && inJump ? '跳球' : (ACTION_LABELS[p.visible_action] || '');
        const labelFont = Math.max((compact ? 9 : 10) * dpr, Math.round(rad * 0.72));
        const texts = compact ? [act] : [act ? `${shortName} · ${act}` : shortName, shortName];
        queueLabel(`player:${p.roster_idx}`, px, drawY, drawRad, hasBall ? 0 : (isScreening ? 2 : 3),
          isScreening ? '#fde047' : '#f1f5f9', texts, labelFont);
      }

      if (this.showDebug && debugFrame && debugFrame.player_debug[s]) {
        const ds = debugFrame.player_debug[s];
        const barW = rad * 2;
        const bx0 = px - rad;
        const by0 = drawY - drawRad - 7 * dpr;
        ctx.fillStyle = 'rgba(15,23,42,0.85)';
        ctx.fillRect(bx0, by0, barW, 4 * dpr);
        ctx.fillStyle = '#22c55e';
        ctx.fillRect(bx0, by0, barW * (ds.cum_stamina / 100), 4 * dpr);
      }
    }

    // Tactical overlays (ARCH §10.5): screen quality, Top-2 pass candidates with intercept
    // risk, shooter gravity (pass value) and the handler's EPV / last decision blackboard.
    if (this.layers.screen) {
      for (const item of interpPlayers) {
        if (!item || !(item.p.visible_action === 6 || (item.p.public_flags & 0x02) !== 0)) continue;
        const [px, py] = toPx(item.xm, item.ym);
        // SCD1 has team-level on-ball readiness, not the individual screener ID.
        ctx.strokeStyle = 'rgba(148,163,184,0.7)';
        ctx.lineWidth = 2 * dpr;
        ctx.beginPath();
        ctx.arc(px, py, Math.max(0.40 * scale, (compact ? 6 : 8) * dpr) + 4 * dpr, 0, Math.PI * 2);
        ctx.stroke();
      }
    }
    if (coach?.decisionValid) {
      const handler = interpPlayers[coach.handlerSlot];
      const targets = coach.candidates;
      if (this.layers.gravity) {
        for (const t of targets) {
          const target = interpPlayers[t.slot];
          if (!target) continue;
          const [tx, ty] = toPx(target.xm, target.ym);
          const rad = Math.max(0.40 * scale, (compact ? 6 : 8) * dpr);
          ctx.fillStyle = `rgba(250,204,21,${Math.min(0.45, Math.max(0.08, t.value / 200))})`;
          ctx.beginPath();
          ctx.arc(tx, ty, rad * (1 + Math.min(1.2, Math.max(0, t.value) / 120)), 0, Math.PI * 2);
          ctx.fill();
        }
      }
      if (this.layers.pass && handler) {
        const [hx, hy] = toPx(handler.xm, handler.ym);
        for (const t of targets) {
          const target = interpPlayers[t.slot];
          if (!target) continue;
          const [tx, ty] = toPx(target.xm, target.ym);
          ctx.strokeStyle = 'rgba(250,204,21,0.9)';
          ctx.lineWidth = 2 * dpr;
          ctx.setLineDash(t.rank === 1 ? [] : [5 * dpr, 4 * dpr]);
          ctx.beginPath();
          ctx.moveTo(hx, hy);
          ctx.lineTo(tx, ty);
          ctx.stroke();
          ctx.setLineDash([]);
          const mx = (hx + tx) / 2;
          const my = (hy + ty) / 2;
          const label = `${(t.value / 100).toFixed(2)} · 拦截 ${(t.risk / 10).toFixed(0)}%`;
          if (!compact) queueLabel(`pass:${handler.p.roster_idx}:${target.p.roster_idx}`, mx, my, 0, 4,
            '#fde047', [label], 11 * dpr);
        }
      }
      if (handler) {
        const [hx, hy] = toPx(handler.xm, handler.ym);
        const decision = sidecar.decision_action >= 0 && sidecar.decision_action < DECISION_LABELS.length ? DECISION_LABELS[sidecar.decision_action] : '—';
        const coverage = sidecar.observed_coverage < COVERAGE_LABELS.length ? COVERAGE_LABELS[sidecar.observed_coverage] : '—';
        const label = `${decision} · EPV ${(sidecar.handler_epv_centi / 100).toFixed(2)} · 对方${coverage}${sidecar.screen_ready_ticks >= 2 ? ' · 持球掩护就位' : ''}`;
        const terse = `${decision} · EPV ${(sidecar.handler_epv_centi / 100).toFixed(2)}`;
        queueLabel(`decision:${handler.p.roster_idx}`, hx, hy, Math.max(0.4 * scale, 8 * dpr), 1,
          '#e2e8f0', compact ? [decision] : [label, terse], (compact ? 10 : 11) * dpr);
      }
    }

    // Physical body-contact clash indicators `)(` between colliding opposing players
    for (let i = 0; i < 5; i++) {
      const a = interpPlayers[i];
      if (!a) continue;
      for (let j = 5; j < 10; j++) {
        const b = interpPlayers[j];
        if (!b) continue;
        if (((a.p.public_flags & 0x40) === 0 && (b.p.public_flags & 0x40) === 0)) continue;
        const distM = Math.hypot(b.xm - a.xm, b.ym - a.ym);
        if (distM > 1.25) continue;
        const [axPx, ayPx] = toPx(a.xm, a.ym);
        const [bxPx, byPx] = toPx(b.xm, b.ym);
        const mxPx = (axPx + bxPx) * 0.5;
        const myPx = (ayPx + byPx) * 0.5;
        const dx = bxPx - axPx;
        const dy = byPx - ayPx;
        const angSep = Math.atan2(dy, dx);
        const clashR = Math.max(5 * dpr, 0.22 * scale);
        const hardClash =
          a.p.visible_action === 6 || b.p.visible_action === 6 ||
          a.p.visible_action === 5 || b.p.visible_action === 5 ||
          a.p.visible_action === 4 || b.p.visible_action === 4 ||
          a.p.visible_action === 16 || b.p.visible_action === 16;
        ctx.strokeStyle = hardClash ? 'rgba(250, 204, 21, 0.92)' : 'rgba(251, 146, 60, 0.78)';
        ctx.lineWidth = (hardClash ? 2.4 : 1.8) * dpr;
        const sepOff = Math.max(3 * dpr, 0.14 * scale);
        const ux = Math.cos(angSep);
        const uy = Math.sin(angSep);
        ctx.beginPath();
        ctx.arc(mxPx - ux * sepOff, myPx - uy * sepOff, clashR, angSep - 0.85, angSep + 0.85);
        ctx.stroke();
        ctx.beginPath();
        ctx.arc(mxPx + ux * sepOff, myPx + uy * sepOff, clashR, angSep + Math.PI - 0.85, angSep + Math.PI + 0.85);
        ctx.stroke();
      }
    }

    const trail = ballTrailFor(history, fA, fB, t);

    // Pass trajectories share the same height projection as the rendered ball.
    if (baseFrame.ball_state === 2 && trail.length > 1) {
      ctx.strokeStyle = 'rgba(253, 224, 71, 0.78)';
      ctx.lineWidth = 2.0 * dpr;
      ctx.setLineDash([5 * dpr, 4 * dpr]);
      ctx.beginPath();
      for (let i = 0; i < trail.length; i++) {
        const { x, y } = projectBall(trail[i], toPx, scale, dpr);
        if (i === 0) ctx.moveTo(x, y);
        else ctx.lineTo(x, y);
      }
      ctx.stroke();
      ctx.setLineDash([]);
    }

    // Ball motion trail differentiated by pass, shot, or loose rebound carom
    if (trail.length > 1 && !reduced) {
      for (let i = 0; i < trail.length - 1; i++) {
        const pt = trail[i];
        const { x, y } = projectBall(pt, toPx, scale, dpr);
        const ratio = (i + 1) / trail.length;
        const color = pt.state === 2
          ? `rgba(253, 224, 71, ${(0.14 + 0.25 * ratio).toFixed(2)})`
          : pt.state === 4
            ? `rgba(254, 215, 170, ${(0.14 + 0.24 * ratio).toFixed(2)})`
            : `rgba(249, 115, 22, ${(0.16 + 0.34 * ratio).toFixed(2)})`;
        ctx.fillStyle = color;
        ctx.beginPath();
        ctx.arc(x, y, Math.max(2 * dpr, 0.16 * scale * ratio), 0, Math.PI * 2);
        ctx.fill();
      }
    }

    const ball = sampleBall(fA, fB, t);
    const { x: bxPx, y: liftY, groundY: byPx, radius: ballRad, shadowScale: shScale, dribble } = projectBall(ball, toPx, scale, dpr);
    playerCircles.push({ x: bxPx, y: liftY, r: ballRad });
    for (const end of [-1, 1]) {
      const [rx, ry] = toPx(end * (length / 2 - this.court.rim), 0);
      playerCircles.push({ x: rx, y: ry, r: this.court.rimRadius * scale + 2 * dpr });
      // Prefer the apron outside the baseline, not the pile below the rim.
      for (const f of effects.filter((fx) => fx.kind === 'swish' && fx.end === end)) {
        const [ax] = toPx(end * (length / 2 + apronX * 0.47), 0);
        const y = ry - (17 + (reduced ? 0 : 14 * f.progress)) * dpr;
        queueLabel(`score:${f.side}:${f.tick}`, ax, y, 0, -1, '#fde047', [`+${f.pts}`], (compact ? 13 : 16) * dpr);
      }
    }

    // Mark the actual floor projection while a free ball is elevated; dribble
    // only follows its archived height samples, with no invented floor bounce.
    if (ball.z > 1.35 && [2, 3, 4].includes(ball.state)) {
      ctx.strokeStyle = 'rgba(15, 23, 42, 0.63)';
      ctx.lineWidth = 2 * dpr;
      ctx.setLineDash([3 * dpr, 3 * dpr]);
      ctx.beginPath();
      ctx.moveTo(bxPx, liftY);
      ctx.lineTo(bxPx, byPx);
      ctx.stroke();
      ctx.setLineDash([]);
      ctx.strokeStyle = 'rgba(255, 255, 255, 0.82)';
      ctx.lineWidth = dpr;
      ctx.beginPath();
      ctx.ellipse(bxPx, byPx, 4 * dpr, 2.4 * dpr, 0, 0, Math.PI * 2);
      ctx.stroke();
    }

    // Dribbling has a smaller, stronger moving shadow beneath the held side.
    ctx.fillStyle = `rgba(0,0,0,${((dribble ? 0.62 : 0.52) * shScale).toFixed(2)})`;
    ctx.beginPath();
    ctx.ellipse(bxPx, byPx + 2 * dpr, ballRad * 0.92 * shScale, ballRad * 0.52 * shScale, 0, 0, Math.PI * 2);
    ctx.fill();

    // Elevated basketball
    ctx.fillStyle = '#f97316';
    ctx.beginPath();
    ctx.arc(bxPx, liftY, ballRad, 0, Math.PI * 2);
    ctx.fill();
    ctx.strokeStyle = '#431407';
    ctx.lineWidth = 1.5 * dpr;
    ctx.stroke();

    // Canvas dead-ball / whistle / challenge status pill so clock freezes never look stuck
    if (baseFrame.game_phase === 4 || baseFrame.game_phase === 5 || baseFrame.game_phase === 8) {
      const statusTxt = baseFrame.game_phase === 5
        ? '挑战复核窗口 · 比赛暂停中'
        : baseFrame.game_phase === 4
          ? '裁判鸣哨待裁 · 死球'
          : '球队暂停中';
      const stFont = Math.round((compact ? 10 : 12) * dpr);
      ctx.font = `700 ${stFont}px -apple-system, BlinkMacSystemFont, "PingFang SC", sans-serif`;
      const sw = ctx.measureText(statusTxt).width + 16 * dpr;
      const sh = stFont + 10 * dpr;
      const sx = w - sw - 10 * dpr;
      const sy = 10 * dpr;
      reservedLabelAreas.push({ x: sx, y: sy, w: sw, h: sh });
      ctx.fillStyle = 'rgba(120, 53, 15, 0.88)';
      ctx.fillRect(sx, sy, sw, sh);
      ctx.strokeStyle = 'rgba(250, 204, 21, 0.78)';
      ctx.lineWidth = 1.2 * dpr;
      ctx.strokeRect(sx, sy, sw, sh);
      ctx.fillStyle = '#fef3c7';
      ctx.textAlign = 'left';
      ctx.textBaseline = 'middle';
      ctx.fillText(statusTxt, sx + 8 * dpr, sy + sh / 2);
    }

    // Plan selection stays in the coach controls. This badge only describes
    // the concrete defensive rule selected by the current authorized frame.
    const defense = activeDefenseLabel(baseFrame, debugFrame, header, this.showDebug);
    if (defense) {
      const playKey = header.play_dict?.find(([i]) => i === debugFrame.active_play_idx)?.[1];
      const playZh = Object.hasOwn(PLAYBOOK_LABELS, playKey) ? PLAYBOOK_LABELS[playKey] : '未指定';
      const badgeTxt = compact ? `防守规则：${defense.label}` : `战术：${playZh}  |  防守规则：${defense.label}`;
      const badgeFont = Math.round((compact ? 10 : 12) * dpr);
      ctx.font = `600 ${badgeFont}px -apple-system, BlinkMacSystemFont, "PingFang SC", sans-serif`;
      const bw = ctx.measureText(badgeTxt).width + 16 * dpr;
      const bh = badgeFont + 10 * dpr;
      const bx = 10 * dpr;
      const by = 10 * dpr;
      reservedLabelAreas.push({ x: bx, y: by, w: bw, h: bh });
      ctx.fillStyle = 'rgba(11, 16, 23, 0.80)';
      ctx.fillRect(bx, by, bw, bh);
      ctx.strokeStyle = 'rgba(250, 204, 21, 0.55)';
      ctx.lineWidth = 1 * dpr;
      ctx.strokeRect(bx, by, bw, bh);
      ctx.fillStyle = '#f8fafc';
      ctx.textAlign = 'left';
      ctx.textBaseline = 'middle';
      ctx.fillText(badgeTxt, bx + 8 * dpr, by + bh / 2);
    }

    const { placed, slots } = placeCourtLabels(pendingLabels, { w, h, dpr }, playerCircles, reservedLabelAreas, this.labelSlots);
    this.labelSlots = slots;
    for (const label of placed) drawCourtLabel(ctx, label);
  }
}
