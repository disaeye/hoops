// Broadcast-grade NBA CourtOptix / Second Spectrum 2D visual primitives:
// - 3-Tier Visual Focus Hierarchy (Ball & Handler -> Athletes -> Physical Contact & Micro-Feedback)
// - Clean top-down athlete discs with directional shoulder arcs & vertical jump elevation
// - Transient Amber Contact Force Arcs driven directly by engine public_flags & 0x40
// - 3D height-driven basketball & ground shadow + subtle net ripple & brief floating callouts
// - Analytical action glyphs & pass-chain overlays gated cleanly behind Tactical Overlays mode

export const HIGH_SIGNAL_ACTIONS = new Set([4, 5, 6, 7, 10, 11, 12, 14, 15, 16, 17, 18, 19]);

export const PASS_KIND_META = Object.freeze({
  0: { name: '胸前平传', color: '248, 250, 252', accent: '253, 224, 71', solid: true },  // Chest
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
 * Build a shooter-anchored trajectory for an active shot in flight:
 * prepends the shooter's release position from the tick immediately preceding
 * ball_state === 3 so the shot arc never starts detached in mid-air.
 */
export function buildShotTrajectory(history, trail) {
  if (!Array.isArray(trail) || trail.length === 0) return [];
  const out = [...trail];
  const firstPt = out[0];
  if (!firstPt || !Number.isFinite(firstPt.x) || !Number.isFinite(firstPt.y)) return out;
  if (Array.isArray(history) && history.length >= 2) {
    let idx = history.length - 1;
    while (
      idx > 0
      && history[idx]
      && history[idx - 1]
      && history[idx].ball_state === 3
      && history[idx - 1].tick === history[idx].tick - 1
      && history[idx - 1].quarter === history[idx].quarter
    ) {
      idx -= 1;
    }
    const releaseFrame = history[idx];
    if (releaseFrame && releaseFrame.ball_state !== 3 && releaseFrame.ball_owner_slot >= 0) {
      const shooter = releaseFrame.players?.[releaseFrame.ball_owner_slot];
      if (shooter && shooter.roster_idx !== 0xff && Number.isFinite(shooter.x_mm) && Number.isFinite(shooter.y_mm)) {
        const rx = shooter.x_mm / 1000;
        const ry = shooter.y_mm / 1000;
        const rz = Math.max(1.8, (releaseFrame.ball_z_mm || 2100) / 1000);
        const dist = Math.hypot(firstPt.x - rx, firstPt.y - ry);
        if (dist > 0.12 && dist < 4.5) {
          out.unshift({ x: rx, y: ry, z: rz, state: 3 });
        }
      }
    }
  }
  return out;
}

/**
 * Extract up to 2 recent completed pass links from consecutive history frames
 * (used only when Tactical Overlays are enabled).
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

function drawFloatingCallout(ctx, x, y, text, accent, alpha, dpr, w, h) {
  if (alpha <= 0.04) return;
  ctx.save();
  ctx.globalAlpha = Math.min(1, alpha);
  const fontSize = Math.round(11.5 * dpr);
  ctx.font = `800 ${fontSize}px -apple-system, BlinkMacSystemFont, "Inter", "PingFang SC", sans-serif`;
  const padX = 9 * dpr;
  const tw = ctx.measureText(text).width + padX * 2;
  const th = fontSize + 9 * dpr;
  const cx = Math.max(8 * dpr, Math.min(w - tw - 8 * dpr, x - tw / 2));
  const cy = Math.max(8 * dpr, Math.min(h - th - 8 * dpr, y - th / 2));

  ctx.fillStyle = 'rgba(11, 14, 20, 0.88)';
  ctx.beginPath();
  if (typeof ctx.roundRect === 'function') ctx.roundRect(cx, cy, tw, th, 999);
  else ctx.rect(cx, cy, tw, th);
  ctx.fill();

  ctx.strokeStyle = accent;
  ctx.lineWidth = 1.4 * dpr;
  ctx.stroke();

  ctx.fillStyle = accent;
  ctx.textAlign = 'center';
  ctx.textBaseline = 'middle';
  ctx.fillText(text, cx + tw / 2, cy + th / 2 + 0.5 * dpr);
  ctx.restore();
}

/**
 * Draw subtle broadcast rim net-ripple & brief floating micro-feedback callouts.
 * Analytical pass-history hairlines are shown ONLY when showTactical is enabled.
 */
export function drawCourtRhythm(ctx, court, baseFrame, history, effects, toPx, scale, dpr, w, h, reduced, passEvents = null, showTactical = false) {
  const { length, width } = court;
  const hx = length / 2;
  const hy = width / 2;

  // Subtle baseline shot-clock urgency edge glow ONLY when <= 2.0s
  const poss = baseFrame.possession_side;
  if (baseFrame.game_phase === 1 && (poss === 0 || poss === 1)) {
    const dir = poss === 0 ? 1 : -1;
    const rawSc = baseFrame.shot_clock_ds ?? baseFrame.shot_clock_tenths ?? 0;
    const sc = rawSc < 0xfffe ? rawSc : 0;
    if (sc > 0 && sc <= 20) {
      const pulse = reduced ? 0.55 : 0.35 + 0.40 * Math.abs(Math.sin(baseFrame.tick * 0.85));
      const [bxPx, byTop] = toPx(dir * (hx + 0.14), hy);
      const [, byBot] = toPx(dir * (hx + 0.14), -hy);
      ctx.save();
      ctx.strokeStyle = `rgba(239, 68, 68, ${pulse.toFixed(2)})`;
      ctx.lineWidth = 3 * dpr;
      ctx.beginPath();
      ctx.moveTo(bxPx, byTop);
      ctx.lineTo(bxPx, byBot);
      ctx.stroke();
      ctx.restore();
    }
  }

  // Recent completed pass links: ONLY in Tactical Overlays mode
  if (showTactical && baseFrame.ball_state !== 2) {
    const passLinks = extractRecentPassLinks(history, baseFrame.tick, passEvents);
    for (const link of passLinks) {
      const fade = Math.max(0, 1 - link.age / 14);
      const [x1, y1] = toPx(link.x1, link.y1);
      const [x2, y2] = toPx(link.x2, link.y2);
      ctx.save();
      ctx.strokeStyle = `rgba(248, 250, 252, ${(0.22 * fade).toFixed(2)})`;
      ctx.lineWidth = 1.25 * dpr;
      ctx.setLineDash([3 * dpr, 4 * dpr]);
      ctx.beginPath();
      ctx.moveTo(x1, y1);
      ctx.lineTo(x2, y2);
      ctx.stroke();
      ctx.setLineDash([]);
      ctx.restore();
    }
  }

  // Net ripple on made shots + brief localized broadcast callout badges
  for (const fx of effects) {
    const a = 1 - fx.progress;
    const driftY = (reduced ? 0 : fx.progress * 18) * dpr;
    if (fx.kind === 'swish') {
      const [rxPx, ryPx] = toPx(fx.end * (hx - court.rim), 0);
      const rBase = court.rimRadius * scale;
      const sway = reduced ? 0 : Math.sin(fx.progress * Math.PI * 3.5) * 0.22 * a;
      ctx.save();
      ctx.strokeStyle = fx.pts >= 3
        ? `rgba(250, 204, 21, ${(0.88 * a).toFixed(2)})`
        : `rgba(248, 250, 252, ${(0.82 * a).toFixed(2)})`;
      ctx.lineWidth = 1.6 * dpr;
      for (let k = 0; k < 8; k += 1) {
        const theta = (k * Math.PI) / 4 + sway;
        ctx.beginPath();
        ctx.moveTo(rxPx + Math.cos(theta) * rBase * 0.48, ryPx + Math.sin(theta) * rBase * 0.48);
        ctx.lineTo(
          rxPx + Math.cos(theta) * rBase * (1.12 + (fx.isDunk ? 0.45 : 0.28) * a),
          ryPx + Math.sin(theta) * rBase * (1.12 + (fx.isDunk ? 0.45 : 0.28) * a),
        );
        ctx.stroke();
      }
      ctx.restore();
      const badgeText = fx.isAnd1 ? `AND-1  +${fx.pts}` : `+${fx.pts}`;
      const accent = fx.isAnd1 || fx.pts >= 3 ? '#FACC15' : '#4ADE80';
      const [axPx] = toPx(fx.end * (hx + court.apronX * 0.42), 0);
      drawFloatingCallout(ctx, axPx, ryPx - 14 * dpr - driftY, badgeText, accent, Math.min(1, a * 1.45), dpr, w, h);
    } else if (fx.kind === 'block') {
      const [bxPx, byPx] = toPx(fx.x, fx.y);
      ctx.save();
      ctx.strokeStyle = `rgba(248, 113, 113, ${(0.75 * a).toFixed(2)})`;
      ctx.lineWidth = 2.0 * dpr;
      ctx.beginPath();
      ctx.arc(bxPx, byPx, (0.26 + fx.progress * 0.78) * scale, 0, Math.PI * 2);
      ctx.stroke();
      ctx.restore();
      drawFloatingCallout(ctx, bxPx, byPx - 16 * dpr - driftY, 'BLOCK', '#F87171', Math.min(1, a * 1.45), dpr, w, h);
    } else if (fx.kind === 'steal') {
      const [sxPx, syPx] = toPx(fx.x, fx.y);
      ctx.save();
      ctx.strokeStyle = `rgba(56, 189, 248, ${(0.75 * a).toFixed(2)})`;
      ctx.lineWidth = 2.0 * dpr;
      ctx.beginPath();
      ctx.arc(sxPx, syPx, (0.24 + fx.progress * 0.72) * scale, 0, Math.PI * 2);
      ctx.stroke();
      ctx.restore();
      drawFloatingCallout(ctx, sxPx, syPx - 16 * dpr - driftY, 'STEAL', '#38BDF8', Math.min(1, a * 1.45), dpr, w, h);
    } else if (fx.kind === 'oob') {
      const [oxPx, oyPx] = toPx(fx.x, fx.y);
      drawFloatingCallout(ctx, oxPx, oyPx - 14 * dpr - driftY, 'OOB', '#FBBF24', Math.min(1, a * 1.45), dpr, w, h);
    }
  }
}

/**
 * Draw broadcast-grade top-down athlete disc:
 * - Clean Home (#1D4ED8) vs Away (#B91C1C) disc with crisp white rim stroke
 * - Subtle directional shoulder arc showing true facing orientation
 * - Vertical jump elevation (shadow separation + subtle disc scale when airborne)
 * - Tier 1 warm golden possession halo around ball handler
 * - Tier 3 transient directional Amber Contact Force Arc on real opposing contact (public_flags & 0x40)
 * - Optional analytical action indicators ONLY when showTactical is true
 */
export function drawFmPlayer(ctx, geom, state, dpr, scale, reduced, showTactical = false) {
  const { px, py, drawY, rad, drawRad, frontHalfPx, sideHalfPx, ang } = geom;
  const shFront = Number.isFinite(frontHalfPx) ? frontHalfPx : drawRad * 0.78;
  const shSide = Number.isFinite(sideHalfPx) ? sideHalfPx : drawRad * 1.18;
  const {
    isHome, jersey, hasBall, isScreening, isAirborne, isFinishing,
    inContact, contactAngle, landed, lift, alpha, action, speedMps = 0, vx = 0, vy = 0, tick,
  } = state;

  const isFallen = action === 19;

  // 0. Subtle Sprint / Cut Motion Wake behind high-speed runners (broadcast momentum cue)
  if (!reduced && !isAirborne && !isFallen && speedMps > 3.5) {
    const moveAng = Math.atan2(-vy, vx);
    const wakeInt = Math.min(1, (speedMps - 3.5) / 3.8);
    const wakeCol = isHome ? '147, 197, 253' : '252, 165, 165';
    ctx.save();
    ctx.lineCap = 'round';
    for (let k = 0; k < 2; k += 1) {
      const dist = drawRad * (1.28 + k * 0.42) + wakeInt * 2.5 * dpr;
      const aWake = (0.34 - k * 0.14) * wakeInt;
      ctx.strokeStyle = `rgba(${wakeCol}, ${aWake.toFixed(2)})`;
      ctx.lineWidth = (2.6 - k * 0.9) * dpr;
      ctx.beginPath();
      ctx.arc(px, drawY, dist, moveAng + Math.PI - 0.52, moveAng + Math.PI + 0.52);
      ctx.stroke();
    }
    ctx.restore();
  }

  // 1. Ground contact shadow (separates & softens cleanly on jump elevation)
  const liftNorm = Math.min(1, lift / 9.5);
  const shadowOpacity = isAirborne
    ? Math.max(0.14, 0.38 - liftNorm * 0.18)
    : (landed && !reduced ? 0.34 + 0.10 * (1 - alpha) : 0.30);
  const shadowOffX = (isAirborne ? 1.6 + liftNorm * 3.4 : 0.7) * dpr;
  const shadowOffY = rad * (isAirborne ? 0.42 + liftNorm * 0.52 : 0.18);
  const shadowRx = rad * (isAirborne ? Math.max(0.70, 0.98 - liftNorm * 0.22) : 1.00);
  const shadowRy = rad * (isAirborne ? 0.46 : 0.64);
  ctx.fillStyle = `rgba(8, 11, 18, ${shadowOpacity.toFixed(2)})`;
  ctx.beginPath();
  ctx.ellipse(px + shadowOffX, py + shadowOffY, shadowRx, shadowRy, 0, 0, Math.PI * 2);
  ctx.fill();

  // 1b. Subtle airborne altitude ring (makes jump shots, dunks, blocks & rebounds pop off the floor)
  if (isAirborne && !isFallen) {
    const isOffAir = action === 10 || action === 11 || action === 12 || isFinishing || hasBall;
    const airColor = isOffAir ? 'rgba(253, 224, 71, 0.46)' : 'rgba(125, 211, 252, 0.46)';
    ctx.save();
    ctx.strokeStyle = airColor;
    ctx.lineWidth = 1.6 * dpr;
    ctx.setLineDash([3.5 * dpr, 3 * dpr]);
    ctx.beginPath();
    ctx.arc(px, drawY, drawRad * 1.24, 0, Math.PI * 2);
    ctx.stroke();
    ctx.setLineDash([]);
    ctx.restore();
  }

  // 2. Tier 1: Ball-handler soft floor spotlight + crisp dual possession halo
  if (hasBall) {
    const pulse = reduced ? 1.34 : 1.30 + 0.055 * Math.sin(tick * 0.55 + alpha * 0.55);
    ctx.save();
    const spotR = drawRad * 2.15;
    const floorGlow = ctx.createRadialGradient(px, py, drawRad * 0.45, px, py, spotR);
    floorGlow.addColorStop(0, 'rgba(250, 204, 21, 0.22)');
    floorGlow.addColorStop(0.6, 'rgba(250, 204, 21, 0.08)');
    floorGlow.addColorStop(1, 'rgba(250, 204, 21, 0)');
    ctx.fillStyle = floorGlow;
    ctx.beginPath();
    ctx.arc(px, py, spotR, 0, Math.PI * 2);
    ctx.fill();

    ctx.strokeStyle = 'rgba(251, 191, 36, 0.28)';
    ctx.lineWidth = 4.4 * dpr;
    ctx.beginPath();
    ctx.arc(px, drawY, drawRad * pulse, 0, Math.PI * 2);
    ctx.stroke();

    ctx.strokeStyle = 'rgba(254, 240, 138, 0.94)';
    ctx.lineWidth = 1.8 * dpr;
    ctx.beginPath();
    ctx.arc(px, drawY, drawRad * pulse, 0, Math.PI * 2);
    ctx.stroke();
    ctx.restore();
  }

  // 3. Tier 3: Transient Directional Amber Contact Force Arc (driven strictly by public_flags & 0x40)
  if (inContact) {
    const cAng = Number.isFinite(contactAngle) ? contactAngle : -ang;
    const arcR = drawRad + 3.6 * dpr;
    ctx.save();
    ctx.lineCap = 'round';
    ctx.strokeStyle = 'rgba(245, 158, 11, 0.38)';
    ctx.lineWidth = 5.4 * dpr;
    ctx.beginPath();
    ctx.arc(px, drawY, arcR, cAng - 0.68, cAng + 0.68);
    ctx.stroke();
    ctx.strokeStyle = '#FBBF24';
    ctx.lineWidth = 2.3 * dpr;
    ctx.beginPath();
    ctx.arc(px, drawY, arcR, cAng - 0.64, cAng + 0.64);
    ctx.stroke();
    ctx.restore();
  }

  // 4. Broadcast-Clean Physical Action Cues (screens, closeouts/contests, post/box-out seals)
  if (!isFallen && (isScreening || action === 14 || action === 15 || action === 17 || action === 5 || action === 16 || showTactical)) {
    ctx.save();
    ctx.translate(px, drawY);
    ctx.rotate(-ang);
    ctx.lineCap = 'round';
    if (isScreening) {
      // Crisp planted screen wall bracket directly across shoulders
      const barX = drawRad * 1.24;
      const halfBar = drawRad * 1.08;
      ctx.strokeStyle = 'rgba(250, 204, 21, 0.34)';
      ctx.lineWidth = 5.2 * dpr;
      ctx.beginPath();
      ctx.moveTo(barX, -halfBar);
      ctx.lineTo(barX, halfBar);
      ctx.stroke();
      ctx.strokeStyle = '#FACC15';
      ctx.lineWidth = 2.4 * dpr;
      ctx.beginPath();
      ctx.moveTo(barX, -halfBar);
      ctx.lineTo(barX, halfBar);
      ctx.stroke();
    } else if (action === 14 || action === 15 || action === 17) {
      // Closeout / Contest / Rebound twin reach arms extending forward from shoulders
      const reachCol = action === 17 ? 'rgba(74, 222, 128, 0.86)' : 'rgba(248, 250, 252, 0.86)';
      const reachLen = drawRad * (action === 17 ? 1.48 : 1.38);
      ctx.strokeStyle = reachCol;
      ctx.lineWidth = 2.2 * dpr;
      for (const sgn of [-1, 1]) {
        ctx.beginPath();
        ctx.moveTo(drawRad * 0.25, sgn * drawRad * 0.84);
        ctx.lineTo(reachLen, sgn * drawRad * 0.56);
        ctx.stroke();
      }
    } else if (action === 5 || action === 16) {
      // Post-up / Box-out rear seal arc
      ctx.strokeStyle = action === 5 ? 'rgba(251, 146, 60, 0.82)' : 'rgba(74, 222, 128, 0.78)';
      ctx.lineWidth = 2.2 * dpr;
      ctx.beginPath();
      ctx.arc(0, 0, drawRad * 1.26, Math.PI - 0.78, Math.PI + 0.78);
      ctx.stroke();
    }
    ctx.restore();
  }

  // 5. Tier 2: Anisotropic Oriented-Shoulder Broadcast Athlete Disc (M12/M20 broadcast polish)
  ctx.save();
  ctx.translate(px, drawY);
  ctx.rotate(-ang);

  const rimStroke = hasBall ? '#FEF08A' : '#F8FAFC';

  // Subtle ball-handler forearm reach toward held/dribbled ball (grounding hand-ball coupling)
  if (hasBall && !isFallen) {
    ctx.strokeStyle = isHome ? '#2563EB' : '#DC2626';
    ctx.lineCap = 'round';
    ctx.lineWidth = Math.max(2.4 * dpr, drawRad * 0.28);
    ctx.beginPath();
    ctx.moveTo(drawRad * 0.18, isAirborne ? 0 : drawRad * 0.60);
    ctx.lineTo(drawRad * (isAirborne ? 0.88 : 1.02), isAirborne ? 0 : drawRad * 0.52);
    ctx.stroke();
  }

  // Subtle shooting release flare ahead of shooter during jumper / layup / dunk
  if (!isFallen && (action === 10 || action === 11 || action === 12)) {
    ctx.strokeStyle = action === 12 ? 'rgba(250, 204, 21, 0.88)' : 'rgba(253, 224, 71, 0.70)';
    ctx.lineWidth = 2.0 * dpr;
    ctx.lineCap = 'round';
    ctx.beginPath();
    ctx.arc(0, 0, drawRad * 1.42, -0.52, 0.52);
    ctx.stroke();
  }

  // Oriented athletic shoulders (1:1 physical torso depth × shoulder width, crisp contrast over paint)
  if (!isFallen) {
    if (typeof ctx.createLinearGradient === 'function') {
      const shGrad = ctx.createLinearGradient(-shFront, 0, shFront, 0);
      if (isHome) {
        shGrad.addColorStop(0, '#172554');
        shGrad.addColorStop(0.55, '#1D4ED8');
        shGrad.addColorStop(1, '#3B82F6');
      } else {
        shGrad.addColorStop(0, '#450A0A');
        shGrad.addColorStop(0.55, '#B91C1C');
        shGrad.addColorStop(1, '#EF4444');
      }
      ctx.fillStyle = shGrad;
    } else {
      ctx.fillStyle = isHome ? '#1E3A8A' : '#7F1D1D';
    }
    ctx.beginPath();
    ctx.ellipse(-shFront * 0.05, 0, shFront, shSide, 0, 0, Math.PI * 2);
    ctx.fill();
    ctx.strokeStyle = hasBall ? 'rgba(254, 240, 138, 0.70)' : 'rgba(248, 250, 252, 0.44)';
    ctx.lineWidth = 1.15 * dpr;
    ctx.stroke();
  }

  // Core crisp jersey disc with subtle studio 3D radial shading
  const bodyGrad = ctx.createRadialGradient(
    -drawRad * 0.30,
    -drawRad * 0.30,
    drawRad * 0.08,
    0,
    0,
    drawRad,
  );
  if (isFallen) {
    bodyGrad.addColorStop(0, '#64748B');
    bodyGrad.addColorStop(1, '#334155');
  } else if (isHome) {
    bodyGrad.addColorStop(0, '#3B82F6');
    bodyGrad.addColorStop(0.55, '#1D4ED8');
    bodyGrad.addColorStop(1, '#1E3A8A');
  } else {
    bodyGrad.addColorStop(0, '#EF4444');
    bodyGrad.addColorStop(0.55, '#B91C1C');
    bodyGrad.addColorStop(1, '#7F1D1D');
  }
  ctx.fillStyle = bodyGrad;
  ctx.beginPath();
  ctx.arc(0, 0, drawRad, 0, Math.PI * 2);
  ctx.fill();

  // Subtle top-left studio rim sheen
  ctx.strokeStyle = isHome ? 'rgba(191, 219, 254, 0.28)' : 'rgba(254, 202, 202, 0.26)';
  ctx.lineWidth = 0.95 * dpr;
  ctx.beginPath();
  ctx.arc(0, 0, drawRad * 0.82, 0, Math.PI * 2);
  ctx.stroke();

  // Crisp outer rim stroke (exclusive to core jersey disc)
  ctx.strokeStyle = rimStroke;
  ctx.lineWidth = (hasBall ? 2.2 : 1.65) * dpr;
  ctx.beginPath();
  ctx.arc(0, 0, drawRad, 0, Math.PI * 2);
  ctx.stroke();

  // Crisp Directional Facing Nose / Visor Arc (snug to front shoulder)
  ctx.lineCap = 'round';
  ctx.strokeStyle = hasBall ? 'rgba(254, 240, 138, 0.98)' : 'rgba(248, 250, 252, 0.90)';
  ctx.lineWidth = 2.1 * dpr;
  ctx.beginPath();
  ctx.arc(0, 0, drawRad + 1.6 * dpr, -0.42, 0.42);
  ctx.stroke();

  ctx.restore();

  // 6. Razor-sharp outlined jersey number
  ctx.save();
  const numPx = Math.max(8, Math.round(drawRad * 0.96));
  ctx.font = `800 ${numPx}px -apple-system, BlinkMacSystemFont, "Inter", sans-serif`;
  ctx.textAlign = 'center';
  ctx.textBaseline = 'middle';
  if (typeof ctx.strokeText === 'function') {
    ctx.lineJoin = 'round';
    ctx.strokeStyle = 'rgba(7, 11, 18, 0.78)';
    ctx.lineWidth = Math.max(1.8 * dpr, drawRad * 0.24);
    ctx.strokeText(String(jersey), px, drawY + 0.4 * dpr);
  }
  ctx.fillStyle = '#FFFFFF';
  ctx.fillText(String(jersey), px, drawY + 0.4 * dpr);
  ctx.restore();
}

/**
 * Compute hand-anchored screen coordinates for a held / dribbled basketball,
 * reflecting dynamic dribble height z via scale and shadow offset.
 */
/**
 * Project engine-authoritative ball XY onto the handler's body-right axis to obtain a smooth
 * `[-1, +1]` dribble-hand sign (`+1` right hand, `-1` left hand, `0` crossover centerline).
 */
export function resolveHeldBallHandSign(ownerGeom, ball) {
  if (!ownerGeom || !ball || ball.state !== 1) return 1;
  if (!Number.isFinite(ownerGeom.xm) || !Number.isFinite(ownerGeom.ym)) return 1;
  if (!Number.isFinite(ball.x) || !Number.isFinite(ball.y)) return 1;
  const ballRight = (ball.x - ownerGeom.xm) * Math.sin(ownerGeom.ang)
    - (ball.y - ownerGeom.ym) * Math.cos(ownerGeom.ang);
  return Math.max(-1, Math.min(1, ballRight / 0.24));
}

export function heldBallScreenPos(ownerGeom, isAirborne, ballZ, scale, dpr, dribblePhase = 0, handSign = 1) {
  const { px, drawY, drawRad, ang } = ownerGeom;
  const fx = Math.cos(ang);
  const fy = -Math.sin(ang);
  const rx = -fy;
  const ry = fx;
  const heightNorm = Math.max(0, Math.min(1, (ballZ - 0.12) / 0.98));
  const fwdDist = isAirborne ? drawRad * 0.92 : drawRad * (1.06 + 0.14 * (1 - heightNorm));
  const clampedSign = Number.isFinite(handSign) ? Math.max(-1, Math.min(1, handSign)) : 1;
  const sideDist = isAirborne ? 0 : drawRad * (0.58 + 0.08 * Math.sin(dribblePhase)) * clampedSign;
  const bxPx = px + fx * fwdDist + rx * sideDist;
  const byPx = drawY + fy * fwdDist + ry * sideDist;
  const baseRad = Math.max(0.145 * scale, 3.2 * dpr); // ~1.2x physical ball radius (0.1213m) for broadcast legibility
  const radius = baseRad * (0.84 + 0.28 * heightNorm);
  const shadowScale = 0.66 + 0.34 * (1 - heightNorm);
  const floorHit = !isAirborne && ballZ <= 0.30;
  return { bxPx, byPx, radius, shadowScale, heightNorm, floorHit };
}

/**
 * Draw clean, refined broadcast pass trajectory on the 2D maple floor.
 */
export function drawPassFlight(ctx, rawTrail, history, passKind, toPx, scale, dpr, reduced) {
  const trail = buildPassTrajectory(history, rawTrail);
  if (trail.length < 2 || reduced) return;
  const meta = PASS_KIND_META[passKind] ?? PASS_KIND_META[0];
  ctx.save();
  ctx.lineCap = 'round';
  ctx.lineJoin = 'round';

  let maxZ = 0;
  const pts = trail.map((pt) => {
    const [gx, gy] = toPx(pt.x, pt.y);
    const zClamped = Math.max(0, Math.min(4.5, pt.z || 0));
    if (zClamped > maxZ) maxZ = zClamped;
    const lift = Math.max(0, zClamped - 0.8) * scale * 0.16;
    return { x: gx, y: gy - lift, gx, gy, z: zClamped };
  });

  if (passKind === 5) {
    const p0 = pts[0];
    const p1 = pts[pts.length - 1];
    ctx.strokeStyle = `rgba(${meta.color}, 0.72)`;
    ctx.lineWidth = 2.0 * dpr;
    ctx.beginPath();
    ctx.moveTo(p0.x, p0.y);
    ctx.lineTo(p1.x, p1.y);
    ctx.stroke();
    ctx.restore();
    return;
  }

  // Elevated pass (lob or high outlet > 1.65m): ground-shadow trace anchors true 2.5D height
  if (passKind === 2 || maxZ > 1.65) {
    ctx.strokeStyle = 'rgba(8, 12, 20, 0.24)';
    ctx.lineWidth = 1.6 * dpr;
    ctx.setLineDash([3 * dpr, 4 * dpr]);
    ctx.beginPath();
    ctx.moveTo(pts[0].gx, pts[0].gy);
    for (let i = 1; i < pts.length; i += 1) ctx.lineTo(pts[i].gx, pts[i].gy);
    ctx.stroke();
    ctx.setLineDash([]);
  }

  const dash = passKind === 1
    ? [5 * dpr, 4 * dpr]
    : passKind === 2
      ? [3 * dpr, 4 * dpr]
      : [];
  const coreWidth = passKind === 3 ? 2.6 : 2.0;

  ctx.setLineDash(dash);
  for (let i = 1; i < pts.length; i += 1) {
    const a = pts[i - 1];
    const b = pts[i];
    const ratio = i / (pts.length - 1);
    // Soft luminous outer ribbon
    ctx.strokeStyle = `rgba(${meta.accent}, ${(0.08 + 0.20 * ratio).toFixed(2)})`;
    ctx.lineWidth = Math.max(2.2 * dpr, (coreWidth + 2.4) * dpr * (0.4 + 0.6 * ratio));
    ctx.beginPath();
    ctx.moveTo(a.x, a.y);
    ctx.lineTo(b.x, b.y);
    ctx.stroke();

    // Crisp pass core
    ctx.strokeStyle = `rgba(${meta.color}, ${(0.22 + 0.62 * ratio).toFixed(2)})`;
    ctx.lineWidth = Math.max(1.1 * dpr, coreWidth * dpr * (0.4 + 0.6 * ratio));
    ctx.beginPath();
    ctx.moveTo(a.x, a.y);
    ctx.lineTo(b.x, b.y);
    ctx.stroke();
  }
  ctx.setLineDash([]);

  // Bounce pass (1): subtle floor bounce ring at lowest Z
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
      ctx.strokeStyle = 'rgba(125, 211, 252, 0.85)';
      ctx.lineWidth = 1.5 * dpr;
      ctx.beginPath();
      ctx.arc(bp.x, bp.y, 0.26 * scale, 0, Math.PI * 2);
      ctx.stroke();
    }
  }

  // Leading velocity chevron on active passes so direction reads instantaneously
  if (pts.length >= 2) {
    const tip = pts[pts.length - 1];
    const prev = pts[pts.length - 2];
    const segD = Math.hypot(tip.x - prev.x, tip.y - prev.y);
    if (segD > 4 * dpr) {
      const pAng = Math.atan2(tip.y - prev.y, tip.x - prev.x);
      const back = Math.min(segD * 0.35, 10 * dpr);
      const ax = tip.x - Math.cos(pAng) * back;
      const ay = tip.y - Math.sin(pAng) * back;
      const wing = 5.2 * dpr;
      ctx.strokeStyle = `rgba(${meta.accent}, 0.88)`;
      ctx.lineWidth = 1.8 * dpr;
      ctx.beginPath();
      ctx.moveTo(ax - Math.cos(pAng - 0.55) * wing, ay - Math.sin(pAng - 0.55) * wing);
      ctx.lineTo(ax, ay);
      ctx.lineTo(ax - Math.cos(pAng + 0.55) * wing, ay - Math.sin(pAng + 0.55) * wing);
      ctx.stroke();
    }
  }

  ctx.restore();
}

/**
 * Draw crisp 3D-shaded NBA basketball with height-driven ground shadow and classic curved seams.
 */
export function drawBasketball3D(ctx, bxPx, liftY, shadowX, shadowY, ballRad, shScale, dribble, dpr, spinAngle = 0) {
  // Dual-layer ground shadow (soft penumbra + dark core reads cleanly on both maple & dark slate paint)
  ctx.fillStyle = `rgba(4, 7, 13, ${((dribble ? 0.24 : 0.22) * shScale).toFixed(2)})`;
  ctx.beginPath();
  ctx.ellipse(shadowX, shadowY, ballRad * 1.24 * shScale, ballRad * 0.78 * shScale, 0, 0, Math.PI * 2);
  ctx.fill();
  ctx.fillStyle = `rgba(4, 7, 13, ${((dribble ? 0.54 : 0.46) * shScale).toFixed(2)})`;
  ctx.beginPath();
  ctx.ellipse(shadowX, shadowY, ballRad * 0.94 * shScale, ballRad * 0.58 * shScale, 0, 0, Math.PI * 2);
  ctx.fill();

  // Warm orange radial body
  const grad = ctx.createRadialGradient(
    bxPx - ballRad * 0.32,
    liftY - ballRad * 0.32,
    ballRad * 0.10,
    bxPx,
    liftY,
    ballRad,
  );
  grad.addColorStop(0, '#FED7AA');
  grad.addColorStop(0.42, '#F97316');
  grad.addColorStop(1, '#9A3412');
  ctx.fillStyle = grad;
  ctx.beginPath();
  ctx.arc(bxPx, liftY, ballRad, 0, Math.PI * 2);
  ctx.fill();

  // Classic basketball curved seams clipped inside sphere & rotating smoothly with spinAngle
  ctx.save();
  ctx.beginPath();
  ctx.arc(bxPx, liftY, ballRad, 0, Math.PI * 2);
  ctx.clip();
  ctx.translate(bxPx, liftY);
  if (Number.isFinite(spinAngle) && spinAngle !== 0) ctx.rotate(spinAngle);
  ctx.strokeStyle = 'rgba(67, 20, 7, 0.76)';
  ctx.lineWidth = Math.max(0.75, 0.13 * ballRad);
  ctx.beginPath();
  ctx.moveTo(-ballRad, 0);
  ctx.lineTo(ballRad, 0);
  ctx.moveTo(0, -ballRad);
  ctx.lineTo(0, ballRad);
  ctx.arc(-ballRad * 0.95, 0, ballRad * 0.72, -0.75, 0.75);
  ctx.stroke();
  ctx.beginPath();
  ctx.arc(ballRad * 0.95, 0, ballRad * 0.72, Math.PI - 0.75, Math.PI + 0.75);
  ctx.stroke();
  ctx.restore();

  // Crisp specular glint for immediate broadcast legibility over red jerseys & dark paint
  ctx.fillStyle = 'rgba(255, 247, 237, 0.52)';
  ctx.beginPath();
  ctx.arc(bxPx - ballRad * 0.32, liftY - ballRad * 0.32, ballRad * 0.20, 0, Math.PI * 2);
  ctx.fill();

  ctx.strokeStyle = '#2C0B02';
  ctx.lineWidth = 1.35 * dpr;
  ctx.beginPath();
  ctx.arc(bxPx, liftY, ballRad, 0, Math.PI * 2);
  ctx.stroke();
}
