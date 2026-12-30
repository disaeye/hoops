import { courtGeometry, drawCourt } from './court.js';
import { COVERAGE_LABELS, DECISION_LABELS } from './codec.js';
import { continuousTrack, createCourtLabelMeasurer, drawCourtLabel, placeCourtLabels } from './court-labels.js';
import { ballTrailFor, playerLift, projectBall, sampleBall, samplePlayerMotion } from './motion-projection.js';
import { activeDefenseLabel } from './defense-labels.js';
import { displayPlayerName } from './display-name.js';
import {
  HIGH_SIGNAL_ACTIONS,
  actionAccentColor,
  buildShotTrajectory,
  drawBasketball3D,
  drawCourtRhythm,
  drawFmPlayer,
  drawPassFlight,
  heldBallScreenPos,
  resolveHeldBallHandSign,
  resolvePassKind,
} from './fm-visuals.js';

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
  high_pnr: '高位挡拆 (High PnR)',
  spain_pnr: '西班牙挡拆 (Spain PnR)',
  pistol_action: '手枪连续掩护 (Pistol)',
  horns_flare: '牛角外弹掩护 (Horns Flare)',
  zoom_dho: '芝加哥手递手 (Zoom DHO)',
  dho_re_screen: '手递手二次挡拆 (DHO Re-Screen)',
  ghost_screen: '幽灵掩护外弹 (Ghost Screen)',
  split_action: '弱侧无球传切 (Split Action)',
  post_split: '低位策应传切 (Post Split)',
  zone_overload: '强侧过载破联防 (Zone Overload)',
  press_break: '破全场紧逼 (Press Break)',
  blob_inbound_clear: '底线发球战术 (BLOB)',
  spread_pnr: '拉开空间挡拆',
  high_post_hub: '高位策应',
  five_out_delay: '五外手递手',
  post_iso: '低位单打',
  ato_quick_three: '暂停后三分',
  freelance: '自由流动进攻',
};

function shortDisplayName(info, jersey) {
  const cleaned = displayPlayerName(info);
  if (!cleaned) return `#${jersey}`;
  return cleaned.split(/\s+/).pop() || `#${jersey}`;
}

export function hitTestPlayerGeom(geoms, canvasX, canvasY, extraPadPx = 6) {
  if (!Array.isArray(geoms) || !Number.isFinite(canvasX) || !Number.isFinite(canvasY)) return null;
  let best = null;
  let bestDistSq = Infinity;
  for (const g of geoms) {
    if (!g || !Number.isFinite(g.px)) continue;
    const cy = Number.isFinite(g.drawY) ? g.drawY : g.py;
    const r = (Number.isFinite(g.drawRad) ? g.drawRad : g.rad) + extraPadPx;
    const dx = canvasX - g.px;
    const dy = canvasY - cy;
    const d2 = dx * dx + dy * dy;
    if (d2 <= r * r && d2 < bestDistSq) {
      bestDistSq = d2;
      best = g;
    }
  }
  return best;
}

/**
 * Painter's Z-order for 2D top-down athletes:
 * grounded off-ball (north-to-south by py) -> grounded ball-handler -> airborne athletes.
 */
export function sortPlayersForDraw(entries) {
  return [...entries].sort((a, b) => {
    const tierA = a.state.isAirborne ? 2 : (a.state.hasBall ? 1 : 0);
    const tierB = b.state.isAirborne ? 2 : (b.state.hasBall ? 1 : 0);
    if (tierA !== tierB) return tierA - tierB;
    if (a.geom.py !== b.geom.py) return a.geom.py - b.geom.py;
    return a.slot - b.slot;
  });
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
    this.passEvents = null;
    this.showDebug = false;
    // Clean Broadcast Mode by default: tactical overlays OFF until toggled on demand.
    this.tacticalOverlays = false;
    this.layers = { cone: false, screen: false, matchup: false, trail: false, gravity: false, pass: false };
    this.labelSlots = new Map();
    this.lastPlayerGeom = [];
    this.selectedSlot = null;
    this.lastDpr = 1;
    this.setRule('nba');
  }

  setSelectedSlot(slot) {
    this.selectedSlot = Number.isInteger(slot) && slot >= 0 && slot < 10 ? slot : null;
  }

  hitTestPlayer(clientX, clientY) {
    if (!this.canvas || !this.lastPlayerGeom.length) return null;
    const rect = this.canvas.getBoundingClientRect();
    if (!rect.width || !rect.height) return null;
    const scaleX = this.canvas.width / rect.width;
    const scaleY = this.canvas.height / rect.height;
    const cx = (clientX - rect.left) * scaleX;
    const cy = (clientY - rect.top) * scaleY;
    return hitTestPlayerGeom(this.lastPlayerGeom, cx, cy, 6 * (this.lastDpr || 1));
  }

  setTacticalOverlays(enabled) {
    this.tacticalOverlays = Boolean(enabled);
    for (const key of Object.keys(this.layers)) {
      this.layers[key] = this.tacticalOverlays;
    }
    this.resetLabelLayout();
  }

  setRule(ruleId) {
    this.ruleId = ruleId;
    this.updateGeometry(null);
  }

  setPassEvents(passEvents) {
    this.passEvents = passEvents ?? null;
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

  renderInterpolated(frameA, frameB, alpha, header, debugFrame = null, coach = null, history = [], effects = [], frameNext = null) {
    if (header !== this.header) this.updateGeometry(header);
    const ctx = this.ctx;
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    this.lastDpr = dpr;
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
    const reduced = window.matchMedia('(prefers-reduced-motion: reduce)').matches;
    const prevFrame = history?.length >= 2 ? history[history.length - 2] : null;
    const showTactical = this.tacticalOverlays;

    // 60fps C¹ Cubic Hermite Spline player motion interpolation
    const interpPlayers = [];
    for (let s = 0; s < 10; s++) {
      const pCur = fA.players[s];
      if (!pCur || pCur.roster_idx === 0xff) {
        interpPlayers.push(null);
        continue;
      }
      const motion = samplePlayerMotion(history, fA, fB, frameNext, s, t);
      interpPlayers.push({
        slot: s,
        p: pCur,
        xm: motion.xm,
        ym: motion.ym,
        ang: motion.ang,
        vx: motion.vx,
        vy: motion.vy,
        speedMps: motion.speedMps,
        cutIntensity: motion.cutIntensity,
      });
    }

    // Film-room debug target lines (when film-room debug is active)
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

    // Subtle physical impact rings (rim/board/bounce/whistle)
    for (const f of effects) {
      const p = reduced ? 0 : f.progress;
      const a = 1 - f.progress;
      if (f.kind === 'bounce') {
        const [fxPx, fyPx] = toPx(f.x, f.y);
        ctx.strokeStyle = `rgba(251, 191, 36, ${(0.45 * a).toFixed(2)})`;
        ctx.lineWidth = 1.5 * dpr;
        ctx.beginPath();
        ctx.arc(fxPx, fyPx, (0.18 + p * 0.38) * scale, 0, Math.PI * 2);
        ctx.stroke();
      } else if (f.kind === 'whistle') {
        const [wxPx, wyPx] = toPx(f.x, f.y);
        ctx.strokeStyle = `rgba(250, 204, 21, ${(0.75 * a).toFixed(2)})`;
        ctx.lineWidth = 2.2 * dpr;
        ctx.beginPath();
        ctx.arc(wxPx, wyPx, (0.32 + p * 0.95) * scale, 0, Math.PI * 2);
        ctx.stroke();
      } else if (f.kind === 'board') {
        const boardX = f.end * (length / 2 - this.court.board);
        const [bxPx, by0] = toPx(boardX, -this.court.boardWidth * 0.5);
        const [, by1] = toPx(boardX, this.court.boardWidth * 0.5);
        ctx.strokeStyle = `rgba(224, 242, 254, ${(0.82 * a).toFixed(2)})`;
        ctx.lineWidth = (3.4 * dpr) * (0.6 + 0.4 * a);
        ctx.beginPath();
        ctx.moveTo(bxPx, by0);
        ctx.lineTo(bxPx, by1);
        ctx.stroke();
      } else if (f.kind === 'rim') {
        const [rxPx, ryPx] = toPx(f.end * (length / 2 - this.court.rim), 0);
        const rBase = this.court.rimRadius * scale;
        ctx.strokeStyle = `rgba(251, 146, 60, ${(0.82 * a).toFixed(2)})`;
        ctx.lineWidth = 2.4 * dpr;
        ctx.beginPath();
        ctx.arc(rxPx, ryPx, rBase * (1 + p * 1.45), 0, Math.PI * 2);
        ctx.stroke();
      } else if (f.kind === 'swish') {
        const [rxPx, ryPx] = toPx(f.end * (length / 2 - this.court.rim), 0);
        const rBase = this.court.rimRadius * scale;
        ctx.strokeStyle = f.pts >= 3
          ? `rgba(250, 204, 21, ${(0.85 * a).toFixed(2)})`
          : `rgba(74, 222, 128, ${(0.82 * a).toFixed(2)})`;
        ctx.lineWidth = 2.5 * dpr;
        ctx.beginPath();
        ctx.arc(rxPx, ryPx, rBase * (1 + p * 2.1), 0, Math.PI * 2);
        ctx.stroke();
      }
    }

    // Tactical underlays (OFF in default broadcast mode; visible on demand)
    const sidecar = coach?.sidecar;
    if (this.layers.trail && history && history.length > 1) {
      for (const item of interpPlayers) {
        if (!item) continue;
        const track = continuousTrack(history, item.slot, item.p.roster_idx, baseFrame.tick);
        if (track.length < 2) continue;
        const rgb = item.p.roster_idx < 15 ? '96,165,250' : '248,113,113';
        for (let k = 1; k < track.length; k += 1) {
          const prevPt = track[k - 1];
          const curPt = track[k];
          const [x0, y0] = toPx(prevPt.x_mm / 1000, prevPt.y_mm / 1000);
          const [x1, y1] = toPx(curPt.x_mm / 1000, curPt.y_mm / 1000);
          const fade = k / track.length;
          ctx.strokeStyle = `rgba(${rgb}, ${(0.05 + 0.22 * fade).toFixed(2)})`;
          ctx.lineWidth = Math.max(1.1, 2.6 * fade) * dpr;
          ctx.lineCap = 'round';
          ctx.beginPath();
          ctx.moveTo(x0, y0);
          ctx.lineTo(x1, y1);
          ctx.stroke();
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
        ctx.strokeStyle = changed ? 'rgba(251,146,60,0.82)' : 'rgba(226,232,240,0.24)';
        ctx.lineWidth = (changed ? 1.8 : 1) * dpr;
        ctx.setLineDash(changed ? [5 * dpr, 4 * dpr] : [3 * dpr, 4 * dpr]);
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
        const reach = 1.40 * scale;
        const half = Math.PI / 5;
        const home = item.p.roster_idx < 15;
        const grad = ctx.createRadialGradient(px, py, 0, px, py, reach);
        grad.addColorStop(0, home ? 'rgba(96,165,250,0.18)' : 'rgba(248,113,113,0.18)');
        grad.addColorStop(1, 'rgba(0,0,0,0)');
        ctx.fillStyle = grad;
        ctx.beginPath();
        ctx.moveTo(px, py);
        ctx.arc(px, py, reach, -(item.ang + half), -(item.ang - half));
        ctx.closePath();
        ctx.fill();
      }
    }

    // Draw athletes (Tier 2 clean discs + Tier 1 handler halo + Tier 3 directional Amber Contact Force Arc)
    const playerCircles = [];
    const pendingLabels = [];
    const reservedLabelAreas = [];
    const playerGeomBySlot = new Array(10).fill(null);
    const currentPlayerGeom = [];
    const drawEntries = [];
    const samePhase = prevFrame?.tick === baseFrame.tick - 1 && prevFrame.quarter === baseFrame.quarter
      && prevFrame.game_phase === baseFrame.game_phase;

    const queueLabel = (id, x, y, r, priority, color, texts, size, style = 'pill', borderColor = null) => {
      const font = `600 ${size}px -apple-system, BlinkMacSystemFont, "Inter", "PingFang SC", sans-serif`;
      const variants = [...new Set(texts.filter(Boolean))].map((text) => this.labelMeasurer.measure(text, font, dpr));
      if (variants.length) pendingLabels.push({ id, x, y, r, priority, color, variants, style, borderColor });
    };

    for (const item of interpPlayers) {
      if (!item) continue;
      const { slot: s, p, xm, ym, ang, vx, vy, speedMps, cutIntensity } = item;
      const isHome = p.roster_idx < 15;
      const [px, py] = toPx(xm, ym);
      const hasBall = baseFrame.ball_owner_slot === s;
      const isScreening = p.visible_action === 6 || (p.public_flags & 0x02) !== 0;
      const isAirborne = (p.public_flags & 0x04) !== 0;
      const inContact = (p.public_flags & 0x40) !== 0;
      const isFinishing = isAirborne && (p.visible_action === 11 || p.visible_action === 12);
      const prevPlayer = samePhase ? prevFrame.players[s] : null;
      const lift = playerLift(p, prevPlayer, t, reduced);
      const drawY = py - lift * dpr;
      const info = this.rosterMap.get(p.roster_idx);
      const baseDepthM = info?.torso_depth_m ?? 0.165;
      const baseShoulderM = info?.shoulder_half_m ?? 0.265;
      const screenHalfM = info?.screen_half_m ?? 0.330;
      let frontM = baseDepthM;
      let sideM = baseShoulderM;
      if (isAirborne) {
        sideM = baseShoulderM * 0.94;
      } else if (isScreening) {
        sideM = screenHalfM;
      } else if (p.visible_action === 16) {
        frontM = baseDepthM + 0.015;
        sideM = screenHalfM;
      } else if (p.visible_action === 5) {
        frontM = baseDepthM + 0.02;
        sideM = Math.min(screenHalfM, baseShoulderM + 0.035);
      } else if (p.visible_action === 7) {
        frontM = baseDepthM * 0.90;
        sideM = Math.max(baseDepthM, baseShoulderM * 0.84);
      } else if (p.visible_action === 3) {
        sideM = Math.max(baseDepthM, baseShoulderM * 0.90);
      }
      const airScale = isAirborne ? (isFinishing ? 1.13 : 1.08) : 1.0;
      const frontHalfPx = Math.max(frontM * scale, (compact ? 3.8 : 4.8) * dpr) * airScale;
      const sideHalfPx = Math.max(sideM * scale, (compact ? 5.0 : 6.4) * dpr) * airScale;
      const rad = Math.max((baseDepthM * 0.55 + baseShoulderM * 0.45) * scale, (compact ? 4.4 : 5.6) * dpr);
      const drawRad = rad * airScale;
      const jersey = info?.jersey_number_code === 100 ? '00' : (info?.jersey_number_code ?? p.roster_idx);
      const landed = !isAirborne && prevPlayer?.roster_idx === p.roster_idx && (prevPlayer.public_flags & 4);

      // Compute directional contact angle toward nearest opposing athlete when public_flags & 0x40 is active
      let contactAngle = null;
      if (inContact) {
        const oppStart = isHome ? 5 : 0;
        const oppEnd = isHome ? 10 : 5;
        let bestDist = 1.65;
        let bestOpp = null;
        for (let o = oppStart; o < oppEnd; o += 1) {
          const opp = interpPlayers[o];
          if (!opp) continue;
          const d = Math.hypot(opp.xm - xm, opp.ym - ym);
          if (d < bestDist) {
            bestDist = d;
            bestOpp = opp;
          }
        }
        if (bestOpp) {
          const [oxPx, oyPx] = toPx(bestOpp.xm, bestOpp.ym);
          contactAngle = Math.atan2(oyPx - py, oxPx - px);
        }
      }

      const geom = { xm, ym, px, py, drawY, rad, drawRad, frontHalfPx, sideHalfPx, ang, isAirborne };
      playerGeomBySlot[s] = geom;
      playerCircles.push({ x: px, y: drawY, r: drawRad });
      currentPlayerGeom.push({
        slot: s,
        px,
        py,
        drawY,
        rad,
        drawRad,
        team: isHome ? 'home' : 'away',
        jersey: String(jersey),
        rosterIdx: p.roster_idx,
        name: shortDisplayName(info, jersey),
      });

      drawEntries.push({
        slot: s,
        geom,
        state: {
          isHome,
          jersey,
          hasBall,
          isScreening,
          isAirborne,
          isFinishing,
          inContact,
          contactAngle,
          landed,
          lift,
          alpha: t,
          action: p.visible_action,
          speedMps,
          vx,
          vy,
          cutIntensity,
          tick: baseFrame.tick,
        },
        debugStamina: (this.showDebug && debugFrame && debugFrame.player_debug[s])
          ? debugFrame.player_debug[s].cum_stamina
          : null,
      });

      // 3-Tier Label Focus Hierarchy:
      // - Default Broadcast Mode: minimal surname ONLY for ball handler (plus brief shooter/passer/receiver)
      // - Tactical Overlays Mode: surnames for all athletes + concise action pills on key actions
      const shortName = shortDisplayName(info, jersey);
      const isBriefActor = (baseFrame.ball_state === 3 && (p.visible_action === 10 || p.visible_action === 11 || p.visible_action === 12))
        || (baseFrame.ball_state === 2 && (p.visible_action === 8 || p.visible_action === 9));

      if (!showTactical) {
        if (hasBall || isBriefActor) {
          const labelFont = Math.max((compact ? 9.5 : 10.5) * dpr, Math.round(rad * 0.68));
          queueLabel(
            `player:${p.roster_idx}`,
            px,
            drawY,
            drawRad,
            hasBall ? 0 : 1,
            hasBall ? '#FEF08A' : '#F8FAFC',
            [shortName],
            labelFont,
            'minimal',
          );
        }
      } else {
        const inJump = baseFrame.game_phase === 0 ||
          (baseFrame.game_phase === 1 && baseFrame.possession_side === 2 && baseFrame.ball_state === 4);
        const act = p.visible_action === 17 && inJump ? '跳球' : (ACTION_LABELS[p.visible_action] || '');
        const isFtLaneBoxout = baseFrame.game_phase === 6 && p.visible_action === 16 && !hasBall;
        const isKeyAction = !isFtLaneBoxout && (hasBall || isScreening || HIGH_SIGNAL_ACTIONS.has(p.visible_action));
        if (!compact || isKeyAction) {
          const labelFont = Math.max((compact ? 9 : 10) * dpr, Math.round(rad * (isKeyAction ? 0.70 : 0.64)));
          const accent = actionAccentColor(p.visible_action, hasBall, isScreening);
          if (isKeyAction) {
            const texts = compact ? [act || shortName] : [act ? `${shortName} · ${act}` : shortName, shortName];
            queueLabel(
              `player:${p.roster_idx}`,
              px,
              drawY,
              drawRad,
              hasBall ? 0 : (isScreening ? 1 : 2),
              accent,
              texts,
              labelFont,
              'pill',
              hasBall ? 'rgba(250, 204, 21, 0.55)' : 'rgba(148, 163, 184, 0.28)',
            );
          } else {
            queueLabel(
              `player:${p.roster_idx}`,
              px,
              drawY,
              drawRad,
              3,
              '#F8FAFC',
              [shortName],
              labelFont,
              'minimal',
            );
          }
        }
      }

    }

    for (const entry of sortPlayersForDraw(drawEntries)) {
      const { slot: s, geom, state, debugStamina } = entry;
      drawFmPlayer(ctx, geom, state, dpr, scale, reduced, showTactical);
      if (this.selectedSlot === s) {
        ctx.save();
        ctx.beginPath();
        ctx.arc(geom.px, geom.drawY, geom.drawRad + 5.5 * dpr, 0, Math.PI * 2);
        ctx.strokeStyle = 'rgba(56, 189, 248, 0.32)';
        ctx.lineWidth = 4.5 * dpr;
        ctx.stroke();
        ctx.beginPath();
        ctx.arc(geom.px, geom.drawY, geom.drawRad + 3.5 * dpr, 0, Math.PI * 2);
        ctx.strokeStyle = '#38bdf8';
        ctx.lineWidth = 2.0 * dpr;
        ctx.stroke();
        ctx.restore();
      }
      if (debugStamina !== null) {
        const barW = geom.rad * 2;
        const bx0 = geom.px - geom.rad;
        const by0 = geom.drawY - geom.drawRad - 7 * dpr;
        ctx.fillStyle = 'rgba(15,23,42,0.85)';
        ctx.fillRect(bx0, by0, barW, 4 * dpr);
        ctx.fillStyle = '#22c55e';
        ctx.fillRect(bx0, by0, barW * (debugStamina / 100), 4 * dpr);
      }
    }

    this.lastPlayerGeom = currentPlayerGeom;

    // Tactical overlays (on-demand analytical layers)
    const offSide = baseFrame.possession_side;
    const ownerItem = baseFrame.ball_owner_slot >= 0 ? interpPlayers[baseFrame.ball_owner_slot] : null;
    if (showTactical && (this.layers.trail || this.layers.screen) && baseFrame.game_phase === 1 && (offSide === 0 || offSide === 1)) {
      const startSlot = offSide * 5;
      for (let s = startSlot; s < startSlot + 5; s++) {
        if (s === baseFrame.ball_owner_slot) continue;
        const item = interpPlayers[s];
        if (!item) continue;
        // Faint dotted route to compiled target (when debug frame available)
        const dbg = debugFrame?.player_debug?.[s];
        if (dbg) {
          const txm = dbg.target_x_cm / 100;
          const tym = dbg.target_y_cm / 100;
          const tdist = Math.hypot(txm - item.xm, tym - item.ym);
          if (tdist >= 1.1 && tdist <= 16) {
            const [p0x, p0y] = toPx(item.xm, item.ym);
            const [p1x, p1y] = toPx(txm, tym);
            ctx.save();
            ctx.strokeStyle = 'rgba(56, 189, 248, 0.32)';
            ctx.lineWidth = 1.3 * dpr;
            ctx.setLineDash([4 * dpr, 4 * dpr]);
            ctx.beginPath();
            ctx.moveTo(p0x, p0y);
            ctx.lineTo(p1x, p1y);
            ctx.stroke();
            ctx.setLineDash([]);
            ctx.fillStyle = 'rgba(56, 189, 248, 0.45)';
            ctx.beginPath();
            ctx.arc(p1x, p1y, 2.4 * dpr, 0, Math.PI * 2);
            ctx.fill();
            ctx.restore();
          }
        }
        // Live off-ball cut/relocate direction arrow from velocity (works in live + replay)
        const vx = item.p.vx_dm_s / 10;
        const vy = item.p.vy_dm_s / 10;
        const spd = Math.hypot(vx, vy);
        if (spd >= 1.8) {
          const leadM = Math.min(2.8, spd * 0.65);
          const fx = item.xm + (vx / spd) * leadM;
          const fy = item.ym + (vy / spd) * leadM;
          const [ax0, ay0] = toPx(item.xm, item.ym);
          const [ax1, ay1] = toPx(fx, fy);
          const ang = Math.atan2(ay1 - ay0, ax1 - ax0);
          const head = 5.5 * dpr;
          ctx.save();
          ctx.strokeStyle = 'rgba(251, 191, 36, 0.56)';
          ctx.fillStyle = 'rgba(251, 191, 36, 0.62)';
          ctx.lineWidth = 1.6 * dpr;
          ctx.setLineDash([5 * dpr, 4 * dpr]);
          ctx.beginPath();
          ctx.moveTo(ax0, ay0);
          ctx.lineTo(ax1, ay1);
          ctx.stroke();
          ctx.setLineDash([]);
          ctx.beginPath();
          ctx.moveTo(ax1, ay1);
          ctx.lineTo(ax1 - head * Math.cos(ang - 0.5), ay1 - head * Math.sin(ang - 0.5));
          ctx.lineTo(ax1 - head * Math.cos(ang + 0.5), ay1 - head * Math.sin(ang + 0.5));
          ctx.closePath();
          ctx.fill();
          ctx.restore();
        }
      }
    }
    if (this.layers.screen) {
      const pRadBase = Math.max(0.41 * scale, (compact ? 6.5 : 8.5) * dpr);
      for (let s = 0; s < interpPlayers.length; s++) {
        const item = interpPlayers[s];
        if (!item || !(item.p.visible_action === 6 || (item.p.public_flags & 0x02) !== 0)) continue;
        const [px, py] = toPx(item.xm, item.ym);
        ctx.save();
        // Outer soft halo + inner amber ring on active screener
        ctx.strokeStyle = 'rgba(250, 204, 21, 0.25)';
        ctx.lineWidth = 4.5 * dpr;
        ctx.beginPath();
        ctx.arc(px, py, pRadBase + 6.5 * dpr, 0, Math.PI * 2);
        ctx.stroke();
        ctx.strokeStyle = 'rgba(250, 204, 21, 0.82)';
        ctx.lineWidth = 1.8 * dpr;
        ctx.beginPath();
        ctx.arc(px, py, pRadBase + 4.5 * dpr, 0, Math.PI * 2);
        ctx.stroke();

        // Find screen beneficiary (handler if within 4.5m, else nearest offensive teammate)
        const sTeam = Math.floor(s / 5);
        let ben = (ownerItem && Math.floor(baseFrame.ball_owner_slot / 5) === sTeam
          && Math.hypot(ownerItem.xm - item.xm, ownerItem.ym - item.ym) <= 4.5)
          ? ownerItem
          : null;
        if (!ben) {
          let bestD = 5.0;
          for (let t = sTeam * 5; t < sTeam * 5 + 5; t++) {
            if (t === s || !interpPlayers[t]) continue;
            const d = Math.hypot(interpPlayers[t].xm - item.xm, interpPlayers[t].ym - item.ym);
            if (d < bestD) { bestD = d; ben = interpPlayers[t]; }
          }
        }
        if (ben) {
          const [bx, by] = toPx(ben.xm, ben.ym);
          const ang = Math.atan2(by - py, bx - px);
          // Dashed connector from screener to beneficiary
          ctx.strokeStyle = 'rgba(250, 204, 21, 0.55)';
          ctx.lineWidth = 1.4 * dpr;
          ctx.setLineDash([4 * dpr, 3 * dpr]);
          ctx.beginPath();
          ctx.moveTo(px, py);
          ctx.lineTo(bx, by);
          ctx.stroke();
          ctx.setLineDash([]);
          // Perpendicular T-bar screen symbol
          const barR = 7.5 * dpr;
          const barX = px + Math.cos(ang) * (pRadBase + 5 * dpr);
          const barY = py + Math.sin(ang) * (pRadBase + 5 * dpr);
          const nx = -Math.sin(ang) * barR;
          const ny = Math.cos(ang) * barR;
          ctx.strokeStyle = '#fde047';
          ctx.lineWidth = 2.6 * dpr;
          ctx.lineCap = 'round';
          ctx.beginPath();
          ctx.moveTo(barX - nx, barY - ny);
          ctx.lineTo(barX + nx, barY + ny);
          ctx.stroke();
        }
        ctx.restore();
      }
    }
    if (coach?.decisionValid && (showTactical || this.layers.gravity || this.layers.pass)) {
      const handler = interpPlayers[coach.handlerSlot];
      const targets = coach.candidates;
      if (this.layers.gravity) {
        for (const tCand of targets) {
          const target = interpPlayers[tCand.slot];
          if (!target) continue;
          const [tx, ty] = toPx(target.xm, target.ym);
          const rad = Math.max(0.41 * scale, (compact ? 6.5 : 8.5) * dpr);
          ctx.fillStyle = `rgba(250,204,21,${Math.min(0.42, Math.max(0.08, tCand.value / 200))})`;
          ctx.beginPath();
          ctx.arc(tx, ty, rad * (1 + Math.min(1.15, Math.max(0, tCand.value) / 120)), 0, Math.PI * 2);
          ctx.fill();
        }
      }
      if (this.layers.pass && handler) {
        const [hx, hy] = toPx(handler.xm, handler.ym);
        for (const tCand of targets) {
          const target = interpPlayers[tCand.slot];
          if (!target) continue;
          const [tx, ty] = toPx(target.xm, target.ym);
          ctx.strokeStyle = 'rgba(250,204,21,0.85)';
          ctx.lineWidth = 1.8 * dpr;
          ctx.setLineDash(tCand.rank === 1 ? [] : [5 * dpr, 4 * dpr]);
          ctx.beginPath();
          ctx.moveTo(hx, hy);
          ctx.lineTo(tx, ty);
          ctx.stroke();
          ctx.setLineDash([]);
          const mx = (hx + tx) / 2;
          const my = (hy + ty) / 2;
          const label = `${(tCand.value / 100).toFixed(2)} · 拦截 ${(tCand.risk / 10).toFixed(0)}%`;
          if (!compact) queueLabel(`pass:${handler.p.roster_idx}:${target.p.roster_idx}`, mx, my, 0, 4,
            '#fde047', [label], 10.5 * dpr, 'pill');
        }
      }
      if (showTactical && handler) {
        const [hx, hy] = toPx(handler.xm, handler.ym);
        const decision = sidecar.decision_action >= 0 && sidecar.decision_action < DECISION_LABELS.length ? DECISION_LABELS[sidecar.decision_action] : '—';
        const coverage = sidecar.observed_coverage < COVERAGE_LABELS.length ? COVERAGE_LABELS[sidecar.observed_coverage] : '—';
        const label = `${decision} · EPV ${(sidecar.handler_epv_centi / 100).toFixed(2)} · 对方${coverage}${sidecar.screen_ready_ticks >= 2 ? ' · 持球掩护就位' : ''}`;
        const terse = `${decision} · EPV ${(sidecar.handler_epv_centi / 100).toFixed(2)}`;
        queueLabel(`decision:${handler.p.roster_idx}`, hx, hy, Math.max(0.41 * scale, 8.5 * dpr), 1,
          '#e2e8f0', compact ? [decision] : [label, terse], (compact ? 10 : 11) * dpr, 'pill');
      }
    }

    // 60fps Hermite ball motion & smooth dribble bounce
    const trail = ballTrailFor(history, fA, fB, t, frameNext);
    const ball = sampleBall(fA, fB, t, prevFrame, frameNext);
    const ownerGeom = baseFrame.ball_owner_slot >= 0 ? playerGeomBySlot[baseFrame.ball_owner_slot] : null;
    const isHeldOrDribble = Boolean(ownerGeom) && (ball.state === 0 || ball.state === 1);

    // Subtle flight trail ONLY while ball is actively in pass/shot/rebound flight
    if (ball.state === 2 && trail.length >= 1) {
      const activePassKind = resolvePassKind(trail, history, baseFrame.tick, this.passEvents);
      drawPassFlight(ctx, trail, history, activePassKind, toPx, scale, dpr, reduced);
    } else if (trail.length >= 1 && !reduced) {
      const activeTrail = ball.state === 3 ? buildShotTrajectory(history, trail) : trail;
      if (activeTrail.length > 1) {
        ctx.save();
        ctx.lineCap = 'round';
        for (let i = 1; i < activeTrail.length; i += 1) {
          const p0 = projectBall(activeTrail[i - 1], toPx, scale, dpr);
          const p1 = projectBall(activeTrail[i], toPx, scale, dpr);
          const ratio = i / (activeTrail.length - 1);
          const st = activeTrail[i].state;
          const apexBoost = st === 3 ? (1 + Math.min(0.65, (activeTrail[i].z || 0) * 0.12)) : 1;
          // Soft outer glow on active shot flight (width swells smoothly with shot-arc height)
          if (st === 3) {
            ctx.strokeStyle = `rgba(253, 224, 71, ${(0.11 + 0.25 * ratio).toFixed(2)})`;
            ctx.lineWidth = Math.max(2.4 * dpr, 5.4 * dpr * ratio * apexBoost);
            ctx.beginPath();
            ctx.moveTo(p0.x, p0.y);
            ctx.lineTo(p1.x, p1.y);
            ctx.stroke();
          }
          const color = st === 4
            ? `rgba(254, 215, 170, ${(0.20 + 0.44 * ratio).toFixed(2)})`
            : `rgba(251, 146, 60, ${(0.24 + 0.66 * ratio).toFixed(2)})`;
          ctx.strokeStyle = color;
          ctx.lineWidth = Math.max(1.3 * dpr, 3.0 * dpr * ratio * apexBoost);
          ctx.beginPath();
          ctx.moveTo(p0.x, p0.y);
          ctx.lineTo(p1.x, p1.y);
          ctx.stroke();
          if (st === 3 && ratio > 0.35) {
            ctx.strokeStyle = `rgba(255, 251, 235, ${(0.18 + 0.50 * ratio).toFixed(2)})`;
            ctx.lineWidth = Math.max(0.9 * dpr, 1.45 * dpr * ratio);
            ctx.beginPath();
            ctx.moveTo(p0.x, p0.y);
            ctx.lineTo(p1.x, p1.y);
            ctx.stroke();
          }
        }
        ctx.restore();
      }
    }

    // Reserve rim circles so labels never obscure baskets
    for (const end of [-1, 1]) {
      const [rx, ry] = toPx(end * (length / 2 - this.court.rim), 0);
      playerCircles.push({ x: rx, y: ry, r: this.court.rimRadius * scale + 2 * dpr });
    }

    // Tier 1: Basketball with 3D height-driven ground shadow, dribble ripple & spinning curved seams
    const ballSpin = ((baseFrame.tick || 0) + t) * (ball.state === 3 ? 1.85 : ball.state === 2 ? 1.35 : 0.75);
    if (isHeldOrDribble) {
      const handSign = resolveHeldBallHandSign(ownerGeom, ball);
      const held = heldBallScreenPos(ownerGeom, ownerGeom.isAirborne, ball.z, scale, dpr, ((baseFrame.tick || 0) + t) * 0.9, handSign);
      playerCircles.push({ x: held.bxPx, y: held.byPx, r: held.radius });
      // Crisp floor-impact ripple ring at dribble low point
      if (held.floorHit && !reduced) {
        ctx.save();
        ctx.strokeStyle = 'rgba(253, 224, 71, 0.44)';
        ctx.lineWidth = 1.4 * dpr;
        ctx.beginPath();
        ctx.arc(held.bxPx, held.byPx + 1.5 * dpr, held.radius * 1.55, 0, Math.PI * 2);
        ctx.stroke();
        ctx.restore();
      }
      drawBasketball3D(
        ctx,
        held.bxPx,
        held.byPx,
        held.bxPx + (1.0 + held.heightNorm * 1.4) * dpr,
        held.byPx + (1.6 + held.heightNorm * 3.0) * dpr,
        held.radius,
        held.shadowScale,
        true,
        dpr,
        ballSpin,
      );
    } else if (ball.state === 2) {
      const [fxPx, fyPx] = toPx(ball.x, ball.y);
      const zClamped = Math.max(0, Math.min(4.5, ball.z));
      const passLift = Math.max(0, zClamped - 0.8) * scale * 0.16;
      const passY = fyPx - passLift;
      const passRad = Math.max(0.145 * scale, 3.2 * dpr) * (0.86 + Math.min(0.42, zClamped * 0.11));
      const shOff = zClamped * scale * 0.14;
      const shScale = Math.max(0.44, 1 - zClamped * 0.13);
      playerCircles.push({ x: fxPx, y: passY, r: passRad });
      drawBasketball3D(ctx, fxPx, passY, fxPx + shOff * 0.55, fyPx + shOff * 0.65 + 1.4 * dpr, passRad, shScale, false, dpr, ballSpin);
    } else {
      const { x: bxPx, y: liftY, groundY: byPx, radius: ballRad, shadowScale: shScale, dribble } = projectBall(ball, toPx, scale, dpr);
      const zPos = Math.max(0, ball.z);
      const zShiftX = Math.min(16 * dpr, zPos * scale * 0.13);
      const zShiftY = Math.min(18 * dpr, zPos * scale * 0.15);
      playerCircles.push({ x: bxPx, y: liftY, r: ballRad });
      drawBasketball3D(ctx, bxPx, liftY, bxPx + zShiftX, byPx + zShiftY + 2 * dpr, ballRad, shScale, dribble, dpr, ballSpin);
    }

    // Subtle rim net ripple & brief floating broadcast event callouts (+3, +2, AND-1, BLOCK, STEAL, OOB)
    drawCourtRhythm(ctx, this.court, baseFrame, history, effects, toPx, scale, dpr, w, h, reduced, this.passEvents, showTactical);

    // Compact dead-ball / whistle / challenge status pill
    if (baseFrame.game_phase === 4 || baseFrame.game_phase === 5 || baseFrame.game_phase === 8) {
      const statusTxt = baseFrame.game_phase === 5
        ? '挑战复核 · 暂停中'
        : baseFrame.game_phase === 4
          ? '裁判鸣哨 · 死球'
          : '球队暂停';
      const stFont = Math.round((compact ? 10 : 11.5) * dpr);
      ctx.font = `700 ${stFont}px -apple-system, BlinkMacSystemFont, "Inter", "PingFang SC", sans-serif`;
      const sw = ctx.measureText(statusTxt).width + 18 * dpr;
      const sh = stFont + 10 * dpr;
      const sx = w - sw - 10 * dpr;
      const sy = 10 * dpr;
      reservedLabelAreas.push({ x: sx, y: sy, w: sw, h: sh });
      ctx.fillStyle = 'rgba(11, 14, 20, 0.86)';
      ctx.beginPath();
      if (typeof ctx.roundRect === 'function') ctx.roundRect(sx, sy, sw, sh, 6 * dpr);
      else ctx.rect(sx, sy, sw, sh);
      ctx.fill();
      ctx.strokeStyle = 'rgba(250, 204, 21, 0.72)';
      ctx.lineWidth = 1.2 * dpr;
      ctx.stroke();
      ctx.fillStyle = '#FEF3C7';
      ctx.textAlign = 'left';
      ctx.textBaseline = 'middle';
      ctx.fillText(statusTxt, sx + 9 * dpr, sy + sh / 2);
    }

    const defense = activeDefenseLabel(baseFrame, debugFrame, header, this.showDebug);
    const playKey = debugFrame ? header.play_dict?.find(([i]) => i === debugFrame.active_play_idx)?.[1] : null;
    const playZh = playKey && Object.hasOwn(PLAYBOOK_LABELS, playKey) ? PLAYBOOK_LABELS[playKey] : (playKey || null);
    const ownOffenseSidecar = sidecar
      && baseFrame.game_phase === 1
      && baseFrame.possession_side === sidecar.side
      && sidecar.play_phase_idx !== undefined;
    const stepTag = ownOffenseSidecar ? `战术第 ${sidecar.play_phase_idx + 1} 步` : null;
    const decTag = ownOffenseSidecar && sidecar.decision_action < DECISION_LABELS.length
      ? DECISION_LABELS[sidecar.decision_action]
      : null;
    const covTag = ownOffenseSidecar && sidecar.observed_coverage < COVERAGE_LABELS.length
      ? `对方${COVERAGE_LABELS[sidecar.observed_coverage]}`
      : null;
    const scrTag = ownOffenseSidecar && sidecar.screen_ready_ticks >= 2 ? '⚡掩护就位' : null;
    if (defense || playZh || ownOffenseSidecar) {
      const parts = [];
      if (playZh) parts.push(`战术：${playZh}`);
      if (stepTag) parts.push(stepTag);
      if (scrTag) parts.push(scrTag);
      else if (!playZh && decTag) parts.push(decTag);
      if (!playZh && covTag && !compact) parts.push(covTag);
      if (defense && (!compact || parts.length === 0)) parts.push(`防守：${defense.label}`);
      const badgeTxt = parts.join(' · ');
      const badgeFont = Math.round((compact ? 10 : 11.5) * dpr);
      ctx.font = `600 ${badgeFont}px -apple-system, BlinkMacSystemFont, "Inter", "PingFang SC", sans-serif`;
      const bw = ctx.measureText(badgeTxt).width + 16 * dpr;
      const bh = badgeFont + 10 * dpr;
      const bx = 10 * dpr;
      const by = 10 * dpr;
      reservedLabelAreas.push({ x: bx, y: by, w: bw, h: bh });
      ctx.fillStyle = 'rgba(11, 14, 20, 0.84)';
      ctx.beginPath();
      if (typeof ctx.roundRect === 'function') ctx.roundRect(bx, by, bw, bh, 6 * dpr);
      else ctx.rect(bx, by, bw, bh);
      ctx.fill();
      ctx.strokeStyle = 'rgba(250, 204, 21, 0.50)';
      ctx.lineWidth = 1 * dpr;
      ctx.stroke();
      ctx.fillStyle = '#F8FAFC';
      ctx.textAlign = 'left';
      ctx.textBaseline = 'middle';
      ctx.fillText(badgeTxt, bx + 8 * dpr, by + bh / 2);
    }

    const { placed, slots } = placeCourtLabels(pendingLabels, { w, h, dpr }, playerCircles, reservedLabelAreas, this.labelSlots);
    this.labelSlots = slots;
    for (const label of placed) drawCourtLabel(ctx, label);
  }
}

const ROLE_ZH = {
  on_ball: '持球进攻',
  off_ball: '无球进攻',
  defense: '防守',
};

const SHELL_ROLE_ZH = {
  OnBall: '主防持球',
  StrongSideDeny: '强侧拒传',
  NailHelper: '罚球线钉子协防',
  LowMan: '弱侧底线护框 (LowMan)',
  WeakSidePerimeter: '弱侧外线轮转',
};

const PLAY_CONCEPT_ZH = {
  FiveOutMotion: '五外动态空间 (Five-Out)',
  HighPnrSpread: '高位挡拆拉开 (High PnR)',
  HornsAction: '双高位牛角 (Horns)',
  FourOutOneIn: '四外一内 (4-Out 1-In)',
};

const VETO_REASON_ZH = {
  out_of_bounds_clamped: '界外投影限幅 (out_of_bounds_clamped)',
  screen_blocked: '掩护阻挡恢复中 (screen_blocked)',
  ball_in_flight: '传球飞行中 (ball_in_flight)',
  gathered_cannot_dribble: '已收球不可再运球 (gathered_cannot_dribble)',
  live_ball_03s_restricted: '0.3秒规则限制 (live_ball_03s_restricted)',
  in_action_recovery: '动作后摇/碰撞硬直 (in_action_recovery)',
  unplanted_catch_hold: '接球未站稳缓冲 (unplanted_catch_hold)',
  pending_shot_windup: '投篮起势锁定中 (pending_shot_windup)',
  pass_target_oob_aborted: '接球人出界中止传球 (pass_target_oob_aborted)',
  invalid_pass_target: '传球目标无效 (invalid_pass_target)',
  landing_zone_foul: '落地空间犯规打断 (landing_zone_foul)',
};

function fmtNum(v, digits = 2, suffix = '') {
  return Number.isFinite(v) ? `${Number(v).toFixed(digits)}${suffix}` : '—';
}

/**
 * Pure formatter turning one `/diagnose` 5-stage record into structured Chinese UI stages.
 */
export function formatDiagnoseStages(record) {
  if (!record || typeof record !== 'object') return [];
  const s1 = record.stage1_perception || {};
  const s2 = record.stage2_situation || {};
  const s3 = record.stage3_affordances || {};
  const s4 = record.stage4_decision || {};
  const s5 = record.stage5_execution || {};

  const roleLabel = ROLE_ZH[s2.role] || s2.role || '未知';
  const shellLabel = s2.shell_role ? (SHELL_ROLE_ZH[s2.shell_role] || s2.shell_role) : '进攻无壳层';
  const conceptLabel = PLAY_CONCEPT_ZH[s2.play_concept] || s2.play_concept || '—';
  const isCooldown = s4.window_state === 'cooldown';
  const vetoLabel = s5.veto_reason ? (VETO_REASON_ZH[s5.veto_reason] || s5.veto_reason) : null;

  return [
    {
      id: 'stage1',
      title: '① 感知 (Perception)',
      tag: s1.shot_window_clear ? '空位窗口' : '常规观测',
      tagKind: s1.shot_window_clear ? 'ok' : 'info',
      items: [
        ['距篮筐', fmtNum(s1.dist_to_rim_m, 2, ' m')],
        ['空位/对位距', fmtNum(s1.openness_m, 2, ' m')],
        ['护框走廊人数', `${s1.rim_corridor_protectors ?? 0} / 油漆区 ${s1.paint_rim_protectors ?? 0}`],
        ['最近护框距筐', s1.nearest_rim_protector_dist_m != null ? fmtNum(s1.nearest_rim_protector_dist_m, 2, ' m') : '无'],
        ['防守人髋部滞后', fmtNum(s1.defender_hip_lag_rad, 2, ' rad')],
        ['进攻时钟', (s1.shot_clock_ds != null && s1.shot_clock_ds < 0xfffe) ? `${(s1.shot_clock_ds / 10).toFixed(1)} s` : '—'],
      ],
    },
    {
      id: 'stage2',
      title: '② 局势 / Shell / 战术概念',
      tag: roleLabel,
      tagKind: s2.role === 'defense' ? 'warn' : 'info',
      items: [
        ['防守壳层 Shell', shellLabel],
        ['进攻概念', conceptLabel],
        ['挡拆覆盖', s2.observed_pnr_coverage || '—'],
        ['持球优势指数', fmtNum(s2.on_ball_advantage, 2)],
        ['护框完整度', fmtNum(s2.rim_protection_index, 2)],
        ['轮转缺口 / 紧迫度', `${fmtNum(s2.help_rotation_gap, 2)} / ${fmtNum(s2.clock_urgency, 2)}`],
      ],
    },
    {
      id: 'stage3',
      title: '③ 候选可供性与 EPV',
      tag: `${s3.legal_count ?? 0} 项合法`,
      tagKind: 'info',
      candidates: Array.isArray(s3.top_candidates) ? s3.top_candidates : [],
      chosenAction: s4.chosen_action || null,
    },
    {
      id: 'stage4',
      title: '④ 决策 / 冷却窗口',
      tag: isCooldown ? `冷却剩 ${s4.cooldown_remaining_ticks ?? 0} 拍` : '评估开启',
      tagKind: isCooldown ? 'warn' : 'ok',
      items: [
        ['当前决策/意图', s4.chosen_action || s4.active_intent || '—'],
        ['决策来源', s4.source || '—'],
        ['承诺进度', `${s4.elapsed_ticks ?? 0} / ${s4.commit_ticks ?? 0} 拍`],
        ['下次评估帧', s4.next_eval_tick != null ? `#${s4.next_eval_tick}` : '—'],
      ],
    },
    {
      id: 'stage5',
      title: '⑤ 物理执行与否决原因',
      tag: vetoLabel ? '执行否决' : '已执行',
      tagKind: vetoLabel ? 'veto' : 'ok',
      items: [
        ['实际执行动作', s5.applied_action || '无（已拦截/覆盖）'],
        ['否决/限幅原因', vetoLabel || '无'],
      ],
    },
  ];
}
