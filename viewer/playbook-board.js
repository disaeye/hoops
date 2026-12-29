import { courtGeometry, drawCourt } from './court.js';

export const ROLE_LABELS_ZH = {
  primary_creator: '主控核心',
  secondary_handler: '副持球手',
  hub_big: '策应内线',
  rim_runner: '顺下内线',
  movement_shooter: '游走射手',
  shooter: '定点射手',
};

export const ROLE_SHORT_ZH = {
  primary_creator: '主控',
  secondary_handler: '副控',
  hub_big: '策应',
  rim_runner: '内线',
  movement_shooter: '无球',
  shooter: '射手',
};

export const SPACING_LABELS_ZH = {
  five_out: '五外拉开 (5-Out)',
  four_out_dunker: '四外一扣篮点 (4-Out 1-In)',
  horns: '牛角双肘位 (Horns)',
  one_four_high: '1-4 高位 (1-4 High)',
  press_break_middle: '破紧逼中路站位',
  zone_overload_2_1_2: '破联防过载 (2-1-2)',
};

const SIDE_LABELS_ZH = {
  toward_middle: '向中路掩护',
  toward_baseline: '向底线掩护',
  rejectable: '可反跑掩护',
};

const STYLE_LABELS_ZH = {
  pin_down: '下掩护 (Pin-Down)',
  flare: '外弹掩护 (Flare)',
  back_screen: '背掩护 (Back Screen)',
  cross_screen: '横掩护 (Cross Screen)',
};

const STEP_COLORS = ['#fbbf24', '#38bdf8', '#34d399'];

const ROLE_FALLBACKS = {
  primary_creator: ['secondary_handler', 'movement_shooter', 'shooter', 'hub_big', 'rim_runner'],
  secondary_handler: ['primary_creator', 'movement_shooter', 'shooter', 'hub_big', 'rim_runner'],
  hub_big: ['rim_runner', 'secondary_handler', 'shooter', 'movement_shooter', 'primary_creator'],
  rim_runner: ['hub_big', 'shooter', 'movement_shooter', 'secondary_handler', 'primary_creator'],
  movement_shooter: ['shooter', 'secondary_handler', 'primary_creator', 'hub_big', 'rim_runner'],
  shooter: ['movement_shooter', 'secondary_handler', 'primary_creator', 'rim_runner', 'hub_big'],
};

function clamp(v, lo, hi) {
  return Math.max(lo, Math.min(hi, v));
}

function add(a, b) {
  return [a[0] + b[0], a[1] + b[1]];
}

function sub(a, b) {
  return [a[0] - b[0], a[1] - b[1]];
}

function scaleV(v, s) {
  return [v[0] * s, v[1] * s];
}

function len(v) {
  return Math.hypot(v[0], v[1]);
}

function norm(v) {
  const l = len(v);
  return l > 1e-5 ? [v[0] / l, v[1] / l] : [1, 0];
}

function perp(v) {
  return [-v[1], v[0]];
}

function lerpPt(a, b, t) {
  return [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t];
}

function clampCourt(pt, court, allowOutOfBounds = false) {
  const pad = allowOutOfBounds ? -0.45 : 0.72;
  const maxX = court.length / 2 - pad;
  const minX = allowOutOfBounds ? -(court.length / 2) + pad : 0.9;
  const maxY = court.width / 2 - (allowOutOfBounds ? 0.25 : 0.72);
  return [clamp(pt[0], minX, maxX), clamp(pt[1], -maxY, maxY)];
}

/**
 * Evaluate a cubic Bezier curve at parameter t in [0, 1].
 */
export function evalCubic(curve, t) {
  const u = 1 - t;
  const tt = t * t;
  const uu = u * u;
  const uuu = uu * u;
  const ttt = tt * t;
  const { p0, c1, c2, p3 } = curve;
  return [
    uuu * p0[0] + 3 * uu * t * c1[0] + 3 * u * tt * c2[0] + ttt * p3[0],
    uuu * p0[1] + 3 * uu * t * c1[1] + 3 * u * tt * c2[1] + ttt * p3[1],
  ];
}

function evalCubicTangent(curve, t) {
  const u = 1 - t;
  const { p0, c1, c2, p3 } = curve;
  return norm([
    3 * u * u * (c1[0] - p0[0]) + 6 * u * t * (c2[0] - c1[0]) + 3 * t * t * (p3[0] - c2[0]),
    3 * u * u * (c1[1] - p0[1]) + 6 * u * t * (c2[1] - c1[1]) + 3 * t * t * (p3[1] - c2[1]),
  ]);
}

function makeArcCurve(p0, p3, bendMeters) {
  const d = sub(p3, p0);
  const n = perp(norm(d));
  const c1 = add(lerpPt(p0, p3, 0.33), scaleV(n, bendMeters));
  const c2 = add(lerpPt(p0, p3, 0.67), scaleV(n, bendMeters));
  return { p0, c1, c2, p3 };
}

function makeThroughCurve(p0, via, p3, tightness = 0.85) {
  // Cubic Bezier passing near `via` smoothly
  const c1 = lerpPt(p0, via, tightness);
  const c2 = lerpPt(p3, via, tightness);
  return { p0, c1, c2, p3 };
}

/**
 * Compute initial 5-player anchor positions using the exact same polar formula
 * as Rust `crates/hoops-core/src/engine/l3_cognition/floor_spacing.rs`.
 */
export function computeSpacingAnchors(spacing, court) {
  const rimX = court.length / 2 - court.rim;
  const strongSign = 1.0;
  const anchors = spacing?.anchors ?? [];
  return anchors.map((a, idx) => {
    const dist = Number(a.dist_rim_m ?? 6.5);
    const angle = Number(a.angle_rad ?? 0);
    const policy = a.side_policy ?? 'center';
    const side = policy === 'strong'
      ? strongSign
      : (policy === 'weak' || policy === 'mirror' ? -strongSign : (angle >= 0 ? 1.0 : -1.0));
    const y = policy === 'center'
      ? dist * Math.sin(angle)
      : side * dist * Math.sin(Math.abs(angle));
    const x = rimX - dist * Math.cos(angle);
    const [cx, cy] = clampCourt([x, y], court, false);
    return {
      slot: idx,
      jersey: idx + 1,
      role: a.role || 'shooter',
      sidePolicy: policy,
      floatRadius: Number(a.float_radius_m ?? 0.65),
      pos: [cx, cy],
    };
  });
}

function collectActionRoles(action) {
  const roles = new Set();
  for (const step of action?.steps ?? []) {
    for (const p of step.primitives ?? []) {
      for (const k of ['handler', 'screener', 'receiver', 'beneficiary', 'actor', 'target', 'inbounder', 'primary_receiver', 'safety_receiver']) {
        if (p[k]) roles.add(p[k]);
      }
    }
  }
  return roles;
}

/**
 * Recommend the best matching spacing from the catalog based purely on role overlap
 * and action geometry (no hardcoded play-to-spacing table).
 */
export function recommendSpacingForAction(action, spacings) {
  if (!Array.isArray(spacings) || !spacings.length) return null;
  if (!action) return spacings[0];
  const needed = collectActionRoles(action);
  const hasInbound = (action.steps ?? []).some((s) => (s.primitives ?? []).some((p) => p.kind === 'inbound_clear'));
  const hasPost = (action.steps ?? []).some((s) => (s.primitives ?? []).some((p) => p.kind === 'post_seal'));
  let best = spacings[0];
  let bestScore = -Infinity;
  for (const sp of spacings) {
    const spRoles = new Set((sp.anchors ?? []).map((a) => a.role));
    let score = 0;
    for (const r of needed) {
      if (spRoles.has(r)) score += 3;
    }
    const maxDist = Math.max(...(sp.anchors ?? []).map((a) => Number(a.dist_rim_m ?? 0)), 0);
    const hasElbow = (sp.anchors ?? []).some((a) => a.dist_rim_m >= 4.2 && a.dist_rim_m <= 5.6);
    if (hasInbound && maxDist >= 9.0) score += 4;
    if (!hasInbound && maxDist >= 9.5) score -= 2;
    if (hasPost && hasElbow) score += 2.5;
    if (score > bestScore) {
      bestScore = score;
      best = sp;
    }
  }
  return best;
}

function bindRolesToSlots(anchors, action) {
  const roleToSlot = new Map();
  const usedSlots = new Set();
  const needed = [...collectActionRoles(action)];

  // Pass 1: exact role match
  for (const role of needed) {
    const idx = anchors.findIndex((a, i) => !usedSlots.has(i) && a.role === role);
    if (idx !== -1) {
      roleToSlot.set(role, idx);
      usedSlots.add(idx);
    }
  }
  // Pass 2: archetype fallback
  for (const role of needed) {
    if (roleToSlot.has(role)) continue;
    const fallbacks = ROLE_FALLBACKS[role] ?? [];
    let chosen = -1;
    for (const fb of fallbacks) {
      const idx = anchors.findIndex((a, i) => !usedSlots.has(i) && a.role === fb);
      if (idx !== -1) {
        chosen = idx;
        break;
      }
    }
    if (chosen === -1) {
      chosen = anchors.findIndex((_, i) => !usedSlots.has(i));
    }
    if (chosen !== -1) {
      roleToSlot.set(role, chosen);
      usedSlots.add(chosen);
    }
  }
  return roleToSlot;
}

export function describeAdvanceCond(cond) {
  if (!cond) return '';
  const sec = ((cond.timeout_ds ?? cond.ds ?? 0) / 10).toFixed(1);
  switch (cond.kind) {
    case 'screen_planted': return `掩护落位（上限 ${sec}s）`;
    case 'screen_contact': return `掩护接触（上限 ${sec}s）`;
    case 'pass_completed': return `传给${ROLE_SHORT_ZH[cond.role] || cond.role}（上限 ${sec}s）`;
    case 'dho_handoff': return `手递手交接（上限 ${sec}s）`;
    case 'advantage_created': return `创造错位/优势（上限 ${sec}s）`;
    case 'timeout_ds': return `持续 ${sec}s`;
    default: return `${cond.kind} (${sec}s)`;
  }
}

export function describePrimitive(prim) {
  const r = (role) => ROLE_SHORT_ZH[role] || role;
  switch (prim.kind) {
    case 'ball_screen': {
      const rollPct = Math.round((prim.roll_bias ?? 0.5) * 100);
      const popPct = Math.round((prim.pop_bias ?? 0.5) * 100);
      return `持球挡拆：${r(prim.screener)} 为 ${r(prim.handler)} ${SIDE_LABELS_ZH[prim.side] || '掩护'}（顺下 ${rollPct}% / 外弹 ${popPct}%）`;
    }
    case 'dho':
      return `手递手 (DHO)：${r(prim.handler)} 与 ${r(prim.receiver)} 绕掩护交接${prim.fake_keep ? '（含假交真突）' : ''}`;
    case 'off_ball_screen':
      return `无球掩护：${r(prim.screener)} 为 ${r(prim.beneficiary)} 做${STYLE_LABELS_ZH[prim.style] || prim.style}`;
    case 'ghost_slip': {
      const popPct = Math.round((prim.pop_bias ?? 0.5) * 100);
      return `幽灵掩护滑出：${r(prim.actor)} 假掩护 ${r(prim.beneficiary)} 后提前${popPct >= 50 ? '外弹' : '顺下'}（外弹倾向 ${popPct}%）`;
    }
    case 'post_seal':
      return `要位卡位：${r(prim.actor)} 卡位要球，${r(prim.target)} 组织喂球`;
    case 'inbound_clear':
      return `边底线发球：${r(prim.inbounder)} 发球，主接应 ${r(prim.primary_receiver)}，保险点 ${r(prim.safety_receiver)}`;
    default:
      return prim.kind;
  }
}

/**
 * Compile an Action + Spacing config into a multi-step geometric tactical diagram
 * with curved Bezier paths, screen bars, handoff rings, post seals, and pass arcs.
 */
export function buildPlaybookDiagram(action, spacing, court) {
  const anchors = computeSpacingAnchors(spacing, court);
  const roleToSlot = bindRolesToSlots(anchors, action);
  const rim = [court.length / 2 - court.rim, 0];

  // Track mutable player positions across steps so Step 2 flows from Step 1
  const currentPos = anchors.map((a) => [...a.pos]);
  const slotRoles = anchors.map((a) => a.role);
  for (const [role, slot] of roleToSlot.entries()) {
    slotRoles[slot] = role;
  }

  // Determine initial ball holder from Step 1
  let ballSlot = roleToSlot.get('primary_creator') ?? 0;
  const firstPrim = action?.steps?.[0]?.primitives?.[0];
  if (firstPrim) {
    if (firstPrim.kind === 'ball_screen' && roleToSlot.has(firstPrim.handler)) {
      ballSlot = roleToSlot.get(firstPrim.handler);
    } else if (firstPrim.kind === 'dho' && roleToSlot.has(firstPrim.handler)) {
      ballSlot = roleToSlot.get(firstPrim.handler);
    } else if (firstPrim.kind === 'post_seal' && roleToSlot.has(firstPrim.target)) {
      ballSlot = roleToSlot.get(firstPrim.target);
    } else if (firstPrim.kind === 'inbound_clear' && roleToSlot.has(firstPrim.inbounder)) {
      ballSlot = roleToSlot.get(firstPrim.inbounder);
      // Place inbounder out-of-bounds
      const isPressBreak = (action.action_id || '').includes('press');
      currentPos[ballSlot] = isPressBreak
        ? [-(court.length / 2) - 0.35, -1.6]
        : [court.length / 2 + 0.32, 2.4];
      anchors[ballSlot].pos = [...currentPos[ballSlot]];
    }
  }

  const compiledSteps = [];
  const startPositions = currentPos.map((p) => [...p]);
  const initialBallSlot = ballSlot;

  for (let sIdx = 0; sIdx < (action?.steps?.length ?? 0); sIdx++) {
    const step = action.steps[sIdx];
    const color = STEP_COLORS[sIdx % STEP_COLORS.length];
    const paths = [];      // { kind: 'move'|'dribble'|'pass'|'alt', curve, slot?, color, label?, width? }
    const symbols = [];    // { kind: 'screen'|'ghost_screen'|'dho'|'seal', pos, dir, color, label? }
    const stepStartPos = currentPos.map((p) => [...p]);
    const stepBallStart = ballSlot;
    const animations = []; // { slot, curve, startT, endT }
    const ballSegments = []; // { kind: 'carry'|'pass', slot?, curve?, startT, endT }

    for (const prim of step.primitives ?? []) {
      if (prim.kind === 'ball_screen') {
        const hSlot = roleToSlot.get(prim.handler);
        const sSlot = roleToSlot.get(prim.screener);
        if (hSlot === undefined || sSlot === undefined) continue;
        const hPos = currentPos[hSlot];
        const sPos = currentPos[sSlot];
        ballSlot = hSlot;

        const toRim = norm(sub(rim, hPos));
        const rightPerp = perp(toRim); // +y side relative to rim vector
        // Determine screen side sign
        const ySign = hPos[1] >= 0 ? 1 : -1;
        let sideSign = -ySign; // toward_middle: screen on sideline side so handler attacks middle
        if (prim.side === 'toward_baseline') sideSign = ySign;
        else if (prim.side === 'rejectable') sideSign = -ySign * 0.7;

        const angleBias = Number(prim.angle_bias_rad ?? 0);
        const screenOffset = add(
          scaleV(toRim, 1.05),
          scaleV(rightPerp, sideSign * 1.15)
        );
        const screenPos = clampCourt(add(hPos, screenOffset), court);
        const screenNormal = norm([
          toRim[0] * Math.cos(angleBias) - toRim[1] * Math.sin(angleBias),
          toRim[0] * Math.sin(angleBias) + toRim[1] * Math.cos(angleBias),
        ]);

        // 1. Screener curved approach to screen point
        const scrApproach = makeArcCurve(sPos, screenPos, sideSign * 0.75);
        paths.push({ kind: 'move', curve: scrApproach, slot: sSlot, color, label: '上提掩护' });
        symbols.push({ kind: 'screen', pos: screenPos, dir: screenNormal, color });

        // 2. Handler curved dribble rubbing off screen shoulder
        const rubCorner = clampCourt(
          add(screenPos, add(scaleV(toRim, 1.35), scaleV(rightPerp, -sideSign * 1.15))),
          court
        );
        const handlerEnd = clampCourt(
          add(rubCorner, add(scaleV(toRim, 2.35), scaleV(rightPerp, -sideSign * 0.65))),
          court
        );
        const handlerCurve = makeThroughCurve(hPos, rubCorner, handlerEnd, 0.92);
        paths.push({ kind: 'dribble', curve: handlerCurve, slot: hSlot, color, label: '绕掩护突破' });

        // Reject option if rejectable
        if (prim.side === 'rejectable') {
          const rejVia = clampCourt(add(hPos, add(scaleV(toRim, 1.4), scaleV(rightPerp, sideSign * 1.6))), court);
          const rejEnd = clampCourt(add(rejVia, scaleV(toRim, 2.2)), court);
          paths.push({
            kind: 'alt',
            curve: makeThroughCurve(hPos, rejVia, rejEnd, 0.85),
            color,
            label: '反跑突破',
          });
        }

        // 3. Screener roll & pop branches
        const rollBias = Number(prim.roll_bias ?? 0.6);
        const popBias = Number(prim.pop_bias ?? 0.4);
        const rollTarget = clampCourt(add(rim, [-1.85, -sideSign * 0.55]), court);
        const rollCurve = makeArcCurve(screenPos, rollTarget, -sideSign * 0.9);

        const popDir = norm(sub(screenPos, rim));
        const popTarget = clampCourt(
          add(rim, add(scaleV(popDir, court.three + 0.55), scaleV(perp(popDir), sideSign * 1.8))),
          court
        );
        const popCurve = makeArcCurve(screenPos, popTarget, sideSign * 0.65);

        const rollPrimary = rollBias >= popBias;
        paths.push({
          kind: rollPrimary ? 'move' : 'alt',
          curve: rollCurve,
          slot: rollPrimary ? sSlot : undefined,
          color,
          label: `顺下 ${Math.round(rollBias * 100)}%`,
        });
        if (popBias >= 0.2) {
          paths.push({
            kind: rollPrimary ? 'alt' : 'move',
            curve: popCurve,
            slot: rollPrimary ? undefined : sSlot,
            color,
            label: `外弹 ${Math.round(popBias * 100)}%`,
          });
        }

        animations.push({ slot: sSlot, curve: scrApproach, startT: 0.0, endT: 0.42 });
        animations.push({ slot: hSlot, curve: handlerCurve, startT: 0.35, endT: 0.95 });
        animations.push({ slot: sSlot, curve: rollPrimary ? rollCurve : popCurve, startT: 0.50, endT: 1.0 });
        ballSegments.push({ kind: 'carry', slot: hSlot, startT: 0.0, endT: 1.0 });

        currentPos[hSlot] = handlerEnd;
        currentPos[sSlot] = rollPrimary ? rollTarget : popTarget;
      } else if (prim.kind === 'dho') {
        const hSlot = roleToSlot.get(prim.handler);
        const rSlot = roleToSlot.get(prim.receiver);
        if (hSlot === undefined || rSlot === undefined) continue;
        const hPos = currentPos[hSlot];
        const rPos = currentPos[rSlot];

        // If ball isn't at handler yet, show entry pass first
        if (ballSlot !== hSlot) {
          const passCurve = makeArcCurve(currentPos[ballSlot], hPos, 0.35);
          paths.push({ kind: 'pass', curve: passCurve, color, label: '传球起手' });
          ballSegments.push({ kind: 'pass', curve: passCurve, startT: 0.0, endT: 0.25 });
        }

        const exchangePos = clampCourt(lerpPt(hPos, rPos, 0.45), court);
        const toRim = norm(sub(rim, exchangePos));
        const outSign = exchangePos[1] >= 0 ? 1 : -1;

        // Handler dribbles toward exchange spot
        const hCurve = makeArcCurve(hPos, exchangePos, -outSign * 0.45);
        paths.push({ kind: 'dribble', curve: hCurve, slot: hSlot, color, label: '运球逼近' });
        symbols.push({ kind: 'dho', pos: exchangePos, dir: toRim, color });

        // Receiver curls tightly around handler's outside hip and turns the corner downhill
        const loopApex = clampCourt(add(exchangePos, [0.45, outSign * 1.05]), court);
        const rEnd = clampCourt(
          add(exchangePos, add(scaleV(toRim, 2.8), [0, -outSign * 1.15])),
          court
        );
        const rInCurve = makeArcCurve(rPos, exchangePos, outSign * 0.85);
        const rOutCurve = makeThroughCurve(exchangePos, loopApex, rEnd, 0.9);
        paths.push({ kind: 'move', curve: rInCurve, slot: rSlot, color });
        paths.push({ kind: 'dribble', curve: rOutCurve, slot: rSlot, color, label: '绕手递手接球' });

        if (prim.fake_keep) {
          const fakeEnd = clampCourt(add(exchangePos, add(scaleV(toRim, 2.9), [0, -outSign * 1.6])), court);
          paths.push({
            kind: 'alt',
            curve: makeArcCurve(exchangePos, fakeEnd, -outSign * 0.7),
            color,
            label: '假交真突',
          });
        }

        animations.push({ slot: hSlot, curve: hCurve, startT: 0.12, endT: 0.52 });
        animations.push({ slot: rSlot, curve: rInCurve, startT: 0.08, endT: 0.52 });
        animations.push({ slot: rSlot, curve: rOutCurve, startT: 0.52, endT: 1.0 });
        ballSegments.push({ kind: 'carry', slot: hSlot, startT: ballSlot !== hSlot ? 0.25 : 0.0, endT: 0.52 });
        ballSegments.push({ kind: 'carry', slot: rSlot, startT: 0.52, endT: 1.0 });

        currentPos[hSlot] = exchangePos;
        currentPos[rSlot] = rEnd;
        ballSlot = rSlot;
      } else if (prim.kind === 'off_ball_screen') {
        const sSlot = roleToSlot.get(prim.screener);
        const bSlot = roleToSlot.get(prim.beneficiary);
        if (sSlot === undefined || bSlot === undefined) continue;
        const sPos = currentPos[sSlot];
        const bPos = currentPos[bSlot];
        const style = prim.style || 'pin_down';
        const ySign = bPos[1] >= 0 ? 1 : -1;

        let screenPos;
        let bVia;
        let bEnd;
        let cutLabel;

        if (style === 'flare') {
          // Screen on beneficiary's inside/top shoulder; beneficiary flares outward along 3PT arc
          const toBall = norm(sub(currentPos[ballSlot] ?? rim, bPos));
          screenPos = clampCourt(add(bPos, add(scaleV(toBall, 1.35), [-0.45, -ySign * 0.35])), court);
          bVia = clampCourt(add(screenPos, [-1.15, ySign * 0.95]), court);
          bEnd = clampCourt([rim[0] - 6.6, ySign * clamp(Math.abs(bPos[1]) + 0.9, 3.8, court.width / 2 - 1.15)], court);
          cutLabel = '外弹接球';
        } else if (style === 'back_screen') {
          // Screen behind defender; beneficiary dives backdoor to rim
          screenPos = clampCourt(add(bPos, [-0.55, -ySign * 0.85]), court);
          bVia = clampCourt(add(screenPos, [1.05, -ySign * 0.65]), court);
          bEnd = clampCourt(add(rim, [-1.55, -ySign * 0.45]), court);
          cutLabel = '反跑切篮';
        } else if (style === 'cross_screen') {
          // Cross-paint screen to opposite block
          screenPos = clampCourt([rim[0] - 2.9, ySign * 0.65], court);
          bVia = clampCourt([rim[0] - 2.3, 0], court);
          bEnd = clampCourt([rim[0] - 2.1, -ySign * 2.55], court);
          cutLabel = '横向借掩护切入';
        } else {
          // pin_down: screen low, beneficiary curls up around screen to wing/top catch spot
          screenPos = clampCourt(add(lerpPt(sPos, bPos, 0.58), [0.35, -ySign * 0.35]), court);
          bVia = clampCourt(add(screenPos, [-0.95, ySign * 0.95]), court);
          bEnd = clampCourt([rim[0] - 6.8, ySign * 2.6], court);
          cutLabel = '卷切兜出';
        }

        const scrApproach = makeArcCurve(sPos, screenPos, ySign * 0.55);
        const scrDir = norm(sub(bEnd, screenPos));
        paths.push({ kind: 'move', curve: scrApproach, slot: sSlot, color, label: STYLE_LABELS_ZH[style]?.split(' ')[0] || '无球掩护' });
        symbols.push({ kind: 'screen', pos: screenPos, dir: scrDir, color });

        const benCurve = makeThroughCurve(bPos, bVia, bEnd, 0.92);
        paths.push({ kind: 'move', curve: benCurve, slot: bSlot, color, label: cutLabel });

        animations.push({ slot: sSlot, curve: scrApproach, startT: 0.0, endT: 0.42 });
        animations.push({ slot: bSlot, curve: benCurve, startT: 0.25, endT: 0.90 });

        if (ballSlot !== bSlot && ballSlot !== sSlot) {
          const passCurve = makeArcCurve(currentPos[ballSlot], bEnd, ySign * 0.45);
          paths.push({ kind: 'pass', curve: passCurve, color, label: '机会传球' });
          ballSegments.push({ kind: 'carry', slot: ballSlot, startT: 0.0, endT: 0.72 });
          ballSegments.push({ kind: 'pass', curve: passCurve, startT: 0.72, endT: 1.0 });
        } else {
          ballSegments.push({ kind: 'carry', slot: ballSlot, startT: 0.0, endT: 1.0 });
        }

        currentPos[sSlot] = screenPos;
        currentPos[bSlot] = bEnd;
      } else if (prim.kind === 'ghost_slip') {
        const aSlot = roleToSlot.get(prim.actor);
        const bSlot = roleToSlot.get(prim.beneficiary);
        if (aSlot === undefined || bSlot === undefined) continue;
        const aPos = currentPos[aSlot];
        const bPos = currentPos[bSlot];
        const toRim = norm(sub(rim, bPos));
        const ySign = bPos[1] >= 0 ? 1 : -1;

        const ghostPos = clampCourt(add(bPos, add(scaleV(toRim, 0.9), [0, -ySign * 1.1])), court);
        const popBias = Number(prim.pop_bias ?? 0.55);
        const popTarget = popBias >= 0.5
          ? clampCourt([rim[0] - 7.1, -ySign * 3.1], court)
          : clampCourt(add(rim, [-1.9, -ySign * 0.8]), court);

        const ghostCurve = makeThroughCurve(aPos, ghostPos, popTarget, 0.92);
        paths.push({
          kind: 'move',
          curve: ghostCurve,
          slot: aSlot,
          color,
          label: popBias >= 0.5 ? `幽灵外弹 ${Math.round(popBias * 100)}%` : '幽灵顺下',
        });
        symbols.push({ kind: 'ghost_screen', pos: ghostPos, dir: toRim, color });

        const bEnd = clampCourt(add(bPos, add(scaleV(toRim, 2.7), [0, ySign * 1.0])), court);
        const bCurve = makeArcCurve(bPos, bEnd, ySign * 0.65);
        paths.push({ kind: 'dribble', curve: bCurve, slot: bSlot, color, label: '趁机突破' });

        animations.push({ slot: aSlot, curve: ghostCurve, startT: 0.0, endT: 0.95 });
        animations.push({ slot: bSlot, curve: bCurve, startT: 0.25, endT: 1.0 });
        ballSegments.push({ kind: 'carry', slot: bSlot, startT: 0.0, endT: 1.0 });

        currentPos[aSlot] = popTarget;
        currentPos[bSlot] = bEnd;
        ballSlot = bSlot;
      } else if (prim.kind === 'post_seal') {
        const aSlot = roleToSlot.get(prim.actor);
        const tSlot = roleToSlot.get(prim.target);
        if (aSlot === undefined || tSlot === undefined) continue;
        const aPos = currentPos[aSlot];
        const tPos = currentPos[tSlot];
        const ySign = aPos[1] >= 0 ? 1 : -1;

        // High-post elbow vs low-post block depending on starting distance
        const distRim = len(sub(rim, aPos));
        const sealTarget = distRim > 5.5
          ? clampCourt([rim[0] - 4.7, ySign * 2.1], court)
          : clampCourt([rim[0] - 2.7, ySign * 2.4], court);

        const sealCurve = makeArcCurve(aPos, sealTarget, -ySign * 0.55);
        paths.push({ kind: 'move', curve: sealCurve, slot: aSlot, color, label: '卡位要球' });
        symbols.push({ kind: 'seal', pos: sealTarget, dir: norm(sub(rim, sealTarget)), color });

        const passCurve = makeArcCurve(tPos, sealTarget, ySign * 0.35);
        paths.push({ kind: 'pass', curve: passCurve, color, label: '喂球策应' });

        animations.push({ slot: aSlot, curve: sealCurve, startT: 0.0, endT: 0.55 });
        ballSegments.push({ kind: 'carry', slot: tSlot, startT: 0.0, endT: 0.55 });
        ballSegments.push({ kind: 'pass', curve: passCurve, startT: 0.55, endT: 0.92 });

        currentPos[aSlot] = sealTarget;
        ballSlot = aSlot;
      } else if (prim.kind === 'inbound_clear') {
        const iSlot = roleToSlot.get(prim.inbounder);
        const pSlot = roleToSlot.get(prim.primary_receiver);
        const sSlot = roleToSlot.get(prim.safety_receiver);
        if (iSlot === undefined || pSlot === undefined) continue;
        const iPos = currentPos[iSlot];
        const pPos = currentPos[pSlot];
        const isPressBreak = (action.action_id || '').includes('press');

        const pFeint = clampCourt(add(pPos, [isPressBreak ? 1.8 : -1.4, pPos[1] >= 0 ? -1.4 : 1.4]), court, isPressBreak);
        const pCatch = isPressBreak
          ? clampCourt([iPos[0] + 5.2, 0.8], court, true)
          : clampCourt([rim[0] - 5.4, pPos[1] >= 0 ? 3.2 : -3.2], court);

        const vCut = makeThroughCurve(pPos, pFeint, pCatch, 0.9);
        paths.push({ kind: 'move', curve: vCut, slot: pSlot, color, label: 'V字反跑接应' });

        const inPass = makeArcCurve(iPos, pCatch, 0.45);
        paths.push({ kind: 'pass', curve: inPass, color, label: '发球连线' });

        animations.push({ slot: pSlot, curve: vCut, startT: 0.0, endT: 0.65 });
        ballSegments.push({ kind: 'carry', slot: iSlot, startT: 0.0, endT: 0.55 });
        ballSegments.push({ kind: 'pass', curve: inPass, startT: 0.55, endT: 0.95 });

        if (sSlot !== undefined) {
          const sPos = currentPos[sSlot];
          const sCatch = isPressBreak
            ? clampCourt([iPos[0] + 6.8, -2.8], court, true)
            : clampCourt([rim[0] - 6.8, -1.8], court);
          const sCurve = makeArcCurve(sPos, sCatch, -0.65);
          paths.push({ kind: 'alt', curve: sCurve, color, label: '保险接应' });
          animations.push({ slot: sSlot, curve: sCurve, startT: 0.08, endT: 0.72 });
          currentPos[sSlot] = sCatch;
        }

        currentPos[pSlot] = pCatch;
        ballSlot = pSlot;
      }
    }

    compiledSteps.push({
      stepIndex: sIdx,
      color,
      advanceOn: step.advance_on,
      primitives: step.primitives ?? [],
      paths,
      symbols,
      startPos: stepStartPos,
      endPos: currentPos.map((p) => [...p]),
      ballStart: stepBallStart,
      ballEnd: ballSlot,
      animations,
      ballSegments,
    });
  }

  return {
    action,
    spacing,
    anchors,
    slotRoles,
    startPositions,
    initialBallSlot,
    steps: compiledSteps,
    preferFullCourt: (action?.action_id || '').includes('press'),
  };
}

// ---- Canvas Drawing Helpers ----

function sampleCurvePoints(curve, segments = 32) {
  const pts = [];
  for (let i = 0; i <= segments; i++) {
    pts.push(evalCubic(curve, i / segments));
  }
  return pts;
}

function drawArrowHead(ctx, tipPx, dirPx, size, color) {
  const angle = Math.atan2(dirPx[1], dirPx[0]);
  ctx.save();
  ctx.translate(tipPx[0], tipPx[1]);
  ctx.rotate(angle);
  ctx.fillStyle = color;
  ctx.beginPath();
  ctx.moveTo(0, 0);
  ctx.lineTo(-size, -size * 0.56);
  ctx.lineTo(-size * 0.78, 0);
  ctx.lineTo(-size, size * 0.56);
  ctx.closePath();
  ctx.fill();
  ctx.restore();
}

function drawWavyPath(ctx, ptsPx, dpr) {
  if (ptsPx.length < 2) return;
  const amp = 2.6 * dpr;
  const freq = 0.28 / dpr;
  let dist = 0;
  ctx.beginPath();
  ctx.moveTo(ptsPx[0][0], ptsPx[0][1]);
  for (let i = 1; i < ptsPx.length; i++) {
    const dx = ptsPx[i][0] - ptsPx[i - 1][0];
    const dy = ptsPx[i][1] - ptsPx[i - 1][1];
    const segLen = Math.hypot(dx, dy);
    if (segLen < 0.01) continue;
    const nx = -dy / segLen;
    const ny = dx / segLen;
    const steps = Math.max(1, Math.ceil(segLen / (3 * dpr)));
    for (let s = 1; s <= steps; s++) {
      const f = s / steps;
      const d = dist + segLen * f;
      const taper = i >= ptsPx.length - 3 ? Math.max(0, (ptsPx.length - 1 - i) / 3) : 1;
      const wave = Math.sin(d * freq) * amp * taper;
      const x = ptsPx[i - 1][0] + dx * f + nx * wave;
      const y = ptsPx[i - 1][1] + dy * f + ny * wave;
      ctx.lineTo(x, y);
    }
    dist += segLen;
  }
  ctx.stroke();
}

function drawPillLabel(ctx, px, py, text, color, dpr, placedRects = null) {
  ctx.save();
  ctx.font = `700 ${Math.round(10.5 * dpr)}px -apple-system, BlinkMacSystemFont, "PingFang SC", sans-serif`;
  const m = ctx.measureText(text);
  const padX = 5 * dpr;
  const h = 16 * dpr;
  const w = m.width + padX * 2;
  let drawY = py;
  if (placedRects) {
    const overlaps = (cy) => placedRects.some((r) =>
      Math.abs(px - r.cx) < (w + r.w) / 2 + 4 * dpr &&
      Math.abs(cy - r.cy) < (h + r.h) / 2 + 3 * dpr
    );
    const offsets = [0, -19, 19, -38, 38, -57, 57];
    for (const off of offsets) {
      if (!overlaps(py + off * dpr)) {
        drawY = py + off * dpr;
        break;
      }
    }
    placedRects.push({ cx: px, cy: drawY, w, h });
  }
  ctx.fillStyle = 'rgba(11, 14, 20, 0.88)';
  ctx.strokeStyle = color;
  ctx.lineWidth = 1.1 * dpr;
  ctx.beginPath();
  ctx.roundRect(px - w / 2, drawY - h / 2, w, h, 4 * dpr);
  ctx.fill();
  ctx.stroke();
  ctx.fillStyle = '#f8fafc';
  ctx.textAlign = 'center';
  ctx.textBaseline = 'middle';
  ctx.fillText(text, px, drawY + 0.5 * dpr);
  ctx.restore();
}

export class PlaybookBoardRenderer {
  constructor(canvas) {
    this.canvas = canvas;
    this.ctx = canvas.getContext('2d');
    this.ruleId = 'nba';
    this.court = courtGeometry('nba');
    this.diagram = null;
    this.stepFilter = 'all'; // 'all' | 0 | 1 | ...
    this.halfCourt = true;
    this.animating = false;
    this.animTime = 0; // seconds
    this.animRaf = null;
    this.lastRafMs = 0;
  }

  setRule(ruleId) {
    this.ruleId = ruleId || 'nba';
    this.court = courtGeometry(this.ruleId);
  }

  setDiagram(action, spacing, { autoView = true } = {}) {
    this.diagram = action && spacing ? buildPlaybookDiagram(action, spacing, this.court) : null;
    if (autoView && this.diagram) {
      this.halfCourt = !this.diagram.preferFullCourt;
    }
    this.animTime = 0;
    this.render();
  }

  setStepFilter(stepFilter) {
    this.stepFilter = stepFilter;
    this.animTime = 0;
    this.render();
  }

  setHalfCourt(halfCourt) {
    this.halfCourt = Boolean(halfCourt);
    this.render();
  }

  setAnimating(enabled, onTick = null) {
    this.animating = Boolean(enabled);
    if (this.animRaf) {
      cancelAnimationFrame(this.animRaf);
      this.animRaf = null;
    }
    if (!this.animating) {
      this.animTime = 0;
      this.render();
      return;
    }
    this.lastRafMs = performance.now();
    const loop = (now) => {
      if (!this.animating) return;
      const dt = Math.min(0.06, (now - this.lastRafMs) / 1000);
      this.lastRafMs = now;
      this.animTime += dt;
      this.render();
      if (onTick) onTick(this.getAnimationState());
      this.animRaf = requestAnimationFrame(loop);
    };
    this.animRaf = requestAnimationFrame(loop);
  }

  getAnimationState() {
    if (!this.diagram || !this.diagram.steps.length) return { stepIndex: 0, progress: 0 };
    const stepDur = 2.4;
    const pauseDur = 0.65;
    const unit = stepDur + pauseDur;
    if (this.stepFilter !== 'all') {
      const t = (this.animTime % unit) / stepDur;
      return { stepIndex: Number(this.stepFilter), progress: clamp(t, 0, 1) };
    }
    const total = this.diagram.steps.length * unit;
    const local = this.animTime % total;
    const stepIndex = Math.min(this.diagram.steps.length - 1, Math.floor(local / unit));
    const progress = clamp((local - stepIndex * unit) / stepDur, 0, 1);
    return { stepIndex, progress };
  }

  render() {
    if (!this.canvas) return;
    const cssW = this.canvas.clientWidth;
    const cssH = this.canvas.clientHeight;
    if (!cssW || !cssH) return;
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    const w = Math.round(cssW * dpr);
    const h = Math.round(cssH * dpr);
    if (this.canvas.width !== w || this.canvas.height !== h) {
      this.canvas.width = w;
      this.canvas.height = h;
    }

    const ctx = this.ctx;
    const { length, width, apronX, apronY } = this.court;

    // Camera framing: half-court zoomed vs full-court
    let scale;
    let ox;
    let oy;
    const viewMinX = -2.2;
    const viewMaxX = length / 2 + apronX;
    if (this.halfCourt) {
      const viewW = viewMaxX - viewMinX;
      const viewH = width + apronY * 2;
      scale = Math.min(w / viewW, h / viewH);
      ox = w / 2 - ((viewMinX + viewMaxX) / 2) * scale;
      oy = h / 2;
    } else {
      scale = Math.min(w / (length + apronX * 2), h / (width + apronY * 2));
      ox = w / 2;
      oy = h / 2;
    }
    const toPx = (xm, ym) => [ox + xm * scale, oy - ym * scale];

    ctx.clearRect(0, 0, w, h);
    ctx.fillStyle = '#0b0e14';
    ctx.fillRect(0, 0, w, h);
    if (this.halfCourt) {
      const [clipX0, clipY0] = toPx(viewMinX, width / 2 + apronY);
      const [clipX1, clipY1] = toPx(viewMaxX, -(width / 2 + apronY));
      ctx.save();
      ctx.beginPath();
      ctx.roundRect(clipX0, clipY0, clipX1 - clipX0, clipY1 - clipY0, 8 * dpr);
      ctx.clip();
      drawCourt(ctx, this.court, ox, oy, scale);
      ctx.restore();
    } else {
      drawCourt(ctx, this.court, ox, oy, scale);
    }

    if (!this.diagram) return;

    const anim = this.animating ? this.getAnimationState() : null;
    const visibleSteps = this.stepFilter === 'all'
      ? this.diagram.steps
      : this.diagram.steps.filter((s) => s.stepIndex === Number(this.stepFilter));

    // 1. Draw subtle spacing float zones for initial anchors
    for (const a of this.diagram.anchors) {
      const [ax, ay] = toPx(a.pos[0], a.pos[1]);
      ctx.save();
      ctx.strokeStyle = 'rgba(248, 250, 252, 0.14)';
      ctx.setLineDash([3 * dpr, 4 * dpr]);
      ctx.lineWidth = 1 * dpr;
      ctx.beginPath();
      ctx.arc(ax, ay, a.floatRadius * scale, 0, Math.PI * 2);
      ctx.stroke();
      ctx.restore();
    }

    // 2. Draw tactical paths & symbols per visible step
    const pendingLabels = [];
    for (const step of visibleSteps) {
      const isDimmed = anim && anim.stepIndex !== step.stepIndex;
      const baseAlpha = isDimmed ? 0.28 : 0.96;

      for (const path of step.paths) {
        const pts = sampleCurvePoints(path.curve, 32).map(([x, y]) => toPx(x, y));
        const endPt = pts[pts.length - 1];
        const prevPt = pts[pts.length - 2];
        const dirPx = norm([endPt[0] - prevPt[0], endPt[1] - prevPt[1]]);

        ctx.save();
        ctx.globalAlpha = path.kind === 'alt' ? baseAlpha * 0.65 : baseAlpha;
        ctx.lineCap = 'round';
        ctx.lineJoin = 'round';

        if (path.kind === 'dribble') {
          ctx.strokeStyle = path.color;
          ctx.lineWidth = 2.6 * dpr;
          drawWavyPath(ctx, pts, dpr);
          drawArrowHead(ctx, endPt, dirPx, 9.5 * dpr, path.color);
        } else if (path.kind === 'pass') {
          ctx.strokeStyle = '#f8fafc';
          ctx.lineWidth = 2.2 * dpr;
          ctx.setLineDash([7 * dpr, 5 * dpr]);
          ctx.beginPath();
          pts.forEach(([x, y], i) => (i === 0 ? ctx.moveTo(x, y) : ctx.lineTo(x, y)));
          ctx.stroke();
          ctx.setLineDash([]);
          drawArrowHead(ctx, endPt, dirPx, 9 * dpr, '#f8fafc');
        } else if (path.kind === 'alt') {
          ctx.strokeStyle = path.color;
          ctx.lineWidth = 2.0 * dpr;
          ctx.setLineDash([5 * dpr, 5 * dpr]);
          ctx.beginPath();
          pts.forEach(([x, y], i) => (i === 0 ? ctx.moveTo(x, y) : ctx.lineTo(x, y)));
          ctx.stroke();
          ctx.setLineDash([]);
          drawArrowHead(ctx, endPt, dirPx, 8 * dpr, path.color);
        } else {
          // solid curved cut / screen approach / roll
          ctx.strokeStyle = path.color;
          ctx.lineWidth = 2.8 * dpr;
          ctx.beginPath();
          pts.forEach(([x, y], i) => (i === 0 ? ctx.moveTo(x, y) : ctx.lineTo(x, y)));
          ctx.stroke();
          drawArrowHead(ctx, endPt, dirPx, 9.5 * dpr, path.color);
        }

        // Queue midpoint label pill to draw on top with collision avoidance
        if (path.label && !isDimmed) {
          const midPt = pts[Math.floor(pts.length * 0.54)];
          pendingLabels.push({
            px: midPt[0],
            py: midPt[1] - 10 * dpr,
            text: path.label,
            color: path.kind === 'pass' ? '#cbd5e1' : path.color,
          });
        }
        ctx.restore();
      }

      // Symbols: screen T-bar, ghost screen, DHO ring, post seal arc
      for (const sym of step.symbols) {
        const [sx, sy] = toPx(sym.pos[0], sym.pos[1]);
        // World dir -> canvas dir (flip y)
        const dCanvas = norm([sym.dir[0], -sym.dir[1]]);
        const pCanvas = perp(dCanvas);

        ctx.save();
        ctx.globalAlpha = baseAlpha;
        if (sym.kind === 'screen' || sym.kind === 'ghost_screen') {
          const barHalf = 11.5 * dpr;
          ctx.strokeStyle = sym.color;
          ctx.lineWidth = 4.2 * dpr;
          ctx.lineCap = 'round';
          if (sym.kind === 'ghost_screen') ctx.setLineDash([4 * dpr, 4 * dpr]);
          ctx.beginPath();
          ctx.moveTo(sx - pCanvas[0] * barHalf, sy - pCanvas[1] * barHalf);
          ctx.lineTo(sx + pCanvas[0] * barHalf, sy + pCanvas[1] * barHalf);
          ctx.stroke();
          // Stem of T-bar
          ctx.lineWidth = 2.4 * dpr;
          ctx.beginPath();
          ctx.moveTo(sx, sy);
          ctx.lineTo(sx - dCanvas[0] * 9 * dpr, sy - dCanvas[1] * 9 * dpr);
          ctx.stroke();
          ctx.setLineDash([]);
        } else if (sym.kind === 'dho') {
          ctx.strokeStyle = sym.color;
          ctx.lineWidth = 2.2 * dpr;
          ctx.beginPath();
          ctx.arc(sx, sy, 10 * dpr, 0, Math.PI * 2);
          ctx.stroke();
          ctx.beginPath();
          ctx.arc(sx, sy, 5.5 * dpr, 0, Math.PI * 2);
          ctx.stroke();
        } else if (sym.kind === 'seal') {
          const ang = Math.atan2(dCanvas[1], dCanvas[0]);
          ctx.strokeStyle = sym.color;
          ctx.lineWidth = 3.2 * dpr;
          ctx.lineCap = 'round';
          ctx.beginPath();
          ctx.arc(sx, sy, 12 * dpr, ang - 0.95, ang + 0.95);
          ctx.stroke();
        }
        ctx.restore();
      }
    }

    // 3. Determine player & ball positions (static start vs live animation)
    let playerPositions;
    let ballPos;
    let ballHolderSlot = this.diagram.initialBallSlot;

    if (anim && this.diagram.steps[anim.stepIndex]) {
      const step = this.diagram.steps[anim.stepIndex];
      playerPositions = step.startPos.map((p) => [...p]);
      for (const seg of step.animations) {
        if (anim.progress >= seg.startT) {
          const localT = clamp((anim.progress - seg.startT) / Math.max(0.01, seg.endT - seg.startT), 0, 1);
          // Smoothstep easing
          const ease = localT * localT * (3 - 2 * localT);
          playerPositions[seg.slot] = evalCubic(seg.curve, ease);
        }
      }
      ballHolderSlot = step.ballStart;
      ballPos = playerPositions[ballHolderSlot];
      for (const bSeg of step.ballSegments) {
        if (anim.progress >= bSeg.startT && anim.progress <= bSeg.endT) {
          if (bSeg.kind === 'carry') {
            ballHolderSlot = bSeg.slot;
            ballPos = playerPositions[bSeg.slot];
          } else if (bSeg.kind === 'pass') {
            const localT = clamp((anim.progress - bSeg.startT) / Math.max(0.01, bSeg.endT - bSeg.startT), 0, 1);
            ballPos = evalCubic(bSeg.curve, localT);
            ballHolderSlot = -1;
          }
        }
      }
    } else if (this.stepFilter !== 'all' && this.diagram.steps[Number(this.stepFilter)]) {
      const step = this.diagram.steps[Number(this.stepFilter)];
      playerPositions = step.startPos;
      ballHolderSlot = step.ballStart;
      ballPos = playerPositions[ballHolderSlot];
    } else {
      playerPositions = this.diagram.startPositions;
      ballHolderSlot = this.diagram.initialBallSlot;
      ballPos = playerPositions[ballHolderSlot];
    }

    // 4. Draw 5 offensive player markers
    const radius = Math.max(12 * dpr, Math.min(18 * dpr, 0.56 * scale));
    for (let i = 0; i < playerPositions.length; i++) {
      const [px, py] = toPx(playerPositions[i][0], playerPositions[i][1]);
      const role = this.diagram.slotRoles[i];
      const hasBall = i === ballHolderSlot;

      ctx.save();
      // Drop shadow
      ctx.fillStyle = 'rgba(0, 0, 0, 0.45)';
      ctx.beginPath();
      ctx.arc(px, py + 2 * dpr, radius, 0, Math.PI * 2);
      ctx.fill();

      // Ball holder outer ring
      if (hasBall) {
        ctx.strokeStyle = '#fb923c';
        ctx.lineWidth = 2.6 * dpr;
        ctx.beginPath();
        ctx.arc(px, py, radius + 4 * dpr, 0, Math.PI * 2);
        ctx.stroke();
      }

      // Main jersey disc
      ctx.fillStyle = hasBall ? '#1d4ed8' : '#1e293b';
      ctx.strokeStyle = hasBall ? '#93c5fd' : '#e2e8f0';
      ctx.lineWidth = 2.2 * dpr;
      ctx.beginPath();
      ctx.arc(px, py, radius, 0, Math.PI * 2);
      ctx.fill();
      ctx.stroke();

      // Slot number 1..5
      ctx.fillStyle = '#ffffff';
      ctx.font = `800 ${Math.round(radius * 0.92)}px -apple-system, BlinkMacSystemFont, sans-serif`;
      ctx.textAlign = 'center';
      ctx.textBaseline = 'middle';
      ctx.fillText(String(i + 1), px, py + 0.5 * dpr);

      // Role tag below disc
      const roleShort = ROLE_SHORT_ZH[role] || role;
      ctx.font = `700 ${Math.round(10 * dpr)}px -apple-system, BlinkMacSystemFont, "PingFang SC", sans-serif`;
      const tw = ctx.measureText(roleShort).width + 8 * dpr;
      const th = 14 * dpr;
      const ty = py + radius + 9 * dpr;
      ctx.fillStyle = 'rgba(15, 23, 42, 0.9)';
      ctx.beginPath();
      ctx.roundRect(px - tw / 2, ty - th / 2, tw, th, 4 * dpr);
      ctx.fill();
      ctx.fillStyle = '#e2e8f0';
      ctx.fillText(roleShort, px, ty + 0.5 * dpr);
      ctx.restore();
    }

    // 5. Draw basketball
    if (ballPos) {
      const [bx, by] = toPx(ballPos[0], ballPos[1]);
      const off = ballHolderSlot >= 0 ? radius * 0.88 : 0;
      const drawX = bx + off;
      const drawY = by - off * 0.55;
      const br = 6.2 * dpr;
      ctx.save();
      ctx.fillStyle = '#f97316';
      ctx.strokeStyle = '#431407';
      ctx.lineWidth = 1.4 * dpr;
      ctx.beginPath();
      ctx.arc(drawX, drawY, br, 0, Math.PI * 2);
      ctx.fill();
      ctx.stroke();
      ctx.restore();
    }

    // 5b. Draw de-overlapped path labels on top
    const placedRects = playerPositions.map((p) => {
      const [px, py] = toPx(p[0], p[1]);
      return { cx: px, cy: py + 6 * dpr, w: radius * 2.4, h: radius * 2.8 };
    });
    for (const lbl of pendingLabels) {
      drawPillLabel(ctx, lbl.px, lbl.py, lbl.text, lbl.color, dpr, placedRects);
    }

    // 6. Step legend badge aligned inside top-left of court apron
    ctx.save();
    const [apronL, apronT] = this.halfCourt
      ? toPx(viewMinX, width / 2 + apronY)
      : toPx(-(length / 2 + apronX), width / 2 + apronY);
    let lx = Math.max(12 * dpr, apronL + 12 * dpr);
    const ly = Math.max(16 * dpr, apronT + 16 * dpr);
    ctx.font = `700 ${Math.round(10.5 * dpr)}px -apple-system, BlinkMacSystemFont, "PingFang SC", sans-serif`;
    for (const s of this.diagram.steps) {
      const tag = `第${s.stepIndex + 1}步`;
      const active = this.stepFilter === 'all' || Number(this.stepFilter) === s.stepIndex;
      const tw = ctx.measureText(tag).width + 18 * dpr;
      ctx.globalAlpha = active ? 0.95 : 0.35;
      ctx.fillStyle = 'rgba(11, 14, 20, 0.85)';
      ctx.strokeStyle = s.color;
      ctx.lineWidth = 1.3 * dpr;
      ctx.beginPath();
      ctx.roundRect(lx, ly - 9 * dpr, tw, 18 * dpr, 9 * dpr);
      ctx.fill();
      ctx.stroke();
      ctx.fillStyle = s.color;
      ctx.beginPath();
      ctx.arc(lx + 8 * dpr, ly, 3.2 * dpr, 0, Math.PI * 2);
      ctx.fill();
      ctx.fillStyle = '#f8fafc';
      ctx.textAlign = 'left';
      ctx.textBaseline = 'middle';
      ctx.fillText(tag, lx + 14 * dpr, ly + 0.5 * dpr);
      lx += tw + 8 * dpr;
    }
    ctx.restore();
  }
}
