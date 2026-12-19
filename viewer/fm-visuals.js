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
  const { px, py, drawY, rad, drawRad, ang } = geom;
  const {
    isHome, jersey, hasBall, isScreening, isAirborne,
    inContact, contactAngle, landed, lift, alpha, action, tick,
  } = state;

  // 1. Ground contact shadow (separates & softens cleanly on jump elevation)
  const liftNorm = Math.min(1, lift / 7.2);
  const shadowOpacity = isAirborne
    ? Math.max(0.14, 0.36 - liftNorm * 0.16)
    : (landed && !reduced ? 0.34 + 0.10 * (1 - alpha) : 0.30);
  const shadowOffX = (isAirborne ? 1.4 + liftNorm * 2.2 : 0.7) * dpr;
  const shadowOffY = rad * (isAirborne ? 0.38 + liftNorm * 0.35 : 0.18);
  const shadowRx = rad * (isAirborne ? Math.max(0.74, 0.96 - liftNorm * 0.18) : 0.96);
  const shadowRy = rad * (isAirborne ? 0.48 : 0.62);
  ctx.fillStyle = `rgba(8, 11, 18, ${shadowOpacity.toFixed(2)})`;
  ctx.beginPath();
  ctx.ellipse(px + shadowOffX, py + shadowOffY, shadowRx, shadowRy, 0, 0, Math.PI * 2);
  ctx.fill();

  // 2. Tier 1: Ball-handler subtle warm possession halo ring
  if (hasBall) {
    const pulse = reduced ? 1.32 : 1.28 + 0.06 * Math.sin(tick * 0.55 + alpha * 0.55);
    ctx.save();
    ctx.strokeStyle = 'rgba(251, 191, 36, 0.24)';
    ctx.lineWidth = 4.5 * dpr;
    ctx.beginPath();
    ctx.arc(px, drawY, drawRad * pulse, 0, Math.PI * 2);
    ctx.stroke();

    ctx.strokeStyle = 'rgba(253, 224, 71, 0.84)';
    ctx.lineWidth = 1.8 * dpr;
    ctx.beginPath();
    ctx.arc(px, drawY, drawRad * pulse, 0, Math.PI * 2);
    ctx.stroke();
    ctx.restore();
  }

  // 3. Tier 3: Transient Directional Amber Contact Force Arc (driven strictly by public_flags & 0x40)
  if (inContact) {
    const cAng = Number.isFinite(contactAngle) ? contactAngle : -ang;
    const arcR = drawRad + 3.4 * dpr;
    ctx.save();
    ctx.lineCap = 'round';
    // Soft amber outer glow
    ctx.strokeStyle = 'rgba(245, 158, 11, 0.36)';
    ctx.lineWidth = 5.4 * dpr;
    ctx.beginPath();
    ctx.arc(px, drawY, arcR, cAng - 0.68, cAng + 0.68);
    ctx.stroke();
    // Crisp glowing amber core arc
    ctx.strokeStyle = '#FBBF24';
    ctx.lineWidth = 2.3 * dpr;
    ctx.beginPath();
    ctx.arc(px, drawY, arcR, cAng - 0.64, cAng + 0.64);
    ctx.stroke();
    ctx.restore();
  }

  // 4. Optional analytical action indicators (ONLY in Tactical Overlays mode)
  if (showTactical) {
    ctx.save();
    ctx.translate(px, drawY);
    ctx.rotate(-ang);
    ctx.lineCap = 'round';
    if (isScreening) {
      const barX = drawRad * 1.40;
      const halfBar = drawRad * 1.15;
      ctx.strokeStyle = 'rgba(250, 204, 21, 0.88)';
      ctx.lineWidth = 2.4 * dpr;
      ctx.beginPath();
      ctx.moveTo(drawRad * 1.02, 0);
      ctx.lineTo(barX, 0);
      ctx.moveTo(barX, -halfBar);
      ctx.lineTo(barX, halfBar);
      ctx.stroke();
    } else if (action === 5 || action === 16) {
      ctx.strokeStyle = action === 5 ? 'rgba(251, 146, 60, 0.82)' : 'rgba(74, 222, 128, 0.78)';
      ctx.lineWidth = 2.2 * dpr;
      ctx.beginPath();
      ctx.arc(0, 0, drawRad * 1.32, Math.PI - 0.82, Math.PI + 0.82);
      ctx.stroke();
    } else if (action === 14 || action === 15) {
      ctx.strokeStyle = 'rgba(248, 113, 113, 0.82)';
      ctx.lineWidth = 2.1 * dpr;
      ctx.beginPath();
      ctx.arc(0, 0, drawRad * 1.34, -0.72, 0.72);
      ctx.stroke();
    }
    ctx.restore();
  }

  // 5. Tier 2: Clean Top-Down Broadcast Athlete Disc
  ctx.save();
  ctx.translate(px, drawY);
  ctx.rotate(-ang);

  const isFallen = action === 19;
  // Preserve exact crisp #1D4ED8 (Home) and #B91C1C (Away) solid body fill
  ctx.fillStyle = isFallen ? '#475569' : (isHome ? '#1D4ED8' : '#B91C1C');
  ctx.beginPath();
  ctx.arc(0, 0, drawRad, 0, Math.PI * 2);
  ctx.fill();

  // Subtle top-left studio rim sheen (keeps solid center color clean & legible)
  ctx.strokeStyle = isHome ? 'rgba(191, 219, 254, 0.28)' : 'rgba(254, 202, 202, 0.26)';
  ctx.lineWidth = 1.0 * dpr;
  ctx.beginPath();
  ctx.arc(0, 0, drawRad * 0.82, 0, Math.PI * 2);
  ctx.stroke();

  // Crisp white broadcast outer rim stroke (warm gold for ball handler)
  ctx.strokeStyle = hasBall ? '#FDE047' : '#F8FAFC';
  ctx.lineWidth = (hasBall ? 2.1 : 1.7) * dpr;
  ctx.beginPath();
  ctx.arc(0, 0, drawRad, 0, Math.PI * 2);
  ctx.stroke();

  // Subtle Directional Shoulder Arc showing true facing orientation
  ctx.lineCap = 'round';
  ctx.strokeStyle = hasBall ? 'rgba(253, 224, 71, 0.92)' : 'rgba(248, 250, 252, 0.84)';
  ctx.lineWidth = 2.2 * dpr;
  ctx.beginPath();
  ctx.arc(0, 0, drawRad + 2.3 * dpr, -0.56, 0.56);
  ctx.stroke();

  ctx.restore();

  // 6. Bold readable jersey number
  ctx.save();
  ctx.font = `800 ${Math.max(8, Math.round(drawRad * 0.92))}px -apple-system, BlinkMacSystemFont, "Inter", sans-serif`;
  ctx.textAlign = 'center';
  ctx.textBaseline = 'middle';
  ctx.fillStyle = 'rgba(0, 0, 0, 0.42)';
  ctx.fillText(String(jersey), px + 0.5 * dpr, drawY + 1.0 * dpr);
  ctx.fillStyle = '#FFFFFF';
  ctx.fillText(String(jersey), px, drawY + 0.35 * dpr);
  ctx.restore();
}

/**
 * Compute hand-anchored screen coordinates for a held / dribbled basketball,
 * reflecting dynamic dribble height z via scale and shadow offset.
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
  const heightNorm = Math.max(0, Math.min(1, (ballZ - 0.12) / 0.98));
  const baseRad = Math.max(0.21 * scale, 3.8 * dpr);
  const radius = baseRad * (0.84 + 0.24 * heightNorm);
  const shadowScale = 0.68 + 0.32 * (1 - heightNorm);
  return { bxPx, byPx, radius, shadowScale, heightNorm };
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

  const pts = trail.map((pt) => {
    const [x, y] = toPx(pt.x, pt.y);
    return { x, y, z: pt.z };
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

  // Lob (2): subtle straight ground shadow path so elevated arc reads clearly
  if (passKind === 2) {
    ctx.strokeStyle = 'rgba(11, 14, 20, 0.22)';
    ctx.lineWidth = 1.6 * dpr;
    ctx.setLineDash([3 * dpr, 4 * dpr]);
    ctx.beginPath();
    ctx.moveTo(pts[0].x, pts[0].y);
    for (let i = 1; i < pts.length; i += 1) ctx.lineTo(pts[i].x, pts[i].y);
    ctx.stroke();
    ctx.setLineDash([]);
  }

  const dash = passKind === 1
    ? [5 * dpr, 4 * dpr]
    : passKind === 2
      ? [2.5 * dpr, 4 * dpr]
      : [];
  const coreWidth = passKind === 3 ? 2.8 : 2.1;

  ctx.setLineDash(dash);
  for (let i = 1; i < pts.length; i += 1) {
    const a = pts[i - 1];
    const b = pts[i];
    const ratio = i / (pts.length - 1);
    ctx.strokeStyle = `rgba(${meta.color}, ${(0.18 + 0.56 * ratio).toFixed(2)})`;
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

  ctx.restore();
}

/**
 * Draw crisp 3D-shaded NBA basketball with height-driven ground shadow and classic curved seams.
 */
export function drawBasketball3D(ctx, bxPx, liftY, shadowX, shadowY, ballRad, shScale, dribble, dpr) {
  // Soft ground shadow (scales and fades with ball.z height)
  ctx.fillStyle = `rgba(8, 11, 18, ${((dribble ? 0.46 : 0.38) * shScale).toFixed(2)})`;
  ctx.beginPath();
  ctx.ellipse(shadowX, shadowY, ballRad * 0.96 * shScale, ballRad * 0.60 * shScale, 0, 0, Math.PI * 2);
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
  grad.addColorStop(0, '#FDBA74');
  grad.addColorStop(0.45, '#F97316');
  grad.addColorStop(1, '#9A3412');
  ctx.fillStyle = grad;
  ctx.beginPath();
  ctx.arc(bxPx, liftY, ballRad, 0, Math.PI * 2);
  ctx.fill();

  // Classic basketball curved seams clipped inside sphere
  ctx.save();
  ctx.beginPath();
  ctx.arc(bxPx, liftY, ballRad, 0, Math.PI * 2);
  ctx.clip();
  ctx.strokeStyle = 'rgba(67, 20, 7, 0.72)';
  ctx.lineWidth = Math.max(0.75, 0.13 * ballRad);
  ctx.beginPath();
  ctx.moveTo(bxPx - ballRad, liftY);
  ctx.lineTo(bxPx + ballRad, liftY);
  ctx.moveTo(bxPx, liftY - ballRad);
  ctx.lineTo(bxPx, liftY + ballRad);
  // Subtle curved side seam
  ctx.arc(bxPx - ballRad * 0.95, liftY, ballRad * 0.72, -0.75, 0.75);
  ctx.stroke();
  ctx.beginPath();
  ctx.arc(bxPx + ballRad * 0.95, liftY, ballRad * 0.72, Math.PI - 0.75, Math.PI + 0.75);
  ctx.stroke();
  ctx.restore();

  ctx.strokeStyle = '#431407';
  ctx.lineWidth = 1.2 * dpr;
  ctx.beginPath();
  ctx.arc(bxPx, liftY, ballRad, 0, Math.PI * 2);
  ctx.stroke();
}
