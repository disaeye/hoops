// 比赛页面实时战术链路 DAG 可视化模块（纯原生 SVG + DOM，零外部依赖）。
// 根据引擎产出的 ChainTransitionEvent 流与当前播放 tick，实时还原当前回合的
// “物理通顺（绿实线）vs 防守阻塞分支（红虚线）”执行状态及截至当前帧的逐环转化漏斗。

import {
  BRANCH_LABELS_ZH,
  ROLE_SHORT_ZH,
  describeAdvanceCond,
  enumerateActionBranches,
} from './playbook-board.js';

export const BLOCK_REASON_ZH = Object.freeze({
  none: '无阻塞',
  dropped: '沉退封堵',
  switched: '换防抵消',
  blitzed: '双人夹击',
  denied: '切断传球',
  tagged: '弱侧卡顺下',
  stalled: '节奏停滞',
});

export function summarizePrimitiveChips(primitives) {
  const r = (role) => ROLE_SHORT_ZH[role] || role || '?';
  const chips = [];
  for (const prim of primitives ?? []) {
    if (!prim) continue;
    switch (prim.kind) {
      case 'ball_screen':
        chips.push(`挡拆 ${r(prim.screener)}→${r(prim.handler)}`);
        break;
      case 'dho':
        chips.push(`手递手 ${r(prim.handler)}↔${r(prim.receiver)}`);
        break;
      case 'off_ball_screen':
        chips.push(`无球掩护 ${r(prim.screener)}→${r(prim.beneficiary)}`);
        break;
      case 'ghost_slip':
        chips.push(`幽灵滑出 ${r(prim.actor)}`);
        break;
      case 'post_seal':
        chips.push(`卡位要球 ${r(prim.actor)}`);
        break;
      case 'inbound_clear':
        chips.push(`发球接应 ${r(prim.primary_receiver)}`);
        break;
      default:
        chips.push(String(prim.kind || '动作'));
    }
  }
  return chips.length ? chips : ['自由阅读'];
}

export function topBlockSummary(stepFunnel) {
  if (!stepFunnel || !stepFunnel.blocked) return '';
  const pairs = [
    ['换防', stepFunnel.blocked_switched ?? 0],
    ['沉退', stepFunnel.blocked_dropped ?? 0],
    ['夹击', stepFunnel.blocked_blitzed ?? 0],
    ['断传', stepFunnel.blocked_denied ?? 0],
    ['弱侧Tag', stepFunnel.blocked_tagged ?? 0],
    ['停滞', stepFunnel.blocked_stalled ?? 0],
  ].filter(([, n]) => n > 0);
  pairs.sort((a, b) => b[1] - a[1]);
  return pairs
    .slice(0, 2)
    .map(([label, n]) => `${label}×${n}`)
    .join(' · ');
}

/**
 * 纯函数：根据引擎链路跃迁事件流与当前播放 tick，还原该时刻的实时战术链路快照与截至该帧的累计漏斗。
 * 支持实时直播、暂停单帧步进、以及拖动时间轴回看任意历史 tick。
 */
export function resolveLiveChainSnapshot(
  chainEvents,
  currentTick,
  catalog,
  { fallbackPlayId = null, possessionSide = null } = {},
) {
  const actions = catalog?.actions ?? [];
  const past = [];
  for (const ev of chainEvents ?? []) {
    if (ev && ev.tick <= currentTick) past.push(ev);
  }

  let latest = null;
  for (let i = past.length - 1; i >= 0; i--) {
    if (possessionSide === null || possessionSide === undefined || past[i].side === possessionSide) {
      latest = past[i];
      break;
    }
  }
  if (!latest && past.length) {
    latest = past[past.length - 1];
  }

  if (!latest) {
    const fallbackAction = fallbackPlayId
      ? actions.find((a) => a.action_id === fallbackPlayId) || null
      : null;
    return {
      action: fallbackAction,
      side: possessionSide ?? 0,
      possessionId: null,
      latestEvent: null,
      stepStates: new Map(),
      traversedEdges: new Set(),
      funnelCard: null,
    };
  }

  // 通过 action_id（编译数组下标）或回退名称查找战术定义
  const action =
    actions[latest.action_id] ||
    (fallbackPlayId ? actions.find((a) => a.action_id === fallbackPlayId) : null) ||
    null;

  // 1. 回放当前回合同一战术的所有历史步骤跃迁，得到每一步的实时状态与已走过的边
  const stepStates = new Map();
  const traversedEdges = new Set();
  for (const ev of past) {
    if (
      ev.possession_id !== latest.possession_id ||
      ev.side !== latest.side ||
      ev.action_id !== latest.action_id
    ) {
      continue;
    }
    stepStates.set(ev.step_idx, {
      status: ev.status,
      blockReason: ev.block_reason || 'none',
      blockerSlot: ev.blocker_slot ?? 255,
      nextStep: ev.next_step ?? 255,
      tick: ev.tick,
    });
    if (
      (ev.status === 'succeeded' || ev.status === 'branched' || ev.status === 'blocked') &&
      ev.next_step !== 255 &&
      ev.next_step !== ev.step_idx
    ) {
      const kind = ev.status === 'succeeded' ? 'flow' : 'branch';
      traversedEdges.add(`${kind}:${ev.step_idx}->${ev.next_step}`);
    }
  }

  // 2. 聚合本场截至 currentTick 该队该战术的逐环转化漏斗
  const funnelByStep = new Map();
  for (const ev of past) {
    if (ev.side !== latest.side || ev.action_id !== latest.action_id) continue;
    let sf = funnelByStep.get(ev.step_idx);
    if (!sf) {
      sf = {
        step_idx: ev.step_idx,
        entered: 0,
        succeeded: 0,
        branched: 0,
        blocked: 0,
        blocked_dropped: 0,
        blocked_switched: 0,
        blocked_blitzed: 0,
        blocked_denied: 0,
        blocked_tagged: 0,
        blocked_stalled: 0,
      };
      funnelByStep.set(ev.step_idx, sf);
    }
    if (ev.status === 'active') sf.entered += 1;
    else if (ev.status === 'succeeded') sf.succeeded += 1;
    else if (ev.status === 'branched') {
      sf.succeeded += 1;
      sf.branched += 1;
    } else if (ev.status === 'blocked') {
      sf.blocked += 1;
      switch (ev.block_reason) {
        case 'dropped': sf.blocked_dropped += 1; break;
        case 'switched': sf.blocked_switched += 1; break;
        case 'blitzed': sf.blocked_blitzed += 1; break;
        case 'denied': sf.blocked_denied += 1; break;
        case 'tagged': sf.blocked_tagged += 1; break;
        default: sf.blocked_stalled += 1; break;
      }
    }
  }

  const funnelSteps = Array.from(funnelByStep.values()).sort((a, b) => a.step_idx - b.step_idx);
  const funnelCard = funnelSteps.length
    ? {
        side: latest.side,
        action_id: latest.action_id,
        play_id: action?.action_id ?? `action_${latest.action_id}`,
        steps: funnelSteps,
      }
    : null;

  return {
    action,
    side: latest.side,
    possessionId: latest.possession_id,
    latestEvent: latest,
    stepStates,
    traversedEdges,
    funnelCard,
  };
}

/**
 * 纯函数：将战术动作定义编译为可渲染的 DAG 布局模型（节点坐标 + 通顺/遇阻有向边）。
 */
export function buildActionChainGraph(
  action,
  { funnelCard = null, liveState = null, stepStates = null, traversedEdges = null } = {},
) {
  const steps = action?.steps ?? [];
  if (!steps.length) {
    return { nodes: [], edges: [], width: 320, height: 100, branches: [] };
  }

  const branches = enumerateActionBranches(action);
  const mainPath = branches[0]?.stepIndices ?? [0];
  const funnelByStep = new Map();
  for (const sf of funnelCard?.steps ?? []) {
    funnelByStep.set(sf.step_idx, sf);
  }

  const NODE_W = 164;
  const NODE_H = 72;
  const COL_GAP = 54;
  const ROW_GAP = 30;
  const PAD_X = 14;
  const PAD_Y = 14;

  const placed = new Map();
  for (let i = 0; i < mainPath.length; i++) {
    const rawIdx = mainPath[i];
    if (!placed.has(rawIdx)) {
      placed.set(rawIdx, { col: i, row: 0, branchIdx: 0, pathStepIdx: i, isCounter: false });
    }
  }

  let nextRow = 1;
  for (let bIdx = 1; bIdx < branches.length; bIdx++) {
    const br = branches[bIdx];
    let assignedRow = null;
    for (let pIdx = 0; pIdx < br.stepIndices.length; pIdx++) {
      const rawIdx = br.stepIndices[pIdx];
      if (placed.has(rawIdx)) continue;
      if (assignedRow === null) assignedRow = nextRow++;
      placed.set(rawIdx, { col: pIdx, row: assignedRow, branchIdx: bIdx, pathStepIdx: pIdx, isCounter: true });
    }
  }

  for (let rawIdx = 0; rawIdx < steps.length; rawIdx++) {
    if (!placed.has(rawIdx)) {
      placed.set(rawIdx, { col: 0, row: nextRow++, branchIdx: 0, pathStepIdx: 0, isCounter: true });
    }
  }

  let maxCol = 0;
  let maxRow = 0;
  const nodes = [];
  for (const [rawIdx, pos] of placed.entries()) {
    const step = steps[rawIdx];
    if (!step) continue;
    if (pos.col > maxCol) maxCol = pos.col;
    if (pos.row > maxRow) maxRow = pos.row;
    const x = PAD_X + pos.col * (NODE_W + COL_GAP);
    const y = PAD_Y + pos.row * (NODE_H + ROW_GAP);
    const funnel = funnelByStep.get(rawIdx) ?? null;
    const stEntry = stepStates?.get(rawIdx) ?? null;
    const liveMatch = liveState && liveState.step_idx === rawIdx ? liveState : null;
    const liveStatus = stEntry?.status ?? liveMatch?.status ?? null;
    const liveBlockReason = stEntry?.blockReason ?? liveMatch?.block_reason ?? null;
    const liveBlockerSlot = stEntry?.blockerSlot ?? liveMatch?.blocker_slot ?? 255;

    nodes.push({
      rawStepIdx: rawIdx,
      col: pos.col,
      row: pos.row,
      x,
      y,
      w: NODE_W,
      h: NODE_H,
      branchIdx: pos.branchIdx,
      pathStepIdx: pos.pathStepIdx,
      isCounter: pos.isCounter,
      terminal: Boolean(step.terminal),
      chips: summarizePrimitiveChips(step.primitives),
      condText: describeAdvanceCond(step.advance_on),
      funnel,
      liveStatus,
      liveBlockReason,
      liveBlockerSlot,
    });
  }
  nodes.sort((a, b) => a.row - b.row || a.col - b.col);

  const nodeMap = new Map(nodes.map((n) => [n.rawStepIdx, n]));
  const edges = [];
  const edgeKeys = new Set();

  for (let rawIdx = 0; rawIdx < steps.length; rawIdx++) {
    const st = steps[rawIdx];
    const fromNode = nodeMap.get(rawIdx);
    if (!st || !fromNode) continue;

    if (!st.terminal) {
      const nextIdx = st.default_next !== undefined ? st.default_next : rawIdx + 1;
      if (nextIdx !== null && nextIdx !== undefined && nextIdx !== 255 && nodeMap.has(nextIdx)) {
        const key = `flow:${rawIdx}->${nextIdx}`;
        if (!edgeKeys.has(key)) {
          edgeKeys.add(key);
          edges.push({
            kind: 'flow',
            from: rawIdx,
            to: nextIdx,
            label: '通顺',
            when: null,
            traversed: Boolean(traversedEdges?.has(key)),
          });
        }
      }
    }

    for (const br of st.branches ?? []) {
      const toIdx = br.next_step;
      if (toIdx === null || toIdx === undefined || toIdx === 255 || !nodeMap.has(toIdx)) continue;
      const key = `branch:${rawIdx}->${toIdx}:${br.when}`;
      if (!edgeKeys.has(key)) {
        edgeKeys.add(key);
        edges.push({
          kind: 'branch',
          from: rawIdx,
          to: toIdx,
          label: BRANCH_LABELS_ZH[br.when] || br.when,
          when: br.when,
          traversed: Boolean(traversedEdges?.has(`branch:${rawIdx}->${toIdx}`)),
        });
      }
    }
  }

  const width = Math.max(340, PAD_X * 2 + (maxCol + 1) * NODE_W + maxCol * COL_GAP);
  const height = Math.max(102, PAD_Y * 2 + (maxRow + 1) * NODE_H + maxRow * ROW_GAP);

  return { nodes, edges, width, height, branches };
}

function svgEl(tag, attrs = {}, text = null) {
  const el = document.createElementNS('http://www.w3.org/2000/svg', tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (v !== null && v !== undefined) el.setAttribute(k, String(v));
  }
  if (text !== null) el.textContent = text;
  return el;
}

/**
 * 在比赛页面的实时战术链路面板中渲染当前回合的 DAG 与截至当前帧的逐环漏斗。
 */
export function renderActionChainGraph(
  container,
  action,
  {
    funnelCard = null,
    liveState = null,
    stepStates = null,
    traversedEdges = null,
    slotLabelFn = null,
  } = {},
) {
  if (!container) return;
  const graph = buildActionChainGraph(action, {
    funnelCard,
    liveState,
    stepStates,
    traversedEdges,
  });
  if (!graph.nodes.length) {
    container.replaceChildren();
    return;
  }

  const wrap = document.createElement('div');
  wrap.className = 'pb-chain-panel live-mode';

  const scrollWrap = document.createElement('div');
  scrollWrap.className = 'pb-chain-svg-wrap';

  const svg = svgEl('svg', {
    class: 'pb-chain-svg',
    viewBox: `0 0 ${graph.width} ${graph.height}`,
    width: graph.width,
    height: graph.height,
    role: 'img',
    'aria-label': '比赛实时战术链路与遇阻分支图',
  });

  const defs = svgEl('defs');
  const makeMarker = (id, color) => {
    const m = svgEl('marker', {
      id,
      viewBox: '0 0 10 10',
      refX: 8,
      refY: 5,
      markerWidth: 6,
      markerHeight: 6,
      orient: 'auto-start-reverse',
    });
    m.append(svgEl('path', { d: 'M 0 1 L 10 5 L 0 9 z', fill: color }));
    return m;
  };
  defs.append(
    makeMarker('pb-arrow-flow', '#34d399'),
    makeMarker('pb-arrow-read', '#a78bfa'),
    makeMarker('pb-arrow-branch', '#f87171'),
  );
  svg.append(defs);

  const nodeMap = new Map(graph.nodes.map((n) => [n.rawStepIdx, n]));

  for (const edge of graph.edges) {
    const from = nodeMap.get(edge.from);
    const to = nodeMap.get(edge.to);
    if (!from || !to) continue;
    const isFlow = edge.kind === 'flow';
    const x1 = from.x + from.w;
    const y1 = from.y + from.h * (isFlow ? 0.5 : 0.72);
    const x2 = to.x;
    const y2 = to.y + to.h * 0.5;
    const midX = (x1 + x2) * 0.5;
    const d = `M ${x1} ${y1} C ${midX} ${y1}, ${midX} ${y2}, ${x2} ${y2}`;

    const isReadBranch = !isFlow && edge.traversed && from.liveStatus === 'branched';
    const edgeColor = isFlow ? '#34d399' : isReadBranch ? '#a78bfa' : '#f87171';
    const edgeMarker = isFlow
      ? 'url(#pb-arrow-flow)'
      : isReadBranch
        ? 'url(#pb-arrow-read)'
        : 'url(#pb-arrow-branch)';

    const edgeGroup = svgEl('g', {
      class: `pb-chain-edge ${isFlow ? 'flow' : isReadBranch ? 'read-branch' : 'branch'}${edge.traversed ? ' active' : ''}`,
    });
    edgeGroup.append(
      svgEl('path', {
        d,
        fill: 'none',
        stroke: edgeColor,
        'stroke-width': edge.traversed ? 2.8 : 1.4,
        'stroke-dasharray': isFlow ? null : '5 4',
        'stroke-opacity': edge.traversed ? 1 : 0.36,
        'marker-end': edgeMarker,
      }),
    );

    if (!isFlow && edge.label) {
      const lx = (x1 + x2) * 0.5;
      const ly = (y1 + y2) * 0.5 - 6;
      const pillW = Math.max(46, edge.label.length * 10 + 12);
      edgeGroup.append(
        svgEl('rect', {
          x: lx - pillW / 2,
          y: ly - 9,
          width: pillW,
          height: 16,
          rx: 8,
          fill: isReadBranch
            ? 'rgba(76, 29, 149, 0.94)'
            : edge.traversed
              ? 'rgba(185, 28, 28, 0.96)'
              : 'rgba(127, 29, 29, 0.65)',
          stroke: edgeColor,
          'stroke-width': edge.traversed ? 1.3 : 0.8,
        }),
      );
      edgeGroup.append(
        svgEl(
          'text',
          { x: lx, y: ly + 2.5, 'text-anchor': 'middle', class: 'pb-chain-edge-label' },
          edge.label,
        ),
      );
    }
    svg.append(edgeGroup);
  }

  for (const node of graph.nodes) {
    const st = node.liveStatus;
    const strokeColor =
      st === 'blocked'
        ? '#f87171'
        : st === 'branched'
          ? '#a78bfa'
          : st === 'succeeded'
            ? '#34d399'
            : st === 'active'
              ? '#fbbf24'
              : 'rgba(148, 163, 184, 0.28)';
    const fillColor =
      st === 'blocked'
        ? 'rgba(69, 10, 10, 0.72)'
        : st === 'branched'
          ? 'rgba(49, 46, 129, 0.58)'
          : st === 'succeeded'
            ? 'rgba(6, 78, 59, 0.55)'
            : st === 'active'
              ? 'rgba(30, 41, 59, 0.98)'
              : 'rgba(15, 23, 42, 0.78)';

    const g = svgEl('g', {
      class: `pb-chain-node${st ? ` live-${st}` : ''}`,
      transform: `translate(${node.x}, ${node.y})`,
    });

    g.append(
      svgEl('rect', {
        x: 0,
        y: 0,
        width: node.w,
        height: node.h,
        rx: 8,
        fill: fillColor,
        stroke: strokeColor,
        'stroke-width': st ? 2.2 : 1.1,
      }),
    );

    const stepBadge = node.isCounter ? `⚡ 支路 S${node.rawStepIdx + 1}` : `步骤 ${node.rawStepIdx + 1}`;
    g.append(
      svgEl(
        'text',
        { x: 10, y: 16, class: `pb-chain-node-title${node.isCounter ? ' counter' : ''}` },
        stepBadge,
      ),
    );

    // 右上角实时状态徽标
    if (st === 'blocked') {
      const who =
        node.liveBlockerSlot < 10 && typeof slotLabelFn === 'function'
          ? slotLabelFn(node.liveBlockerSlot)
          : '';
      const lbl = `✕ ${BLOCK_REASON_ZH[node.liveBlockReason] || '受阻'}${who ? `(${who})` : ''}`;
      g.append(
        svgEl(
          'text',
          { x: node.w - 8, y: 16, 'text-anchor': 'end', class: 'pb-chain-node-blocked' },
          lbl.length > 13 ? `${lbl.slice(0, 12)}…` : lbl,
        ),
      );
    } else if (st === 'branched') {
      const cue =
        node.liveBlockReason && node.liveBlockReason !== 'none'
          ? BLOCK_REASON_ZH[node.liveBlockReason] || node.liveBlockReason
          : '读防';
      const lbl = `↪ 变招·${cue}`;
      g.append(
        svgEl(
          'text',
          { x: node.w - 8, y: 16, 'text-anchor': 'end', class: 'pb-chain-node-branched' },
          lbl.length > 13 ? `${lbl.slice(0, 12)}…` : lbl,
        ),
      );
    } else if (st === 'succeeded') {
      g.append(
        svgEl('text', { x: node.w - 8, y: 16, 'text-anchor': 'end', class: 'pb-chain-node-stat' }, '✓ 通顺'),
      );
    } else if (st === 'active') {
      g.append(
        svgEl('text', { x: node.w - 8, y: 16, 'text-anchor': 'end', class: 'pb-chain-node-active' }, '● 执行中'),
      );
    } else if (node.funnel && node.funnel.entered > 0) {
      const total = Math.max(1, node.funnel.succeeded + node.funnel.blocked);
      const pct = Math.round((node.funnel.succeeded / total) * 100);
      g.append(
        svgEl(
          'text',
          { x: node.w - 8, y: 16, 'text-anchor': 'end', class: 'pb-chain-node-stat' },
          `${pct}% (${node.funnel.entered})`,
        ),
      );
    }

    const chipLine = node.chips.join(' + ');
    const clippedChip = chipLine.length > 15 ? `${chipLine.slice(0, 14)}…` : chipLine;
    g.append(svgEl('text', { x: 10, y: 35, class: 'pb-chain-node-action' }, clippedChip));

    const condClip = node.condText.length > 17 ? `${node.condText.slice(0, 16)}…` : node.condText;
    g.append(svgEl('text', { x: 10, y: 50, class: 'pb-chain-node-cond' }, condClip));

    if (node.funnel && node.funnel.entered > 0) {
      const total = Math.max(1, node.funnel.succeeded + node.funnel.blocked);
      const okFrac = node.funnel.succeeded / total;
      const barW = node.w - 20;
      g.append(
        svgEl('rect', {
          x: 10,
          y: 59,
          width: barW,
          height: 5,
          rx: 2.5,
          fill: 'rgba(248, 113, 113, 0.78)',
        }),
      );
      g.append(
        svgEl('rect', {
          x: 10,
          y: 59,
          width: Math.round(barW * okFrac),
          height: 5,
          rx: 2.5,
          fill: '#34d399',
        }),
      );
    }

    svg.append(g);
  }

  scrollWrap.append(svg);
  wrap.append(scrollWrap);

  if (funnelCard?.steps?.length) {
    const funnelBar = document.createElement('div');
    funnelBar.className = 'pb-chain-funnel-bar';
    for (const sf of funnelCard.steps) {
      const total = Math.max(1, sf.succeeded + sf.blocked);
      const pct = Math.round((sf.succeeded / total) * 100);
      const blockDetail = topBlockSummary(sf);
      const pill = document.createElement('span');
      pill.className = 'pb-chain-funnel-pill';
      const branchNote = sf.branched > 0 ? `，含变招 ${sf.branched}` : '';
      pill.textContent =
        `步骤 ${sf.step_idx + 1}：通顺 ${sf.succeeded}/${total} (${pct}%${branchNote})` +
        (blockDetail ? ` · 阻塞：${blockDetail}` : '');
      funnelBar.append(pill);
    }
    wrap.append(funnelBar);
  }

  container.replaceChildren(wrap);
}
