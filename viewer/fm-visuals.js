// Football Manager 2D–inspired NBA visual primitives:
// - Rock-solid circular jersey discs (zero jelly-bean deformation)
// - Complete geometric visual language for all 20 NBA VisibleAction states (0..19)
// - Hand-anchored ball handling (zero floating/disconnected dribble)
// - High-contrast, passer-anchored 5-type NBA pass trajectories on maple hardwood
// - Fixed-court rhythm overlays & 3D-shaded basketball

export const HIGH_SIGNAL_ACTIONS = new Set([4, 5, 6, 7, 10, 11, 12, 14, 15, 16, 17, 18, 19]);

export const PASS_KIND_META = Object.freeze({
  0: { name: '胸前平传', color: '255, 255, 255', accent: '253, 224, 71', solid: true },  // Chest
  1: { name: '击地传球', color: '56, 189, 248',  accent: '186, 230, 253', solid: false }, // Bounce
  2: { name: '高吊传球', color: '251, 191, 36',  accent: '254, 243, 199', solid: false }, // Lob
  3: { name: '长传推进', color: '251, 146, 60',  accent: '255, 237, 213', solid: true },  // Outlet
  5: { name: '手递手',   color: '254, 240, 138', accent: '255, 255, 255', solid: true },  // Handoff
});

export function actionAccentColor(action, hasBall, isScreening) {
  if (isScreening) return '#fde047';
  if (action === 12) return '#facc15'; // Dunk
  if (action === 10 || action === 11) return '#fbbf24'; // Jump shot / layup
  if (action === 4) return '#38bdf8'; // Drive
  if (action === 5) return '#fb923c'; // Post-up
  if (action === 16 || action === 17 || action === 18) return '#4ade80'; // Box-out / rebound / dive
  if (action === 14 || action === 15) return '#f87171'; // Closeout / contest
  if (action === 19) return '#94a3b8'; // Fallen
  if (hasBall) return '#fef08a';
  return '#f8fafc';
}

/**
 * Resolve pass_kind from PassReleased event index, or infer gracefully
 * from the ball trajectory's height/distance profile when events are absent.
 */
export function resolvePassKind(trail, history, currentTick, passEvents = null) {
  if (passEvents && passEvents.size > 0) {
    for (let dt = 0; dt <= 10; dt += 1) {
      const ev = passEvents.get(currentTick - dt);
      if (ev !== undefined) return ev.passKind;
    }
  }
  if (!trail || trail.length < 2) return 0;
  let minZ = Infinity;
  let maxZ = -Infinity;
  for (const pt of trail) {
    if (pt.z < minZ) minZ = pt.z;
    if (pt.z > maxZ) maxZ = pt.z;
  }
  const first = trail[0];
  const last = trail[trail.length - 1];
  const dist = Math.hypot(last.x - first.x, last.y - first.y);
  if (minZ <= 0.32) return 1; // Bounce
  if (maxZ >= 2.25) return 2; // Lob
  if (dist >= 9.5) return 3;  // Outlet
  if (dist <= 2.1 && history?.length >= 2) return 5; // Handoff
  return 0; // Chest
}

/**
 * Build a complete passer-anchored trajectory for an active pass in flight:
 * prepends the passer's release position from the tick immediately preceding
 * ball_state === 2 so the pass line never starts detached in mid-air.
 */
export function buildPassTrajectory(history, trail) {
  if (!trail || trail.length === 0) return [];
  const out = [...trail];
  if (history && history.length >= 2) {
    // Walk back to the first tick of this pass run and prepend the passer's release spot
    let idx = history.length - 1;
    while (idx > 0 && history[idx].ball_state === 2 && history[idx - 1].tick === history[idx].tick - 1) {
      idx -= 1;
    }
    const releaseFrame = history[idx];
    if (releaseFrame && releaseFrame.ball_state !== 2 && releaseFrame.ball_owner_slot >= 0) {
      const passer = releaseFrame.players?.[releaseFrame.ball_owner_slot];
      if (passer && passer.roster_idx !== 0xff) {
        const rx = passer.x_mm / 1000;
        const ry = passer.y_mm / 1000;
        const rz = releaseFrame.ball_z_mm / 1000;
        if (Math.hypot(out[0].x - rx, out[0].y - ry) > 0.15) {
          out.unshift({ x: rx, y: ry, z: rz, state: 2 });
        }
      }
    }
  }
  return out;
}

/**
 * Extract up to 2 recent completed pass links from consecutive history frames
 * rendered as ultra-subtle ghost hairlines so they never compete with active passes.
 */
export function extractRecentPassLinks(history, currentTick, passEvents = null) {
  if (!history || history.length < 3) return [];
  const links = [];
  let passStart = null;
  let minZ = Infinity;
  let maxZ = -Infinity;
  for (let i = 1; i < history.length; i += 1) {
    const prev = history[i - 1];
    const cur = history[i];
    if (!prev || !cur || cur.tick !== prev.tick + 1 || cur.quarter !== prev.quarter) {
      passStart = null;
      continue;
    }
    if (cur.game_phase !== 1) {
      passStart = null;
      continue;
    }
    if (prev.ball_state !== 2 && cur.ball_state === 2) {
      const fromSlot = prev.ball_owner_slot;
      const fromPlayer = fromSlot >= 0 ? prev.players?.[fromSlot] : null;
      const ev = passEvents?.get(cur.tick) ?? passEvents?.get(prev.tick);
      minZ = cur.ball_z_mm / 1000;
      maxZ = minZ;
      passStart = {
        x: (fromPlayer ? fromPlayer.x_mm : prev.ball_x_mm) / 1000,
        y: (fromPlayer ? fromPlayer.y_mm : prev.ball_y_mm) / 1000,
        side: prev.possession_side,
        tick: cur.tick,
        eventKind: ev ? ev.passKind : null,
      };
    } else if (cur.ball_state === 2 && passStart) {
      const z = cur.ball_z_mm / 1000;
      if (z < minZ) minZ = z;
      if (z > maxZ) maxZ = z;
    } else if (prev.ball_state === 2 && cur.ball_state !== 2 && passStart) {
      const toSlot = cur.ball_owner_slot;
      const toPlayer = toSlot >= 0 ? cur.players?.[toSlot] : null;
      if (toPlayer && cur.possession_side === passStart.side) {
        const age = currentTick - cur.tick;
        if (age >= 0 && age <= 14) {
          const x2 = toPlayer.x_mm / 1000;
          const y2 = toPlayer.y_mm / 1000;
          const dist = Math.hypot(x2 - passStart.x, y2 - passStart.y);
          const passKind = passStart.eventKind !== null
            ? passStart.eventKind
            : (minZ <= 0.32 ? 1 : maxZ >= 2.25 ? 2 : dist >= 9.5 ? 3 : dist <= 2.1 ? 5 : 0);
          links.push({
            x1: passStart.x,
            y1: passStart.y,
            x2,
            y2,
            age,
            side: passStart.side,
            passKind,
          });
        }
      }
      passStart = null;
    }
  }
  return links.slice(-2);
}

/**
 * Draw FM-style fixed-court rhythm & atmosphere cues.
 */
export function drawCourtRhythm(ctx, court, baseFrame, history, effects, toPx, scale, dpr, w, h, reduced, passEvents = null) {
  const { length, width } = court;
  const hx = length / 2;
  const hy = width / 2;

  // 1. Subtle attacking-direction flow bar along sideline apron
  const poss = baseFrame.possession_side;
  if (baseFrame.game_phase === 1 && (poss === 0 || poss === 1)) {
    const dir = poss === 0 ? 1 : -1;
    const isHome = poss === 0;
    const [x0, yTop] = toPx(0, hy + 0.28);
    const [x1] = toPx(dir * hx, hy + 0.28);
    const [, yBot] = toPx(0, -hy - 0.28);
    const flowGrad = ctx.createLinearGradient(x0, 0, x1, 0);
    flowGrad.addColorStop(0, 'rgba(0,0,0,0)');
    flowGrad.addColorStop(1, isHome ? 'rgba(59, 130, 246, 0.55)' : 'rgba(239, 68, 68, 0.55)');
    ctx.strokeStyle = flowGrad;
    ctx.lineWidth = 3 * dpr;
    ctx.beginPath();
    ctx.moveTo(x0, yTop);
    ctx.lineTo(x1, yTop);
    ctx.moveTo(x0, yBot);
    ctx.lineTo(x1, yBot);
    ctx.stroke();

    // 2. Shot-clock urgency pulse when <= 5.0 seconds
    const sc = baseFrame.shot_clock_ds ?? baseFrame.shot_clock_tenths ?? 0;
    if (sc > 0 && sc <= 50) {
      const pulse = reduced ? 0.65 : 0.42 + 0.45 * Math.abs(Math.sin(baseFrame.tick * 0.7));
      const urgentColor = sc <= 20
        ? `rgba(239, 68, 68, ${pulse.toFixed(2)})`
        : `rgba(251, 191, 36, ${pulse.toFixed(2)})`;
      const [bxPx, byTop] = toPx(dir * (hx + 0.16), hy);
      const [, byBot] = toPx(dir * (hx + 0.16), -hy);
      ctx.strokeStyle = urgentColor;
      ctx.lineWidth = 4 * dpr;
      ctx.beginPath();
      ctx.moveTo(bxPx, byTop);
      ctx.lineTo(bxPx, byBot);
      ctx.stroke();
    }
  }

  // 3. Ultra-subtle ghost hairlines for completed recent passes (never competes with active pass)
  if (baseFrame.ball_state !== 2) {
    const passLinks = extractRecentPassLinks(history, baseFrame.tick, passEvents);
    for (const link of passLinks) {
      const fade = Math.max(0, 1 - link.age / 14);
      const [x1, y1] = toPx(link.x1, link.y1);
      const [x2, y2] = toPx(link.x2, link.y2);
      ctx.save();
      ctx.strokeStyle = `rgba(255, 255, 255, ${(0.18 * fade).toFixed(2)})`;
      ctx.lineWidth = 1.2 * dpr;
      ctx.setLineDash([3 * dpr, 4 * dpr]);
      ctx.beginPath();
      ctx.moveTo(x1, y1);
      ctx.lineTo(x2, y2);
      ctx.stroke();
      ctx.setLineDash([]);
      ctx.restore();
    }
  }

  // 4. Net ripple, block/steal shockwaves & subtle apron broadcast event toast
  let toast = null;
  for (const fx of effects) {
    const a = 1 - fx.progress;
    if (fx.kind === 'swish') {
      const [rxPx, ryPx] = toPx(fx.end * (hx - court.rim), 0);
      const rBase = court.rimRadius * scale;
      const sway = reduced ? 0 : Math.sin(fx.progress * Math.PI * 3) * 0.25 * a;
      ctx.save();
      ctx.strokeStyle = fx.isDunk
        ? `rgba(250, 204, 21, ${(0.95 * a).toFixed(2)})`
        : `rgba(255, 255, 255, ${(0.85 * a).toFixed(2)})`;
      ctx.lineWidth = (fx.isDunk ? 2.2 : 1.6) * dpr;
      for (let k = 0; k < 8; k += 1) {
        const theta = (k * Math.PI) / 4 + sway;
        ctx.beginPath();
        ctx.moveTo(rxPx + Math.cos(theta) * rBase * 0.45, ryPx + Math.sin(theta) * rBase * 0.45);
        ctx.lineTo(rxPx + Math.cos(theta) * rBase * (1.15 + (fx.isDunk ? 0.55 : 0.35) * a), ryPx + Math.sin(theta) * rBase * (1.15 + (fx.isDunk ? 0.55 : 0.35) * a));
        ctx.stroke();
      }
      ctx.restore();
      const label = fx.isDunk
        ? `暴扣得分  +${fx.pts}`
        : fx.pts >= 3 ? `三分命中  +${fx.pts}` : fx.pts === 2 ? `命中得分  +${fx.pts}` : `罚球命中  +${fx.pts}`;
      toast = { text: label, accent: fx.isDunk || fx.pts >= 3 ? '#facc15' : '#4ade80', alpha: Math.min(1, a * 1.4) };
    } else if (fx.kind === 'block') {
      const [bxPx, byPx] = toPx(fx.x, fx.y);
      ctx.strokeStyle = `rgba(248, 113, 113, ${(0.90 * a).toFixed(2)})`;
      ctx.lineWidth = 2.6 * dpr;
      ctx.beginPath();
      ctx.arc(bxPx, byPx, (0.28 + fx.progress * 0.95) * scale, 0, Math.PI * 2);
      ctx.stroke();
      toast = { text: '强硬封盖', accent: '#f87171', alpha: Math.min(1, a * 1.4) };
    } else if (fx.kind === 'steal') {
      const [sxPx, syPx] = toPx(fx.x, fx.y);
      ctx.strokeStyle = `rgba(56, 189, 248, ${(0.88 * a).toFixed(2)})`;
      ctx.lineWidth = 2.4 * dpr;
      ctx.beginPath();
      ctx.arc(sxPx, syPx, (0.25 + fx.progress * 0.85) * scale, 0, Math.PI * 2);
      ctx.stroke();
      if (!toast) toast = { text: '抢断反击', accent: '#38bdf8', alpha: Math.min(1, a * 1.4) };
    } else if (fx.kind === 'whistle' && !toast) {
      toast = { text: '裁判鸣哨', accent: '#f59e0b', alpha: Math.min(1, a * 1.3) };
    }
  }

  if (toast && toast.alpha > 0.05) {
    ctx.save();
    ctx.globalAlpha = toast.alpha;
    const font = `700 ${Math.round(12 * dpr)}px -apple-system, BlinkMacSystemFont, "PingFang SC", sans-serif`;
    ctx.font = font;
    const tw = ctx.measureText(toast.text).width + 22 * dpr;
    const th = 24 * dpr;
    const tx = (w - tw) / 2;
    const ty = h - th - 6 * dpr;
    ctx.fillStyle = 'rgba(15, 23, 42, 0.90)';
    ctx.beginPath();
    ctx.roundRect(tx, ty, tw, th, 6 * dpr);
    ctx.fill();
    ctx.strokeStyle = toast.accent;
    ctx.lineWidth = 1.5 * dpr;
    ctx.stroke();
    ctx.fillStyle = toast.accent;
    ctx.textAlign = 'center';
    ctx.textBaseline = 'middle';
    ctx.fillText(toast.text, tx + tw / 2, ty + th / 2 + 0.5 * dpr);
    ctx.restore();
  }
}

/**
 * Draw authentic Football Manager 2D–style circular NBA player token
 * with distinct geometric indicators for all 20 VisibleAction states (0..19).
 */
export function drawFmPlayer(ctx, geom, state, dpr, scale, reduced) {
  const { px, py, drawY, rad, drawRad, ang } = geom;
  const {
    isHome, jersey, hasBall, isScreening, isAirborne,
    inContact, landed, lift, alpha, action, speedMps, vx, vy, cutIntensity, tick,
  } = state;

  // 1. Ground contact shadow
  const shadowOpacity = isAirborne
    ? Math.max(0.16, 0.44 - lift * 0.02)
    : (landed && !reduced ? 0.34 + 0.14 * (1 - alpha) : 0.32);
  const shadowY = py + rad * (isAirborne ? 0.45 : 0.22);
  const shadowRx = rad * (isAirborne ? Math.max(0.75, 1.0 - lift * 0.02) : 0.98);
  const shadowRy = rad * (isAirborne ? 0.46 : 0.58);
  ctx.fillStyle = `rgba(10, 14, 22, ${shadowOpacity.toFixed(2)})`;
  ctx.beginPath();
  ctx.ellipse(px + (isAirborne ? 1.5 * dpr : 0.8 * dpr), shadowY, shadowRx, shadowRy, 0, 0, Math.PI * 2);
  ctx.fill();

  // 2. Hard-cut / plant-and-brake floor scuff mark
  if (!reduced && !isAirborne && cutIntensity > 0.28 && speedMps > 0.8) {
    const moveAng = Math.atan2(-vy, vx);
    ctx.save();
    ctx.strokeStyle = `rgba(255, 248, 220, ${(0.30 * cutIntensity).toFixed(2)})`;
    ctx.lineWidth = 1.8 * dpr;
    ctx.beginPath();
    ctx.arc(px, py, rad * 1.18, moveAng + Math.PI - 0.55, moveAng + Math.PI + 0.55);
    ctx.stroke();
    ctx.restore();
  }

  // 3. Velocity & glide trails
  if (!reduced && (action === 2 || action === 4 || action === 11 || action === 18 || speedMps > 4.4)) {
    const moveAng = speedMps > 0.4 ? Math.atan2(-vy, vx) : -ang;
    const isDrive = action === 4;
    const isLayup = action === 11;
    const isDive = action === 18;
    ctx.save();
    ctx.translate(px, drawY);
    ctx.rotate(moveAng + Math.PI);
    ctx.lineCap = 'round';
    if (isLayup) {
      ctx.strokeStyle = 'rgba(251, 191, 36, 0.72)';
      ctx.lineWidth = 2.6 * dpr;
      ctx.beginPath();
      ctx.moveTo(drawRad * 1.1, -drawRad * 0.25);
      ctx.lineTo(drawRad * 2.0, -drawRad * 0.15);
      ctx.moveTo(drawRad * 1.1, drawRad * 0.25);
      ctx.lineTo(drawRad * 2.0, drawRad * 0.15);
      ctx.stroke();
    } else if (isDive) {
      ctx.strokeStyle = 'rgba(74, 222, 128, 0.80)';
      ctx.lineWidth = 2.2 * dpr;
      ctx.beginPath();
      ctx.moveTo(drawRad * 1.05, -drawRad * 0.32);
      ctx.lineTo(drawRad * 1.85, 0);
      ctx.lineTo(drawRad * 1.05, drawRad * 0.32);
      ctx.stroke();
    } else {
      ctx.strokeStyle = isDrive
        ? 'rgba(56, 189, 248, 0.78)'
        : (isHome ? 'rgba(147, 197, 253, 0.48)' : 'rgba(252, 165, 165, 0.48)');
      ctx.lineWidth = (isDrive ? 2.1 : 1.5) * dpr;
      const count = isDrive ? 2 : 1;
      for (let k = 0; k < count; k += 1) {
        const off = drawRad * (1.28 + k * 0.30);
        const span = drawRad * 0.42;
        ctx.beginPath();
        ctx.moveTo(off - span * 0.45, -span);
        ctx.lineTo(off, 0);
        ctx.lineTo(off - span * 0.45, span);
        ctx.stroke();
      }
    }
    ctx.restore();
  }

  // 4. Ball-handler pulsing golden floor ring
  if (hasBall) {
    const pulse = reduced ? 1.36 : 1.30 + 0.10 * Math.sin(tick * 0.6 + alpha * 0.6);
    ctx.strokeStyle = 'rgba(250, 204, 21, 0.80)';
    ctx.lineWidth = 2.4 * dpr;
    ctx.beginPath();
    ctx.arc(px, drawY, drawRad * pulse, 0, Math.PI * 2);
    ctx.stroke();
  }

  // 5. Distinct geometric NBA action language for all 20 actions
  ctx.save();
  ctx.translate(px, drawY);
  ctx.rotate(-ang);

  if (action === 5) {
    ctx.strokeStyle = 'rgba(251, 146, 60, 0.90)';
    ctx.lineWidth = 3.0 * dpr;
    ctx.lineCap = 'round';
    ctx.beginPath();
    ctx.arc(0, 0, drawRad * 1.32, Math.PI - 0.85, Math.PI + 0.85);
    ctx.stroke();
  }

  if (isScreening) {
    const barX = drawRad * 1.38;
    const halfBar = drawRad * 1.22;
    ctx.strokeStyle = 'rgba(250, 204, 21, 0.30)';
    ctx.lineWidth = 5.5 * dpr;
    ctx.lineCap = 'round';
    ctx.beginPath();
    ctx.moveTo(barX, -halfBar);
    ctx.lineTo(barX, halfBar);
    ctx.stroke();

    ctx.strokeStyle = '#facc15';
    ctx.lineWidth = 2.6 * dpr;
    ctx.beginPath();
    ctx.moveTo(drawRad * 0.98, 0);
    ctx.lineTo(barX, 0);
    ctx.moveTo(barX, -halfBar);
    ctx.lineTo(barX, halfBar);
    ctx.stroke();
  }

  if (action === 7) {
    const rr = drawRad * 1.36;
    ctx.strokeStyle = 'rgba(34, 211, 238, 0.86)';
    ctx.lineWidth = 2.0 * dpr;
    ctx.setLineDash([4 * dpr, 3 * dpr]);
    ctx.beginPath();
    ctx.arc(0, 0, rr, -1.35, 1.35);
    ctx.stroke();
    ctx.setLineDash([]);
    ctx.fillStyle = 'rgba(34, 211, 238, 0.92)';
    ctx.beginPath();
    ctx.moveTo(rr * Math.cos(1.35) + 2.5 * dpr, rr * Math.sin(1.35));
    ctx.lineTo(rr * Math.cos(1.35) - 2.5 * dpr, rr * Math.sin(1.35) - 2.5 * dpr);
    ctx.lineTo(rr * Math.cos(1.35) - 2.5 * dpr, rr * Math.sin(1.35) + 2.5 * dpr);
    ctx.closePath();
    ctx.fill();
  }

  if (action === 8 || action === 9) {
    ctx.strokeStyle = action === 8 ? 'rgba(253, 224, 71, 0.82)' : 'rgba(134, 239, 172, 0.82)';
    ctx.lineWidth = 2.0 * dpr;
    ctx.beginPath();
    ctx.arc(0, 0, drawRad * 1.32, -0.72, 0.72);
    ctx.stroke();
  }

  if (action === 4) {
    ctx.strokeStyle = 'rgba(56, 189, 248, 0.88)';
    ctx.lineWidth = 2.3 * dpr;
    ctx.beginPath();
    ctx.arc(0, 0, drawRad * 1.36, -0.75, 0.75);
    ctx.stroke();
  }

  if (action === 10) {
    ctx.strokeStyle = 'rgba(251, 191, 36, 0.90)';
    ctx.lineWidth = 2.3 * dpr;
    ctx.beginPath();
    ctx.arc(0, 0, drawRad * (isAirborne ? 1.40 : 1.28), -0.82, 0.82);
    ctx.stroke();
  } else if (action === 11) {
    ctx.strokeStyle = 'rgba(253, 224, 71, 0.90)';
    ctx.lineWidth = 2.4 * dpr;
    ctx.beginPath();
    ctx.arc(0, 0, drawRad * (isAirborne ? 1.42 : 1.28), -1.05, 1.05);
    ctx.stroke();
  } else if (action === 12) {
    ctx.strokeStyle = 'rgba(250, 204, 21, 0.96)';
    ctx.lineWidth = 2.8 * dpr;
    ctx.beginPath();
    ctx.arc(0, 0, drawRad * 1.44, 0, Math.PI * 2);
    ctx.stroke();
    ctx.strokeStyle = 'rgba(255, 255, 255, 0.72)';
    ctx.lineWidth = 1.4 * dpr;
    ctx.beginPath();
    ctx.arc(0, 0, drawRad * 1.66, -0.9, 0.9);
    ctx.stroke();
  }

  if (action === 13) {
    ctx.strokeStyle = isHome ? 'rgba(147, 197, 253, 0.76)' : 'rgba(252, 165, 165, 0.76)';
    ctx.lineWidth = 2.0 * dpr;
    ctx.lineCap = 'round';
    ctx.beginPath();
    ctx.arc(0, 0, drawRad * 1.26, -Math.PI * 0.68, -Math.PI * 0.32);
    ctx.stroke();
    ctx.beginPath();
    ctx.arc(0, 0, drawRad * 1.26, Math.PI * 0.32, Math.PI * 0.68);
    ctx.stroke();
  } else if (action === 14) {
    const reach = drawRad * 2.05;
    const grad = ctx.createRadialGradient(0, 0, drawRad * 0.9, 0, 0, reach);
    grad.addColorStop(0, 'rgba(248, 113, 113, 0.40)');
    grad.addColorStop(1, 'rgba(248, 113, 113, 0.0)');
    ctx.fillStyle = grad;
    ctx.beginPath();
    ctx.moveTo(0, 0);
    ctx.arc(0, 0, reach, -0.58, 0.58);
    ctx.closePath();
    ctx.fill();
    ctx.strokeStyle = 'rgba(248, 113, 113, 0.90)';
    ctx.lineWidth = 2.1 * dpr;
    ctx.beginPath();
    ctx.arc(0, 0, drawRad * 1.38, -0.64, 0.64);
    ctx.stroke();
  } else if (action === 15) {
    ctx.strokeStyle = 'rgba(248, 113, 113, 0.95)';
    ctx.lineWidth = 2.5 * dpr;
    ctx.beginPath();
    ctx.arc(0, 0, drawRad * 1.36, -0.82, 0.82);
    ctx.stroke();
    ctx.strokeStyle = 'rgba(255, 255, 255, 0.88)';
    ctx.lineWidth = 1.6 * dpr;
    ctx.beginPath();
    ctx.arc(0, 0, drawRad * 1.56, -0.55, 0.55);
    ctx.stroke();
  }

  if (action === 16) {
    ctx.strokeStyle = 'rgba(74, 222, 128, 0.78)';
    ctx.lineWidth = 2.6 * dpr;
    ctx.lineCap = 'round';
    ctx.beginPath();
    ctx.arc(0, 0, drawRad * 1.30, Math.PI - 0.92, Math.PI + 0.92);
    ctx.stroke();
  } else if (action === 17) {
    ctx.strokeStyle = 'rgba(74, 222, 128, 0.90)';
    ctx.lineWidth = 2.3 * dpr;
    ctx.beginPath();
    ctx.arc(0, 0, drawRad * (isAirborne ? 1.40 : 1.28), 0, Math.PI * 2);
    ctx.stroke();
  } else if (action === 18) {
    ctx.strokeStyle = 'rgba(74, 222, 128, 0.92)';
    ctx.lineWidth = 2.4 * dpr;
    ctx.beginPath();
    ctx.arc(0, 0, drawRad * 1.35, -0.70, 0.70);
    ctx.stroke();
  } else if (action === 19) {
    ctx.strokeStyle = 'rgba(148, 163, 184, 0.82)';
    ctx.lineWidth = 1.8 * dpr;
    ctx.setLineDash([2.5 * dpr, 2.5 * dpr]);
    ctx.beginPath();
    ctx.arc(0, 0, drawRad * 1.24, 0, Math.PI * 2);
    ctx.stroke();
    ctx.setLineDash([]);
  }

  // 6. Rock-solid Football Manager 2D circular jersey disc
  const isFallen = action === 19;
  const baseLight = isFallen ? '#64748b' : (isHome ? '#3b82f6' : '#ef4444');
  const baseDark = isFallen ? '#334155' : (isHome ? '#1d4ed8' : '#991b1b');
  const bodyGrad = ctx.createRadialGradient(-drawRad * 0.28, -drawRad * 0.28, drawRad * 0.1, 0, 0, drawRad);
  bodyGrad.addColorStop(0, baseLight);
  bodyGrad.addColorStop(1, baseDark);

  ctx.fillStyle = bodyGrad;
  ctx.beginPath();
  ctx.arc(0, 0, drawRad, 0, Math.PI * 2);
  ctx.fill();

  ctx.strokeStyle = isHome ? 'rgba(191, 219, 254, 0.38)' : 'rgba(254, 202, 202, 0.38)';
  ctx.lineWidth = 1.1 * dpr;
  ctx.beginPath();
  ctx.arc(0, 0, drawRad * 0.78, 0, Math.PI * 2);
  ctx.stroke();

  ctx.strokeStyle = hasBall
    ? '#fde047'
    : (isScreening ? '#facc15' : (inContact ? '#fb923c' : '#f8fafc'));
  ctx.lineWidth = (hasBall || inContact ? 2.3 : 1.6) * dpr;
  ctx.beginPath();
  ctx.arc(0, 0, drawRad, 0, Math.PI * 2);
  ctx.stroke();

  ctx.fillStyle = hasBall ? '#fde047' : '#f8fafc';
  ctx.beginPath();
  ctx.moveTo(drawRad + 3.2 * dpr, 0);
  ctx.lineTo(drawRad - 0.6 * dpr, -2.8 * dpr);
  ctx.lineTo(drawRad - 0.6 * dpr, 2.8 * dpr);
  ctx.closePath();
  ctx.fill();

  ctx.restore();

  // 7. Crisp jersey number
  ctx.save();
  ctx.font = `800 ${Math.max(8, Math.round(drawRad * 0.92))}px -apple-system, BlinkMacSystemFont, sans-serif`;
  ctx.textAlign = 'center';
  ctx.textBaseline = 'middle';
  ctx.fillStyle = 'rgba(0, 0, 0, 0.45)';
  ctx.fillText(String(jersey), px + 0.6 * dpr, drawY + 1.1 * dpr);
  ctx.fillStyle = '#ffffff';
  ctx.fillText(String(jersey), px, drawY + 0.4 * dpr);
  ctx.restore();
}

/**
 * Compute hand-anchored screen coordinates for a held / dribbled basketball.
 */
export function heldBallScreenPos(ownerGeom, isAirborne, ballZ, scale, dpr) {
  const { px, drawY, drawRad, ang } = ownerGeom;
  const fx = Math.cos(ang);
  const fy = -Math.sin(ang);
  const rx = -fy;
  const ry = fx;
  const fwdDist = isAirborne ? drawRad * 0.76 : drawRad * 0.86;
  const sideDist = isAirborne ? 0 : drawRad * 0.44;
  const bxPx = px + fx * fwdDist + rx * sideDist;
  const byPx = drawY + fy * fwdDist + ry * sideDist;
  const heightNorm = Math.max(0, Math.min(1, (ballZ - 0.15) / 0.95));
  const baseRad = Math.max(0.21 * scale, 3.8 * dpr);
  const radius = baseRad * (0.86 + 0.22 * heightNorm);
  const shadowScale = 0.72 + 0.28 * (1 - heightNorm);
  return { bxPx, byPx, radius, shadowScale, heightNorm };
}

/**
 * Draw high-contrast, passer-anchored active pass trajectory on the 2D maple floor:
 * - Dark casing underlay so trajectories never wash out against bright hardwood
 * - 0 Chest: sharp crisp white-gold laser line
 * - 1 Bounce: cyan-white dashed path + bright double-ring floor bounce impact
 * - 2 Lob: soft ground shadow track + elevated curved golden air-track (FM 2D depth without weird vertical poles)
 * - 3 Outlet: bold orange-white dual fast-break ribbon + directional chevrons
 * - 5 Handoff: compact close-range exchange arc
 */
export function drawPassFlight(ctx, rawTrail, history, passKind, toPx, scale, dpr, reduced) {
  const trail = buildPassTrajectory(history, rawTrail);
  if (trail.length < 2 || reduced) return;
  const meta = PASS_KIND_META[passKind] ?? PASS_KIND_META[0];
  ctx.save();
  ctx.lineCap = 'round';
  ctx.lineJoin = 'round';

  const pts = trail.map((pt) => {
    const [x, y] = toPx(pt.x, pt.y);
    return { x, y, z: pt.z };
  });

  if (passKind === 5) {
    const p0 = pts[0];
    const p1 = pts[pts.length - 1];
    ctx.strokeStyle = 'rgba(15, 23, 42, 0.45)';
    ctx.lineWidth = 5.0 * dpr;
    ctx.beginPath();
    ctx.moveTo(p0.x, p0.y);
    ctx.lineTo(p1.x, p1.y);
    ctx.stroke();

    ctx.strokeStyle = `rgba(${meta.color}, 0.95)`;
    ctx.lineWidth = 2.6 * dpr;
    ctx.beginPath();
    ctx.moveTo(p0.x, p0.y);
    ctx.lineTo(p1.x, p1.y);
    ctx.stroke();

    ctx.strokeStyle = 'rgba(255, 255, 255, 0.88)';
    ctx.lineWidth = 1.6 * dpr;
    ctx.beginPath();
    ctx.arc(p1.x, p1.y, 0.34 * scale, 0, Math.PI * 2);
    ctx.stroke();
    ctx.restore();
    return;
  }

  // Lob (2): draw subtle straight ground shadow path FIRST so the curved air arc reads as true height
  if (passKind === 2) {
    ctx.strokeStyle = 'rgba(15, 23, 42, 0.28)';
    ctx.lineWidth = 2.0 * dpr;
    ctx.setLineDash([3 * dpr, 4 * dpr]);
    ctx.beginPath();
    ctx.moveTo(pts[0].x, pts[0].y);
    for (let i = 1; i < pts.length; i += 1) ctx.lineTo(pts[i].x, pts[i].y);
    ctx.stroke();
    ctx.setLineDash([]);
  }

  // Draw dark contrast casing + crisp bright core
  const drawPolyline = (strokeStyle, widthScale, dash) => {
    ctx.setLineDash(dash);
    for (let i = 1; i < pts.length; i += 1) {
      const a = pts[i - 1];
      const b = pts[i];
      const ratio = i / (pts.length - 1);
      ctx.strokeStyle = strokeStyle(ratio);
      ctx.lineWidth = Math.max(1.4 * dpr, widthScale * dpr * (0.45 + 0.55 * ratio));
      ctx.beginPath();
      ctx.moveTo(a.x, a.y);
      ctx.lineTo(b.x, b.y);
      ctx.stroke();
    }
    ctx.setLineDash([]);
  };

  const dash = passKind === 1
    ? [6 * dpr, 4 * dpr]
    : passKind === 2
      ? [2.5 * dpr, 4.5 * dpr]
      : [];
  const coreWidth = passKind === 3 ? 3.8 : 2.8;

  // Underlay dark casing for unmistakable readability on warm maple wood
  drawPolyline((r) => `rgba(15, 23, 42, ${(0.22 + 0.28 * r).toFixed(2)})`, coreWidth + 2.2, dash);
  // Crisp foreground colored core
  drawPolyline((r) => `rgba(${meta.color}, ${(0.38 + 0.60 * r).toFixed(2)})`, coreWidth, dash);

  // Bounce pass (1): unmistakable floor impact bullseye at lowest Z
  if (passKind === 1) {
    let minIdx = -1;
    let minZ = Infinity;
    for (let i = 0; i < pts.length; i += 1) {
      if (pts[i].z < minZ) {
        minZ = pts[i].z;
        minIdx = i;
      }
    }
    if (minIdx >= 0 && minZ < 0.65) {
      const bp = pts[minIdx];
      ctx.strokeStyle = 'rgba(15, 23, 42, 0.55)';
      ctx.lineWidth = 3.2 * dpr;
      ctx.beginPath();
      ctx.arc(bp.x, bp.y, 0.30 * scale, 0, Math.PI * 2);
      ctx.stroke();

      ctx.strokeStyle = 'rgba(125, 211, 252, 0.96)';
      ctx.lineWidth = 1.8 * dpr;
      ctx.beginPath();
      ctx.arc(bp.x, bp.y, 0.30 * scale, 0, Math.PI * 2);
      ctx.stroke();

      ctx.fillStyle = '#e0f2fe';
      ctx.beginPath();
      ctx.arc(bp.x, bp.y, 2.2 * dpr, 0, Math.PI * 2);
      ctx.fill();
    }
  }

  // Outlet pass (3): crisp speed chevrons along trajectory
  if (passKind === 3 && pts.length >= 2) {
    const p0 = pts[pts.length - 2];
    const p1 = pts[pts.length - 1];
    const ang = Math.atan2(p1.y - p0.y, p1.x - p0.x);
    const head = 6.5 * dpr;
    ctx.strokeStyle = 'rgba(255, 247, 237, 0.95)';
    ctx.lineWidth = 2.2 * dpr;
    ctx.beginPath();
    ctx.moveTo(p1.x - Math.cos(ang - 0.55) * head, p1.y - Math.sin(ang - 0.55) * head);
    ctx.lineTo(p1.x, p1.y);
    ctx.lineTo(p1.x - Math.cos(ang + 0.55) * head, p1.y - Math.sin(ang + 0.55) * head);
    ctx.stroke();
  }

  ctx.restore();
}

/**
 * Draw 3D-shaded NBA basketball.
 */
export function drawBasketball3D(ctx, bxPx, liftY, shadowX, shadowY, ballRad, shScale, dribble, dpr) {
  ctx.fillStyle = `rgba(0, 0, 0, ${((dribble ? 0.52 : 0.44) * shScale).toFixed(2)})`;
  ctx.beginPath();
  ctx.ellipse(shadowX, shadowY, ballRad * 0.94 * shScale, ballRad * 0.58 * shScale, 0, 0, Math.PI * 2);
  ctx.fill();

  const grad = ctx.createRadialGradient(
    bxPx - ballRad * 0.32,
    liftY - ballRad * 0.32,
    ballRad * 0.12,
    bxPx,
    liftY,
    ballRad,
  );
  grad.addColorStop(0, '#fdba74');
  grad.addColorStop(0.45, '#f97316');
  grad.addColorStop(1, '#9a3412');
  ctx.fillStyle = grad;
  ctx.beginPath();
  ctx.arc(bxPx, liftY, ballRad, 0, Math.PI * 2);
  ctx.fill();

  ctx.save();
  ctx.beginPath();
  ctx.arc(bxPx, liftY, ballRad, 0, Math.PI * 2);
  ctx.clip();
  ctx.strokeStyle = 'rgba(67, 20, 7, 0.72)';
  ctx.lineWidth = Math.max(0.8, 0.14 * ballRad);
  ctx.beginPath();
  ctx.moveTo(bxPx - ballRad, liftY);
  ctx.lineTo(bxPx + ballRad, liftY);
  ctx.moveTo(bxPx, liftY - ballRad);
  ctx.lineTo(bxPx, liftY + ballRad);
  ctx.stroke();
  ctx.restore();

  ctx.strokeStyle = '#431407';
  ctx.lineWidth = 1.3 * dpr;
  ctx.beginPath();
  ctx.arc(bxPx, liftY, ballRad, 0, Math.PI * 2);
  ctx.stroke();
}
