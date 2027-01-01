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

function clampOutsideRim(pt, rim, minDist = 1.18) {
  const v = sub(pt, rim);
  const d = len(v);
  if (d >= minDist) return pt;
  const dir = d > 1e-4 ? scaleV(v, 1 / d) : [-1, 0];
  return add(rim, scaleV(dir, minDist));
}

const ROLE_POS_RANK = {
  primary_creator: 1.0,
  secondary_handler: 2.0,
  movement_shooter: 2.6,
  shooter: 3.2,
  hub_big: 4.5,
  rim_runner: 5.0,
};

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

function makeArcCurve(p0, p3, bendMeters) {
  const d = sub(p3, p0);
  const n = perp(norm(d));
  const c1 = add(lerpPt(p0, p3, 0.33), scaleV(n, bendMeters));
  const c2 = add(lerpPt(p0, p3, 0.67), scaleV(n, bendMeters));
  return { p0, c1, c2, p3 };
}

function makeThroughCurve(p0, via, p3, tightness = 0.88) {
  const c1 = lerpPt(p0, via, tightness);
  const c2 = lerpPt(p3, via, tightness);
  return { p0, c1, c2, p3 };
}

/**
 * Exact polar-to-court anchor formula matching Rust `floor_spacing.rs`.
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

export function recommendSpacingForAction(action, spacings) {
  if (!Array.isArray(spacings) || !spacings.length) return null;
  if (!action) return spacings[0];
  const aid = action.action_id || '';
  const needed = collectActionRoles(action);
  const isPress = aid.includes('press');
  const isZone = aid.includes('zone');
  const isHorns = aid.includes('horns');
  const isBlob = aid.includes('blob');
  const hasPost = (action.steps ?? []).some((s) => (s.primitives ?? []).some((p) => p.kind === 'post_seal'));
  let best = spacings[0];
  let bestScore = -Infinity;
  for (const sp of spacings) {
    const sid = sp.spacing_id || '';
    const spRoles = new Set((sp.anchors ?? []).map((a) => a.role));
    let score = 0;
    for (const r of needed) {
      if (spRoles.has(r)) score += 3;
    }
    if (isZone && sid.includes('zone')) score += 14;
    if (!isZone && sid.includes('zone')) score -= 6;
    if (isPress && sid.includes('press')) score += 14;
    if (!isPress && sid.includes('press')) score -= 10;
    if (isHorns && sid === 'horns') score += 10;
    if (isBlob && (sid === 'four_out_dunker' || sid === 'five_out')) score += 4;
    const hasElbow = (sp.anchors ?? []).some((a) => a.dist_rim_m >= 4.2 && a.dist_rim_m <= 5.6);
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

  for (const role of needed) {
    const idx = anchors.findIndex((a, i) => !usedSlots.has(i) && a.role === role);
    if (idx !== -1) {
      roleToSlot.set(role, idx);
      usedSlots.add(idx);
    }
  }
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

export const BRANCH_LABELS_ZH = {
  defense_switch: '换防反制',
  defense_drop: '沉退反制',
  defense_blitz: '夹击反制',
  defense_zone: '破联防',
  denied_or_stall: '受阻转移',
};

/**
 * Enumerate all root-to-terminal execution paths of an Action Graph (DAG).
 * Path 0 is always the default main line; subsequent paths correspond to
 * defensive-read counter branches configured in `step.branches`.
 */
export function enumerateActionBranches(action) {
  const steps = action?.steps ?? [];
  if (!steps.length) return [];

  const followDefault = (startIdx) => {
    const out = [];
    const seen = new Set();
    let cur = startIdx;
    while (cur !== null && cur !== undefined && cur >= 0 && cur < steps.length && !seen.has(cur)) {
      seen.add(cur);
      out.push(cur);
      const st = steps[cur];
      if (st.terminal) break;
      if (st.default_next !== undefined) {
        cur = st.default_next;
      } else {
        cur = cur + 1 < steps.length ? cur + 1 : null;
      }
    }
    return out;
  };

  const mainIndices = followDefault(0);
  const paths = [{
    id: 'main',
    label: '主线',
    when: null,
    branchFromStep: null,
    stepIndices: mainIndices,
  }];

  // Collect every counter branch originating along the main line
  for (let i = 0; i < mainIndices.length; i++) {
    const rawIdx = mainIndices[i];
    const st = steps[rawIdx];
    const prefix = mainIndices.slice(0, i + 1);
    for (const br of st.branches ?? []) {
      if (br.next_step === null || br.next_step === undefined || br.next_step >= steps.length) continue;
      const tail = followDefault(br.next_step);
      paths.push({
        id: `b_${rawIdx}_${br.when}`,
        label: BRANCH_LABELS_ZH[br.when] || br.when,
        when: br.when,
        branchFromStep: i,
        stepIndices: [...prefix, ...tail],
      });
    }
  }
  return paths;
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
 * Compute authentic schematic defensive shell positions (Man-to-Man or 2-3 Zone)
 * directly from the current 5 offensive positions and ball location.
 */
function computeDefenders(offPositions, ballSlot, court, defenseMode, explicitBallPos = null) {
  if (defenseMode === 'off' || !offPositions.length) return [];
  const rim = [court.length / 2 - court.rim, 0];
  const ballPos = explicitBallPos ?? offPositions[ballSlot] ?? [rim[0] - 7.0, 0];
  if (defenseMode === 'zone') {
    // Classic 2-3 zone shell shifting subtly toward live ball side
    const shiftY = clamp(ballPos[1] * 0.14, -0.85, 0.85);
    return [
      { id: 'X1', pos: [rim[0] - 5.4, 2.2 + shiftY * 0.6] },
      { id: 'X2', pos: [rim[0] - 5.4, -2.2 + shiftY * 0.6] },
      { id: 'X3', pos: [rim[0] - 2.6, 4.1 + shiftY * 0.4] },
      { id: 'X4', pos: [rim[0] - 2.6, -4.1 + shiftY * 0.4] },
      { id: 'X5', pos: [rim[0] - 1.9, shiftY * 0.5] },
    ];
  }
  // Man-to-man shell defense: on-ball tight, one-pass-away gap, weak-side sunk to help line
  const ballSide = ballPos[1] >= 0 ? 1 : -1;
  return offPositions.map((op, i) => {
    const toRim = norm(sub(rim, op));
    const distRim = len(sub(rim, op));
    if (i === ballSlot) {
      return { id: `X${i + 1}`, pos: clampCourt(add(op, scaleV(toRim, 1.15)), court) };
    }
    const sameSide = (op[1] * ballSide) >= -0.5;
    if (distRim < 4.5) {
      // Interior / post matchup: front/three-quarter between man and rim
      return { id: `X${i + 1}`, pos: clampCourt(add(op, scaleV(toRim, 0.95)), court) };
    }
    if (sameSide) {
      // Strong-side one-pass away: sag 1.6m toward rim + slight gap toward ball
      const toBall = norm(sub(ballPos, op));
      const p = add(op, add(scaleV(toRim, 1.55), scaleV(toBall, 0.45)));
      return { id: `X${i + 1}`, pos: clampCourt(p, court) };
    }
    // Weak-side help defense: sink toward the midline/nail
    const helpPt = lerpPt(op, [rim[0] - 2.4, 0], 0.34);
    return { id: `X${i + 1}`, pos: clampCourt(helpPt, court) };
  });
}

/**
 * Compile an Action + Spacing config into a rich multi-step tactical diagram:
 * - Primary curved Bezier routes, screen T-bars, DHO rings, post seals, pass arcs
 * - Config-driven weak-side spacing reactions (drift_gain / lift_gain / fill_behind_gain)
 * - Target finish/catch pockets & step-by-step animation tracks
 */
export function buildPlaybookDiagram(action, spacing, court, selectedPathIndices = null) {
  const rim = [court.length / 2 - court.rim, 0];
  // Sort anchors into canonical basketball jersey order (1=PG, 2=SG, 3=SF, 4=PF, 5=C)
  const anchors = computeSpacingAnchors(spacing, court).sort((a, b) => {
    const ra = ROLE_POS_RANK[a.role] ?? 3.5;
    const rb = ROLE_POS_RANK[b.role] ?? 3.5;
    if (ra !== rb) return ra - rb;
    return len(sub(rim, b.pos)) - len(sub(rim, a.pos));
  });
  const roleToSlot = bindRolesToSlots(anchors, action);
  const driftGain = Number(spacing?.drift_gain ?? 0.65);
  const liftGain = Number(spacing?.lift_gain ?? 0.45);
  const fillGain = Number(spacing?.fill_behind_gain ?? 0.55);

  const currentPos = anchors.map((a) => [...a.pos]);
  const slotRoles = anchors.map((a) => a.role);
  for (const [role, slot] of roleToSlot.entries()) {
    slotRoles[slot] = role;
  }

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

  const activePathIndices = Array.isArray(selectedPathIndices) && selectedPathIndices.length
    ? selectedPathIndices.filter((idx) => idx >= 0 && idx < (action?.steps?.length ?? 0))
    : (enumerateActionBranches(action)[0]?.stepIndices ?? (action?.steps ?? []).map((_, i) => i));

  for (let pIdx = 0; pIdx < activePathIndices.length; pIdx++) {
    const rawStepIdx = activePathIndices[pIdx];
    const sIdx = pIdx;
    const step = action.steps[rawStepIdx];
    const color = STEP_COLORS[sIdx % STEP_COLORS.length];
    const paths = [];
    const symbols = [];
    const pockets = []; // { pos, color, radiusM }
    const stepStartPos = currentPos.map((p) => [...p]);
    const stepBallStart = ballSlot;
    const animations = [];
    const ballSegments = [];
    const activeSlots = new Set();
    let driveTarget = null;

    for (const prim of step.primitives ?? []) {
      if (prim.kind === 'ball_screen') {
        const hSlot = roleToSlot.get(prim.handler);
        const sSlot = roleToSlot.get(prim.screener);
        if (hSlot === undefined || sSlot === undefined) continue;
        activeSlots.add(hSlot);
        activeSlots.add(sSlot);
        const hPos = currentPos[hSlot];
        const sPos = currentPos[sSlot];
        let carryStart = 0.0;
        if (ballSlot !== hSlot) {
          const entryPass = makeArcCurve(currentPos[ballSlot], hPos, 0.35);
          paths.push({ kind: 'pass', curve: entryPass, color });
          ballSegments.push({ kind: 'pass', curve: entryPass, startT: 0.0, endT: 0.22, toSlot: hSlot });
          carryStart = 0.22;
        }
        ballSlot = hSlot;

        const toRim = norm(sub(rim, hPos));
        const rightPerp = perp(toRim);
        const ySign = hPos[1] >= 0 ? 1 : -1;
        let sideSign = -ySign;
        if (prim.side === 'toward_baseline') sideSign = ySign;
        else if (prim.side === 'rejectable') sideSign = -ySign * 0.72;

        const angleBias = Number(prim.angle_bias_rad ?? 0);
        const screenOffset = add(scaleV(toRim, 1.15), scaleV(rightPerp, sideSign * 1.25));
        const screenPos = clampOutsideRim(clampCourt(add(hPos, screenOffset), court), rim, 2.2);
        const screenNormal = norm([
          toRim[0] * Math.cos(angleBias) - toRim[1] * Math.sin(angleBias),
          toRim[0] * Math.sin(angleBias) + toRim[1] * Math.cos(angleBias),
        ]);

        const scrApproach = makeArcCurve(sPos, screenPos, sideSign * 0.75);
        paths.push({ kind: 'move', curve: scrApproach, slot: sSlot, color, shortTag: '掩护' });
        symbols.push({ kind: 'screen', pos: screenPos, dir: screenNormal, color });

        const rubCorner = clampOutsideRim(
          clampCourt(add(screenPos, add(scaleV(toRim, 1.25), scaleV(rightPerp, -sideSign * 1.45))), court),
          rim,
          1.6
        );
        const handlerEnd = clampOutsideRim(
          clampCourt(add(rubCorner, add(scaleV(toRim, 2.25), scaleV(rightPerp, -sideSign * 0.95))), court),
          rim,
          1.35
        );
        const handlerCurve = makeThroughCurve(hPos, rubCorner, handlerEnd, 0.92);
        paths.push({ kind: 'dribble', curve: handlerCurve, slot: hSlot, color, shortTag: '突破' });
        driveTarget = handlerEnd;

        if (prim.side === 'rejectable') {
          const rejVia = clampCourt(add(hPos, add(scaleV(toRim, 1.4), scaleV(rightPerp, sideSign * 1.6))), court);
          const rejEnd = clampCourt(add(rejVia, scaleV(toRim, 2.2)), court);
          paths.push({
            kind: 'alt',
            curve: makeThroughCurve(hPos, rejVia, rejEnd, 0.85),
            color,
            shortTag: '反跑',
          });
        }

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
          shortTag: `顺下 ${Math.round(rollBias * 100)}%`,
        });
        if (popBias >= 0.2) {
          paths.push({
            kind: rollPrimary ? 'alt' : 'move',
            curve: popCurve,
            slot: rollPrimary ? undefined : sSlot,
            color,
            shortTag: `外弹 ${Math.round(popBias * 100)}%`,
          });
        }
        pockets.push({ pos: rollPrimary ? rollTarget : popTarget, color, radiusM: 1.05 });

        animations.push({ slot: sSlot, curve: scrApproach, startT: 0.0, endT: 0.40 });
        animations.push({ slot: hSlot, curve: handlerCurve, startT: 0.34, endT: 0.95 });
        animations.push({ slot: sSlot, curve: rollPrimary ? rollCurve : popCurve, startT: 0.48, endT: 1.0 });
        ballSegments.push({ kind: 'carry', slot: hSlot, startT: carryStart, endT: 1.0 });

        currentPos[hSlot] = handlerEnd;
        currentPos[sSlot] = rollPrimary ? rollTarget : popTarget;
      } else if (prim.kind === 'dho') {
        const hSlot = roleToSlot.get(prim.handler);
        const rSlot = roleToSlot.get(prim.receiver);
        if (hSlot === undefined || rSlot === undefined) continue;
        activeSlots.add(hSlot);
        activeSlots.add(rSlot);
        const hPos = currentPos[hSlot];
        const rPos = currentPos[rSlot];

        const hadEntryPass = ballSlot !== hSlot;
        if (hadEntryPass) {
          const passCurve = makeArcCurve(currentPos[ballSlot], hPos, 0.35);
          paths.push({ kind: 'pass', curve: passCurve, color });
          ballSegments.push({ kind: 'pass', curve: passCurve, startT: 0.0, endT: 0.22, toSlot: hSlot });
        }

        const exchangePos = clampOutsideRim(clampCourt(lerpPt(hPos, rPos, 0.45), court), rim, 2.4);
        const toRim = norm(sub(rim, exchangePos));
        const outSign = exchangePos[1] >= 0 ? 1 : -1;
        const handoffSep = norm(sub(rPos, hPos));
        const hExchange = clampCourt(add(exchangePos, scaleV(handoffSep, -0.48)), court);
        const rExchange = clampCourt(add(exchangePos, scaleV(handoffSep, 0.48)), court);

        const hCurve = makeArcCurve(hPos, hExchange, -outSign * 0.45);
        paths.push({ kind: 'dribble', curve: hCurve, slot: hSlot, color });
        symbols.push({ kind: 'dho', pos: exchangePos, dir: toRim, color });

        const loopApex = clampOutsideRim(clampCourt(add(rExchange, [0.45, outSign * 1.15]), court), rim, 1.8);
        const rEnd = clampOutsideRim(clampCourt(add(exchangePos, add(scaleV(toRim, 2.75), [0, -outSign * 1.15])), court), rim, 1.35);
        const rInCurve = makeArcCurve(rPos, rExchange, outSign * 0.85);
        const rOutCurve = makeThroughCurve(rExchange, loopApex, rEnd, 0.9);
        paths.push({ kind: 'move', curve: rInCurve, slot: rSlot, color });
        paths.push({ kind: 'dribble', curve: rOutCurve, slot: rSlot, color, shortTag: 'DHO 绕切' });
        pockets.push({ pos: rEnd, color, radiusM: 1.05 });
        driveTarget = rEnd;

        if (prim.fake_keep) {
          const fakeEnd = clampCourt(add(exchangePos, add(scaleV(toRim, 2.9), [0, -outSign * 1.6])), court);
          paths.push({
            kind: 'alt',
            curve: makeArcCurve(exchangePos, fakeEnd, -outSign * 0.7),
            color,
            shortTag: '假交真突',
          });
        }

        animations.push({ slot: hSlot, curve: hCurve, startT: 0.12, endT: 0.52 });
        animations.push({ slot: rSlot, curve: rInCurve, startT: 0.08, endT: 0.52 });
        animations.push({ slot: rSlot, curve: rOutCurve, startT: 0.52, endT: 1.0 });
        ballSegments.push({ kind: 'carry', slot: hSlot, startT: hadEntryPass ? 0.22 : 0.0, endT: 0.52 });
        ballSegments.push({ kind: 'carry', slot: rSlot, startT: 0.52, endT: 1.0 });

        currentPos[hSlot] = hExchange;
        currentPos[rSlot] = rEnd;
        ballSlot = rSlot;
      } else if (prim.kind === 'off_ball_screen') {
        let sSlot = roleToSlot.get(prim.screener);
        const bSlot = roleToSlot.get(prim.beneficiary);
        if (sSlot === undefined || bSlot === undefined) continue;
        // If nominal screener currently holds the ball (e.g., Horns double hub_big), use the weak-side matching big!
        if (sSlot === ballSlot) {
          const altBig = slotRoles.findIndex((r, idx) => idx !== ballSlot && idx !== bSlot && r === prim.screener);
          if (altBig !== -1) sSlot = altBig;
        }
        activeSlots.add(sSlot);
        activeSlots.add(bSlot);
        const sPos = currentPos[sSlot];
        const bPos = currentPos[bSlot];
        const style = prim.style || 'pin_down';
        const ySign = bPos[1] >= 0 ? 1 : -1;

        let screenPos;
        let bVia;
        let bEnd;
        let cutTag;

        if (style === 'flare') {
          const toBall = norm(sub(currentPos[ballSlot] ?? rim, bPos));
          screenPos = clampCourt(add(bPos, add(scaleV(toBall, 1.35), [-0.45, -ySign * 0.35])), court);
          bVia = clampCourt(add(screenPos, [-1.15, ySign * 0.95]), court);
          bEnd = clampCourt([rim[0] - 6.6, ySign * clamp(Math.abs(bPos[1]) + 0.9, 3.8, court.width / 2 - 1.15)], court);
          cutTag = '外弹三分';
        } else if (style === 'back_screen') {
          screenPos = clampCourt(add(bPos, [-0.55, -ySign * 0.85]), court);
          bVia = clampCourt(add(screenPos, [1.05, -ySign * 0.65]), court);
          bEnd = clampCourt(add(rim, [-1.55, -ySign * 0.45]), court);
          cutTag = '背切篮下';
        } else if (style === 'cross_screen') {
          screenPos = clampCourt([rim[0] - 3.3, ySign * 0.75], court);
          bVia = clampCourt([rim[0] - 2.1, -ySign * 0.15], court);
          bEnd = clampCourt([rim[0] - 2.1, -ySign * 2.65], court);
          cutTag = '横切要位';
        } else {
          screenPos = clampCourt(add(lerpPt(sPos, bPos, 0.58), [0.35, -ySign * 0.35]), court);
          bVia = clampCourt(add(screenPos, [-0.95, ySign * 0.95]), court);
          bEnd = clampCourt([rim[0] - 6.8, ySign * 2.6], court);
          cutTag = '卷切兜出';
        }

        const scrApproach = makeArcCurve(sPos, screenPos, ySign * 0.55);
        const scrDir = norm(sub(bEnd, screenPos));
        paths.push({ kind: 'move', curve: scrApproach, slot: sSlot, color });
        symbols.push({ kind: 'screen', pos: screenPos, dir: scrDir, color });

        const benCurve = makeThroughCurve(bPos, bVia, bEnd, 0.92);
        paths.push({ kind: 'move', curve: benCurve, slot: bSlot, color, shortTag: cutTag });
        pockets.push({ pos: bEnd, color, radiusM: 1.05 });

        animations.push({ slot: sSlot, curve: scrApproach, startT: 0.0, endT: 0.42 });
        animations.push({ slot: bSlot, curve: benCurve, startT: 0.25, endT: 0.90 });

        if (ballSlot !== bSlot && ballSlot !== sSlot) {
          const passCurve = makeArcCurve(currentPos[ballSlot], bEnd, ySign * 0.45);
          paths.push({ kind: 'pass', curve: passCurve, color });
          ballSegments.push({ kind: 'carry', slot: ballSlot, startT: 0.0, endT: 0.68 });
          ballSegments.push({ kind: 'pass', curve: passCurve, startT: 0.68, endT: 0.94, toSlot: bSlot });
          ballSegments.push({ kind: 'carry', slot: bSlot, startT: 0.94, endT: 1.0 });
          ballSlot = bSlot;
        } else {
          ballSegments.push({ kind: 'carry', slot: ballSlot, startT: 0.0, endT: 1.0 });
        }

        currentPos[sSlot] = screenPos;
        currentPos[bSlot] = bEnd;
      } else if (prim.kind === 'ghost_slip') {
        const aSlot = roleToSlot.get(prim.actor);
        const bSlot = roleToSlot.get(prim.beneficiary);
        if (aSlot === undefined || bSlot === undefined) continue;
        activeSlots.add(aSlot);
        activeSlots.add(bSlot);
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
          shortTag: popBias >= 0.5 ? `外弹 ${Math.round(popBias * 100)}%` : '提前顺下',
        });
        symbols.push({ kind: 'ghost_screen', pos: ghostPos, dir: toRim, color });
        pockets.push({ pos: popTarget, color, radiusM: 1.05 });

        const bEnd = clampCourt(add(bPos, add(scaleV(toRim, 2.7), [0, ySign * 1.0])), court);
        const bCurve = makeArcCurve(bPos, bEnd, ySign * 0.65);
        paths.push({ kind: 'dribble', curve: bCurve, slot: bSlot, color, shortTag: '突破' });
        driveTarget = bEnd;

        let gCarryStart = 0.0;
        if (ballSlot !== bSlot) {
          const gPass = makeArcCurve(currentPos[ballSlot], bPos, 0.35);
          paths.push({ kind: 'pass', curve: gPass, color });
          ballSegments.push({ kind: 'pass', curve: gPass, startT: 0.0, endT: 0.22, toSlot: bSlot });
          gCarryStart = 0.22;
        }
        animations.push({ slot: aSlot, curve: ghostCurve, startT: 0.0, endT: 0.95 });
        animations.push({ slot: bSlot, curve: bCurve, startT: 0.25, endT: 1.0 });
        ballSegments.push({ kind: 'carry', slot: bSlot, startT: gCarryStart, endT: 1.0 });

        currentPos[aSlot] = popTarget;
        currentPos[bSlot] = bEnd;
        ballSlot = bSlot;
      } else if (prim.kind === 'post_seal') {
        const aSlot = roleToSlot.get(prim.actor);
        const tSlot = roleToSlot.get(prim.target);
        if (aSlot === undefined || tSlot === undefined) continue;
        activeSlots.add(aSlot);
        activeSlots.add(tSlot);
        const aPos = currentPos[aSlot];
        const tPos = currentPos[tSlot];
        const ySign = aPos[1] >= 0 ? 1 : -1;

        const distRim = len(sub(rim, aPos));
        const sealTarget = distRim > 5.5
          ? clampCourt([rim[0] - 4.7, ySign * 2.1], court)
          : clampCourt([rim[0] - 2.7, ySign * 2.4], court);

        const sealCurve = makeArcCurve(aPos, sealTarget, -ySign * 0.55);
        paths.push({ kind: 'move', curve: sealCurve, slot: aSlot, color, shortTag: '卡位' });
        symbols.push({ kind: 'seal', pos: sealTarget, dir: norm(sub(rim, sealTarget)), color });
        pockets.push({ pos: sealTarget, color, radiusM: 0.95 });

        const passCurve = makeArcCurve(tPos, sealTarget, ySign * 0.35);
        paths.push({ kind: 'pass', curve: passCurve, color });

        animations.push({ slot: aSlot, curve: sealCurve, startT: 0.0, endT: 0.55 });
        ballSegments.push({ kind: 'carry', slot: tSlot, startT: 0.0, endT: 0.55 });
        ballSegments.push({ kind: 'pass', curve: passCurve, startT: 0.55, endT: 0.90, toSlot: aSlot });
        ballSegments.push({ kind: 'carry', slot: aSlot, startT: 0.90, endT: 1.0 });

        currentPos[aSlot] = sealTarget;
        ballSlot = aSlot;
      } else if (prim.kind === 'inbound_clear') {
        const iSlot = roleToSlot.get(prim.inbounder);
        const pSlot = roleToSlot.get(prim.primary_receiver);
        const sSlot = roleToSlot.get(prim.safety_receiver);
        if (iSlot === undefined || pSlot === undefined) continue;
        activeSlots.add(iSlot);
        activeSlots.add(pSlot);
        const iPos = currentPos[iSlot];
        const pPos = currentPos[pSlot];
        const isPressBreak = (action.action_id || '').includes('press');

        const pFeint = clampCourt(add(pPos, [isPressBreak ? 1.8 : -1.4, pPos[1] >= 0 ? -1.4 : 1.4]), court, isPressBreak);
        const pCatch = isPressBreak
          ? clampCourt([iPos[0] + 5.2, 0.8], court, true)
          : clampCourt([rim[0] - 5.4, pPos[1] >= 0 ? 3.2 : -3.2], court);

        const vCut = makeThroughCurve(pPos, pFeint, pCatch, 0.9);
        paths.push({ kind: 'move', curve: vCut, slot: pSlot, color, shortTag: 'V字接球' });
        pockets.push({ pos: pCatch, color, radiusM: 1.0 });

        const inPass = makeArcCurve(iPos, pCatch, 0.45);
        paths.push({ kind: 'pass', curve: inPass, color });

        const iReturn = isPressBreak
          ? clampCourt([-(court.length / 2) + 2.2, -2.4], court)
          : clampCourt([court.length / 2 - 1.15, 4.8], court);
        const iStepInCurve = makeArcCurve(iPos, iReturn, 0.3);
        paths.push({ kind: 'spacing', curve: iStepInCurve, slot: iSlot, color: 'rgba(148, 163, 184, 0.72)' });

        animations.push({ slot: pSlot, curve: vCut, startT: 0.0, endT: 0.65 });
        animations.push({ slot: iSlot, curve: iStepInCurve, startT: 0.60, endT: 0.96 });
        ballSegments.push({ kind: 'carry', slot: iSlot, startT: 0.0, endT: 0.55 });
        ballSegments.push({ kind: 'pass', curve: inPass, startT: 0.55, endT: 0.90, toSlot: pSlot });
        ballSegments.push({ kind: 'carry', slot: pSlot, startT: 0.90, endT: 1.0 });
        currentPos[iSlot] = iReturn;

        if (sSlot !== undefined) {
          activeSlots.add(sSlot);
          const sPos = currentPos[sSlot];
          const sCatch = isPressBreak
            ? clampCourt([iPos[0] + 6.8, -2.8], court, true)
            : clampCourt([rim[0] - 6.8, -1.8], court);
          const sCurve = makeArcCurve(sPos, sCatch, -0.65);
          paths.push({ kind: 'alt', curve: sCurve, color, shortTag: '保险点' });
          animations.push({ slot: sSlot, curve: sCurve, startT: 0.08, endT: 0.72 });
          currentPos[sSlot] = sCatch;
        }

        currentPos[pSlot] = pCatch;
        ballSlot = pSlot;
      }
    }

    // Config-driven 5-man spacing reactions (drift_gain / lift_gain / fill_behind_gain)
    // Non-primary off-ball teammates relocate organically to preserve passing lanes
    if (driveTarget && sIdx === 0) {
      const driveSign = driveTarget[1] >= 0 ? 1 : -1;
      for (let slot = 0; slot < currentPos.length; slot++) {
        if (activeSlots.has(slot)) continue;
        const pos = currentPos[slot];
        const distRim = len(sub(rim, pos));
        if (distRim < 3.0) continue; // dunker spot holds
        const sameSide = (pos[1] * driveSign) >= 0;
        let reloc = null;
        if (sameSide && driftGain > 0.2) {
          // Strong-side corner drift deeper toward baseline corner to open drive lane
          reloc = clampCourt([pos[0] + driftGain * 1.85, pos[1] + driveSign * driftGain * 0.55], court);
        } else if (!sameSide && (liftGain > 0.2 || fillGain > 0.2)) {
          // Weak-side wing lifts toward 45° slot / top fill-behind window
          reloc = clampCourt([pos[0] - liftGain * 1.95, pos[1] * 0.82], court);
        }
        if (reloc && len(sub(reloc, pos)) >= 0.95) {
          const rCurve = makeArcCurve(pos, reloc, sameSide ? driveSign * 0.35 : -driveSign * 0.4);
          paths.push({ kind: 'spacing', curve: rCurve, slot, color: 'rgba(148, 163, 184, 0.72)' });
          animations.push({ slot, curve: rCurve, startT: 0.42, endT: 0.96 });
          currentPos[slot] = reloc;
        }
      }
    }

    compiledSteps.push({
      stepIndex: sIdx,
      color,
      advanceOn: step.advance_on,
      primitives: step.primitives ?? [],
      paths,
      symbols,
      pockets,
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
    hasInbounder: (action?.steps ?? []).some((s) => (s.primitives ?? []).some((p) => p.kind === 'inbound_clear')),
  };
}

// ---- Canvas Drawing Helpers ----

function sampleCurvePoints(curve, segments = 36) {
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
  ctx.lineTo(-size * 0.75, 0);
  ctx.lineTo(-size, size * 0.56);
  ctx.closePath();
  ctx.fill();
  ctx.restore();
}

function drawWavyPath(ctx, ptsPx, dpr) {
  if (ptsPx.length < 2) return;
  const amp = 2.6 * dpr;
  const freq = 0.26 / dpr;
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
      const taper = i >= ptsPx.length - 4 ? Math.max(0, (ptsPx.length - 1 - i) / 4) : 1;
      const wave = Math.sin(d * freq) * amp * taper;
      ctx.lineTo(ptsPx[i - 1][0] + dx * f + nx * wave, ptsPx[i - 1][1] + dy * f + ny * wave);
    }
    dist += segLen;
  }
  ctx.stroke();
}

function drawPillLabel(ctx, px, py, text, color, dpr, placedRects = null) {
  ctx.save();
  ctx.font = `700 ${Math.round(10 * dpr)}px -apple-system, BlinkMacSystemFont, "PingFang SC", sans-serif`;
  const m = ctx.measureText(text);
  const padX = 5 * dpr;
  const h = 15 * dpr;
  const w = m.width + padX * 2;
  let drawY = py;
  if (placedRects) {
    const overlaps = (cy) => placedRects.some((r) =>
      Math.abs(px - r.cx) < (w + r.w) / 2 + 4 * dpr &&
      Math.abs(cy - r.cy) < (h + r.h) / 2 + 3 * dpr
    );
    const offsets = [0, -18, 18, -36, 36, -54, 54];
    for (const off of offsets) {
      if (!overlaps(py + off * dpr)) {
        drawY = py + off * dpr;
        break;
      }
    }
    placedRects.push({ cx: px, cy: drawY, w, h });
  }
  ctx.fillStyle = 'rgba(11, 14, 20, 0.90)';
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

function drawDefenderMarker(ctx, px, py, id, radius, dpr) {
  ctx.save();
  // Dark crimson tactical shield ring
  ctx.fillStyle = 'rgba(127, 29, 29, 0.88)';
  ctx.strokeStyle = '#fca5a5';
  ctx.lineWidth = 1.8 * dpr;
  ctx.beginPath();
  ctx.arc(px, py, radius * 0.82, 0, Math.PI * 2);
  ctx.fill();
  ctx.stroke();

  // Crisp X label
  ctx.fillStyle = '#fef2f2';
  ctx.font = `800 ${Math.round(radius * 0.72)}px -apple-system, BlinkMacSystemFont, sans-serif`;
  ctx.textAlign = 'center';
  ctx.textBaseline = 'middle';
  ctx.fillText(id, px, py + 0.5 * dpr);
  ctx.restore();
}

export class PlaybookBoardRenderer {
  constructor(canvas) {
    this.canvas = canvas;
    this.ctx = canvas.getContext('2d');
    this.ruleId = 'nba';
    this.court = courtGeometry('nba');
    this.diagram = null;
    this.stepFilter = 'all';
    this.halfCourt = true;
    this.defenseMode = 'man'; // 'man' | 'zone' | 'off'
    this.animating = false;
    this.animTime = 0;
    this.animRaf = null;
    this.lastRafMs = 0;
  }

  setRule(ruleId) {
    this.ruleId = ruleId || 'nba';
    this.court = courtGeometry(this.ruleId);
  }

  setDefenseMode(mode) {
    this.defenseMode = mode || 'man';
    this.render();
  }

  setDiagram(action, spacing, { autoView = true, branchIndices = null } = {}) {
    this.diagram = action && spacing ? buildPlaybookDiagram(action, spacing, this.court, branchIndices) : null;
    if (autoView && this.diagram) {
      this.halfCourt = !this.diagram.preferFullCourt;
    }
    this.animTime = 0;
    this.syncAspectClass();
    this.render();
  }

  setStepFilter(stepFilter) {
    this.stepFilter = stepFilter;
    this.animTime = 0;
    this.render();
  }

  setHalfCourt(halfCourt) {
    this.halfCourt = Boolean(halfCourt);
    this.syncAspectClass();
    this.render();
  }

  syncAspectClass() {
    if (!this.canvas) return;
    this.canvas.classList.toggle('pb-portrait', this.halfCourt);
    this.canvas.classList.toggle('pb-landscape', !this.halfCourt);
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
    this.syncAspectClass();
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
    const compact = cssW < 460;

    // Portrait Half-Court (hoop at TOP, midcourt at BOTTOM) vs Full-Court Landscape
    let scale;
    let toPx;
    let dirToCanvas;

    ctx.clearRect(0, 0, w, h);
    ctx.fillStyle = '#0b0e14';
    ctx.fillRect(0, 0, w, h);

    if (this.halfCourt) {
      // Rotate world 90° CCW so attacking right hoop (+x) is at TOP (-canvasY),
      // and strong side (+y) is on the LEFT (-canvasX) — standard NBA coaching board!
      const viewMinX = -0.45;
      const viewMaxX = length / 2 + (this.diagram?.hasInbounder ? 1.45 : 0.75);
      const viewHWorld = viewMaxX - viewMinX; // vertical span on screen
      const viewWWorld = width + 0.48; // clean symmetric border, hides bench/table apron marks
      const topReserve = 26 * dpr; // clean room for top-left step badges
      const bottomReserve = 12 * dpr;
      const availH = Math.max(80 * dpr, h - topReserve - bottomReserve);
      scale = Math.min((w - 12 * dpr) / viewWWorld, availH / viewHWorld);
      const cx = w / 2;
      const cy = topReserve + availH / 2;
      const midX = (viewMinX + viewMaxX) / 2;

      toPx = (xm, ym) => [cx - ym * scale, cy - (xm - midX) * scale];
      dirToCanvas = (dx, dy) => norm([-dy, -dx]);

      // Clip & draw rotated court cleanly inside symmetric bounds
      const clipW = viewWWorld * scale;
      const clipH = viewHWorld * scale;
      ctx.save();
      ctx.beginPath();
      ctx.roundRect(cx - clipW / 2, cy - clipH / 2, clipW, clipH, 10 * dpr);
      ctx.clip();
      ctx.translate(cx, cy + midX * scale);
      ctx.rotate(-Math.PI / 2);
      drawCourt(ctx, this.court, 0, 0, scale);
      ctx.restore();
    } else {
      scale = Math.min(w / (length + apronX * 2), h / (width + apronY * 2));
      const ox = w / 2;
      const oy = h / 2;
      toPx = (xm, ym) => [ox + xm * scale, oy - ym * scale];
      dirToCanvas = (dx, dy) => norm([dx, -dy]);
      drawCourt(ctx, this.court, ox, oy, scale);
    }

    if (!this.diagram) return;

    const anim = this.animating ? this.getAnimationState() : null;
    const visibleSteps = this.stepFilter === 'all'
      ? this.diagram.steps
      : this.diagram.steps.filter((s) => s.stepIndex === Number(this.stepFilter));

    // 1. Subtle target catch/finish pocket glows
    for (const step of visibleSteps) {
      const isDimmed = anim && anim.stepIndex !== step.stepIndex;
      for (const pk of step.pockets ?? []) {
        const [px, py] = toPx(pk.pos[0], pk.pos[1]);
        const rPx = pk.radiusM * scale;
        ctx.save();
        ctx.globalAlpha = isDimmed ? 0.08 : 0.22;
        const grad = ctx.createRadialGradient(px, py, rPx * 0.1, px, py, rPx);
        grad.addColorStop(0, pk.color);
        grad.addColorStop(1, 'rgba(0,0,0,0)');
        ctx.fillStyle = grad;
        ctx.beginPath();
        ctx.arc(px, py, rPx, 0, Math.PI * 2);
        ctx.fill();
        ctx.restore();
      }
    }

    // 2. Draw paths & symbols per visible step
    const pendingLabels = [];
    for (const step of visibleSteps) {
      const isDimmed = anim && anim.stepIndex !== step.stepIndex;
      const baseAlpha = isDimmed ? 0.24 : 0.96;

      for (const path of step.paths) {
        const pts = sampleCurvePoints(path.curve, 36).map(([x, y]) => toPx(x, y));
        const endPt = pts[pts.length - 1];
        const prevPt = pts[pts.length - 2];
        const dirPx = norm([endPt[0] - prevPt[0], endPt[1] - prevPt[1]]);

        ctx.save();
        ctx.lineCap = 'round';
        ctx.lineJoin = 'round';

        if (path.kind === 'spacing') {
          // Subtle weak-side 5-man relocation curve
          ctx.globalAlpha = baseAlpha * 0.58;
          ctx.strokeStyle = path.color;
          ctx.lineWidth = 1.8 * dpr;
          ctx.setLineDash([4 * dpr, 4 * dpr]);
          ctx.beginPath();
          pts.forEach(([x, y], i) => (i === 0 ? ctx.moveTo(x, y) : ctx.lineTo(x, y)));
          ctx.stroke();
          ctx.setLineDash([]);
          drawArrowHead(ctx, endPt, dirPx, 7.5 * dpr, path.color);
        } else if (path.kind === 'dribble') {
          ctx.globalAlpha = baseAlpha;
          ctx.strokeStyle = path.color;
          ctx.lineWidth = 2.8 * dpr;
          drawWavyPath(ctx, pts, dpr);
          drawArrowHead(ctx, endPt, dirPx, 10 * dpr, path.color);
        } else if (path.kind === 'pass') {
          ctx.globalAlpha = baseAlpha * 0.92;
          ctx.strokeStyle = '#f8fafc';
          ctx.lineWidth = 2.2 * dpr;
          ctx.setLineDash([7 * dpr, 5 * dpr]);
          ctx.beginPath();
          pts.forEach(([x, y], i) => (i === 0 ? ctx.moveTo(x, y) : ctx.lineTo(x, y)));
          ctx.stroke();
          ctx.setLineDash([]);
          drawArrowHead(ctx, endPt, dirPx, 9 * dpr, '#f8fafc');
        } else if (path.kind === 'alt') {
          ctx.globalAlpha = baseAlpha * 0.68;
          ctx.strokeStyle = path.color;
          ctx.lineWidth = 2.1 * dpr;
          ctx.setLineDash([5 * dpr, 5 * dpr]);
          ctx.beginPath();
          pts.forEach(([x, y], i) => (i === 0 ? ctx.moveTo(x, y) : ctx.lineTo(x, y)));
          ctx.stroke();
          ctx.setLineDash([]);
          drawArrowHead(ctx, endPt, dirPx, 8.5 * dpr, path.color);
        } else {
          ctx.globalAlpha = baseAlpha;
          ctx.strokeStyle = path.color;
          ctx.lineWidth = 3.0 * dpr;
          ctx.beginPath();
          pts.forEach(([x, y], i) => (i === 0 ? ctx.moveTo(x, y) : ctx.lineTo(x, y)));
          ctx.stroke();
          drawArrowHead(ctx, endPt, dirPx, 10 * dpr, path.color);
        }

        // Only queue concise short tags on non-compact widths (keeps mobile ultra-clean!)
        if (path.shortTag && !isDimmed && !compact) {
          const midPt = pts[Math.floor(pts.length * 0.56)];
          pendingLabels.push({
            px: midPt[0],
            py: midPt[1] - 10 * dpr,
            text: path.shortTag,
            color: path.color,
          });
        }
        ctx.restore();
      }

      // Symbols: screen T-bar, ghost screen, DHO concentric ring, post seal arc
      for (const sym of step.symbols) {
        const [sx, sy] = toPx(sym.pos[0], sym.pos[1]);
        const dCanvas = dirToCanvas(sym.dir[0], sym.dir[1]);
        const pCanvas = perp(dCanvas);

        ctx.save();
        ctx.globalAlpha = baseAlpha;
        if (sym.kind === 'screen' || sym.kind === 'ghost_screen') {
          const barHalf = 12 * dpr;
          ctx.strokeStyle = sym.color;
          ctx.lineWidth = 4.4 * dpr;
          ctx.lineCap = 'round';
          if (sym.kind === 'ghost_screen') ctx.setLineDash([4 * dpr, 4 * dpr]);
          ctx.beginPath();
          ctx.moveTo(sx - pCanvas[0] * barHalf, sy - pCanvas[1] * barHalf);
          ctx.lineTo(sx + pCanvas[0] * barHalf, sy + pCanvas[1] * barHalf);
          ctx.stroke();
          ctx.lineWidth = 2.5 * dpr;
          ctx.beginPath();
          ctx.moveTo(sx, sy);
          ctx.lineTo(sx - dCanvas[0] * 10 * dpr, sy - dCanvas[1] * 10 * dpr);
          ctx.stroke();
          ctx.setLineDash([]);
        } else if (sym.kind === 'dho') {
          ctx.strokeStyle = sym.color;
          ctx.lineWidth = 2.4 * dpr;
          ctx.beginPath();
          ctx.arc(sx, sy, 10.5 * dpr, 0, Math.PI * 2);
          ctx.stroke();
          ctx.beginPath();
          ctx.arc(sx, sy, 5.5 * dpr, 0, Math.PI * 2);
          ctx.stroke();
        } else if (sym.kind === 'seal') {
          const ang = Math.atan2(dCanvas[1], dCanvas[0]);
          ctx.strokeStyle = sym.color;
          ctx.lineWidth = 3.4 * dpr;
          ctx.lineCap = 'round';
          ctx.beginPath();
          ctx.arc(sx, sy, 13 * dpr, ang - 0.95, ang + 0.95);
          ctx.stroke();
        }
        ctx.restore();
      }
    }

    // 3. Player & ball positions (static start vs animated)
    let playerPositions;
    let ghostStartPos = null;
    let ballPos;
    let ballHolderSlot = this.diagram.initialBallSlot;

    if (anim && this.diagram.steps[anim.stepIndex]) {
      const step = this.diagram.steps[anim.stepIndex];
      ghostStartPos = step.startPos;
      playerPositions = step.startPos.map((p) => [...p]);
      for (const seg of step.animations) {
        if (anim.progress >= seg.startT) {
          const localT = clamp((anim.progress - seg.startT) / Math.max(0.01, seg.endT - seg.startT), 0, 1);
          const ease = localT * localT * (3 - 2 * localT);
          playerPositions[seg.slot] = evalCubic(seg.curve, ease);
        }
      }
      ballHolderSlot = step.ballStart;
      ballPos = playerPositions[ballHolderSlot];
      let defenderFocusSlot = step.ballStart;
      for (const bSeg of step.ballSegments) {
        if (anim.progress >= bSeg.startT && anim.progress <= bSeg.endT) {
          if (bSeg.kind === 'carry') {
            ballHolderSlot = bSeg.slot;
            defenderFocusSlot = bSeg.slot;
            ballPos = playerPositions[bSeg.slot];
          } else if (bSeg.kind === 'pass') {
            const localT = clamp((anim.progress - bSeg.startT) / Math.max(0.01, bSeg.endT - bSeg.startT), 0, 1);
            ballPos = evalCubic(bSeg.curve, localT);
            defenderFocusSlot = bSeg.toSlot ?? defenderFocusSlot;
            ballHolderSlot = -1;
          }
        }
      }
      this._defenderFocusSlot = defenderFocusSlot;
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

    const radius = Math.max(13 * dpr, Math.min(18.5 * dpr, 0.56 * scale));

    // 4. Draw schematic defenders (X1..X5)
    const defFocus = ballHolderSlot >= 0 ? ballHolderSlot : (this._defenderFocusSlot ?? 0);
    const defenders = computeDefenders(playerPositions, defFocus, this.court, this.defenseMode, ballPos);
    for (const def of defenders) {
      const [dx, dy] = toPx(def.pos[0], def.pos[1]);
      drawDefenderMarker(ctx, dx, dy, def.id, radius, dpr);
    }

    // 4b. Draw subtle ghost start rings during animation
    if (ghostStartPos) {
      for (let i = 0; i < ghostStartPos.length; i++) {
        if (len(sub(playerPositions[i], ghostStartPos[i])) < 0.6) continue;
        const [gx, gy] = toPx(ghostStartPos[i][0], ghostStartPos[i][1]);
        ctx.save();
        ctx.strokeStyle = 'rgba(226, 232, 240, 0.32)';
        ctx.setLineDash([3 * dpr, 3 * dpr]);
        ctx.lineWidth = 1.4 * dpr;
        ctx.beginPath();
        ctx.arc(gx, gy, radius * 0.72, 0, Math.PI * 2);
        ctx.stroke();
        ctx.restore();
      }
    }

    // 5a. Draw role pills first so tight screens never cover player numbers
    for (let i = 0; i < playerPositions.length; i++) {
      const [px, py] = toPx(playerPositions[i][0], playerPositions[i][1]);
      const role = this.diagram.slotRoles[i];
      const roleShort = ROLE_SHORT_ZH[role] || role;
      ctx.save();
      ctx.font = `700 ${Math.round((compact ? 9.5 : 10) * dpr)}px -apple-system, BlinkMacSystemFont, "PingFang SC", sans-serif`;
      const tw = ctx.measureText(roleShort).width + 7 * dpr;
      const th = 14 * dpr;
      const ty = py + radius + 9 * dpr;
      ctx.fillStyle = 'rgba(11, 14, 20, 0.90)';
      ctx.beginPath();
      ctx.roundRect(px - tw / 2, ty - th / 2, tw, th, 4 * dpr);
      ctx.fill();
      ctx.fillStyle = '#e2e8f0';
      ctx.textAlign = 'center';
      ctx.textBaseline = 'middle';
      ctx.fillText(roleShort, px, ty + 0.5 * dpr);
      ctx.restore();
    }

    // 5b. Draw 5 offensive player discs (ball-handler drawn last so always crisp on top)
    const drawOrder = playerPositions.map((_, idx) => idx).sort((a, b) => (a === ballHolderSlot ? 1 : b === ballHolderSlot ? -1 : a - b));
    for (const i of drawOrder) {
      const [px, py] = toPx(playerPositions[i][0], playerPositions[i][1]);
      const hasBall = i === ballHolderSlot;

      ctx.save();
      ctx.fillStyle = 'rgba(0, 0, 0, 0.48)';
      ctx.beginPath();
      ctx.arc(px, py + 2 * dpr, radius, 0, Math.PI * 2);
      ctx.fill();

      if (hasBall) {
        ctx.strokeStyle = '#fb923c';
        ctx.lineWidth = 2.8 * dpr;
        ctx.beginPath();
        ctx.arc(px, py, radius + 4 * dpr, 0, Math.PI * 2);
        ctx.stroke();
      }

      ctx.fillStyle = hasBall ? '#2563eb' : '#0f172a';
      ctx.strokeStyle = hasBall ? '#bfdbfe' : '#f1f5f9';
      ctx.lineWidth = 2.3 * dpr;
      ctx.beginPath();
      ctx.arc(px, py, radius, 0, Math.PI * 2);
      ctx.fill();
      ctx.stroke();

      ctx.fillStyle = '#ffffff';
      ctx.font = `800 ${Math.round(radius * 0.94)}px -apple-system, BlinkMacSystemFont, sans-serif`;
      ctx.textAlign = 'center';
      ctx.textBaseline = 'middle';
      ctx.fillText(String(i + 1), px, py + 0.5 * dpr);
      ctx.restore();
    }

    // 6. Draw basketball
    if (ballPos) {
      const [bx, by] = toPx(ballPos[0], ballPos[1]);
      const off = ballHolderSlot >= 0 ? radius * 0.88 : 0;
      const drawX = bx + off;
      const drawY = by - off * 0.55;
      const br = 6.5 * dpr;
      ctx.save();
      ctx.fillStyle = '#f97316';
      ctx.strokeStyle = '#431407';
      ctx.lineWidth = 1.5 * dpr;
      ctx.beginPath();
      ctx.arc(drawX, drawY, br, 0, Math.PI * 2);
      ctx.fill();
      ctx.stroke();
      ctx.restore();
    }

    // 7. De-overlapped path tags (desktop only)
    if (pendingLabels.length) {
      const placedRects = playerPositions.map((p) => {
        const [px, py] = toPx(p[0], p[1]);
        return { cx: px, cy: py + 6 * dpr, w: radius * 2.4, h: radius * 2.8 };
      });
      for (const def of defenders) {
        const [dx, dy] = toPx(def.pos[0], def.pos[1]);
        placedRects.push({ cx: dx, cy: dy, w: radius * 1.9, h: radius * 1.9 });
      }
      for (const lbl of pendingLabels) {
        drawPillLabel(ctx, lbl.px, lbl.py, lbl.text, lbl.color, dpr, placedRects);
      }
    }

    // 8. Top-left step badges + bottom animation progress bar
    ctx.save();
    let lx = 12 * dpr;
    const ly = 16 * dpr;
    ctx.font = `700 ${Math.round(10 * dpr)}px -apple-system, BlinkMacSystemFont, "PingFang SC", sans-serif`;
    for (const s of this.diagram.steps) {
      const tag = `第${s.stepIndex + 1}步`;
      const active = anim
        ? anim.stepIndex === s.stepIndex
        : (this.stepFilter === 'all' || Number(this.stepFilter) === s.stepIndex);
      const tw = ctx.measureText(tag).width + 18 * dpr;
      ctx.globalAlpha = active ? 0.96 : 0.35;
      ctx.fillStyle = 'rgba(11, 14, 20, 0.88)';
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
      lx += tw + 7 * dpr;
    }

    if (anim && this.diagram.steps.length) {
      const barH = 3.5 * dpr;
      const barY = h - barH - 4 * dpr;
      const barW = w - 24 * dpr;
      const totalProg = this.stepFilter === 'all'
        ? (anim.stepIndex + anim.progress) / this.diagram.steps.length
        : anim.progress;
      ctx.globalAlpha = 0.85;
      ctx.fillStyle = 'rgba(15, 23, 42, 0.85)';
      ctx.beginPath();
      ctx.roundRect(12 * dpr, barY, barW, barH, 2 * dpr);
      ctx.fill();
      ctx.fillStyle = STEP_COLORS[anim.stepIndex % STEP_COLORS.length];
      ctx.beginPath();
      ctx.roundRect(12 * dpr, barY, Math.max(4 * dpr, barW * totalProg), barH, 2 * dpr);
      ctx.fill();
    }
    ctx.restore();
  }
}
