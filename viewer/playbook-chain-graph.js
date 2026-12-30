// 战术链路 DAG 可视化模块（纯原生 SVG + DOM，零外部依赖）。
// 将 CompiledActionTrigger（steps / primitives / advance_on / branches）渲染为
// “物理通顺（实线）vs 防守阻塞分支（虚线）”交互式链路图，并支持逐环漏斗与实时状态叠加。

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
 * 纯函数：将战术动作定义编译为可渲染的 DAG 布局模型（节点坐标 + 通顺/遇阻有向边）。
 * 可在浏览器和 Node.js 单测环境中直接调用。
 */
export function buildActionChainGraph(action, { funnelCard = null, liveState = null } = {}) {
  const steps = action?.steps ?? [];
  if (!steps.length) {
    return { nodes: [], edges: [], width: 320, height: 110, branches: [] };
  }

  const branches = enumerateActionBranches(action);
  const mainPath = branches[0]?.stepIndices ?? [0];
  const funnelByStep = new Map();
  for (const sf of funnelCard?.steps ?? []) {
    funnelByStep.set(sf.step_idx, sf);
  }

  const NODE_W = 166;
  const NODE_H = 74;
  const COL_GAP = 56;
  const ROW_GAP = 34;
  const PAD_X = 16;
  const PAD_Y = 18;

  const placed = new Map(); // rawStepIdx -> { col, row, branchIdx, pathStepIdx, isCounter }
  for (let i = 0; i < mainPath.length; i++) {
    const rawIdx = mainPath[i];
    if (!placed.has(rawIdx)) {
      placed.set(rawIdx, {
        col: i,
        row: 0,
        branchIdx: 0,
        pathStepIdx: i,
        isCounter: false,
      });
    }
  }

  let nextRow = 1;
  for (let bIdx = 1; bIdx < branches.length; bIdx++) {
    const br = branches[bIdx];
    let assignedRow = null;
    for (let pIdx = 0; pIdx < br.stepIndices.length; pIdx++) {
      const rawIdx = br.stepIndices[pIdx];
      if (placed.has(rawIdx)) continue;
      if (assignedRow === null) {
        assignedRow = nextRow++;
      }
      placed.set(rawIdx, {
        col: pIdx,
        row: assignedRow,
        branchIdx: bIdx,
        pathStepIdx: pIdx,
        isCounter: true,
      });
    }
  }

  // 兜底：若存在孤立步骤未在默认路径枚举中，追加到末行
  for (let rawIdx = 0; rawIdx < steps.length; rawIdx++) {
    if (!placed.has(rawIdx)) {
      placed.set(rawIdx, {
        col: 0,
        row: nextRow++,
        branchIdx: 0,
        pathStepIdx: 0,
        isCounter: true,
      });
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
    const liveMatch = liveState && liveState.step_idx === rawIdx ? liveState : null;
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
      liveStatus: liveMatch?.status ?? null,
      liveBlockReason: liveMatch?.block_reason ?? null,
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

    // 1. 主线通顺边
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
          });
        }
      }
    }

    // 2. 遇阻防守反制分支边
    for (const br of st.branches ?? []) {
      const toIdx = br.next_step;
      if (toIdx === null || toIdx === undefined || toIdx === 255 || !nodeMap.has(toIdx)) {
        continue;
      }
      const key = `branch:${rawIdx}->${toIdx}:${br.when}`;
      if (!edgeKeys.has(key)) {
        edgeKeys.add(key);
        edges.push({
          kind: 'branch',
          from: rawIdx,
          to: toIdx,
          label: BRANCH_LABELS_ZH[br.when] || br.when,
          when: br.when,
        });
      }
    }
  }

  const width = Math.max(360, PAD_X * 2 + (maxCol + 1) * NODE_W + maxCol * COL_GAP);
  const height = Math.max(112, PAD_Y * 2 + (maxRow + 1) * NODE_H + maxRow * ROW_GAP);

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
 * 将战术链路 DAG 渲染进指定容器，并绑定点击节点回调以联动左侧半场战术板。
 */
export function renderActionChainGraph(
  container,
  action,
  {
    activeBranchIdx = 0,
    activePathStep = 'all',
    funnelCard = null,
    liveState = null,
    onSelectNode = null,
  } = {},
) {
  if (!container) return;
  const graph = buildActionChainGraph(action, { funnelCard, liveState });
  if (!graph.nodes.length) {
    container.replaceChildren();
    return;
  }

  const activeBranch = graph.branches[activeBranchIdx] ?? graph.branches[0];
  const activeStepSet = new Set(activeBranch?.stepIndices ?? []);
  const selectedRawIdx =
    activePathStep === 'all' || activePathStep === null || activePathStep === undefined
      ? null
      : (activeBranch?.stepIndices?.[Number(activePathStep)] ?? null);

  const panel = document.createElement('div');
  panel.className = 'pb-chain-panel';

  const header = document.createElement('div');
  header.className = 'pb-chain-header';
  const title = document.createElement('span');
  title.className = 'pb-chain-title';
  title.textContent = '战术链路图（点击节点联动球场）';
  const legend = document.createElement('div');
  legend.className = 'pb-chain-legend';
  legend.innerHTML =
    '<span class="pb-chain-leg-item"><i class="pb-chain-dot flow"></i>通顺推进</span>' +
    '<span class="pb-chain-leg-item"><i class="pb-chain-dot block"></i>遇阻分支</span>';
  header.append(title, legend);
  panel.append(header);

  const scrollWrap = document.createElement('div');
  scrollWrap.className = 'pb-chain-svg-wrap';

  const svg = svgEl('svg', {
    class: 'pb-chain-svg',
    viewBox: `0 0 ${graph.width} ${graph.height}`,
    width: graph.width,
    height: graph.height,
    role: 'img',
    'aria-label': '战术执行与遇阻分支链路图',
  });

  // 箭头定义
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
    makeMarker('pb-arrow-branch', '#f87171'),
  );
  svg.append(defs);

  const nodeMap = new Map(graph.nodes.map((n) => [n.rawStepIdx, n]));

  // 绘制有向边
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

    const onActivePath = activeStepSet.has(edge.from) && activeStepSet.has(edge.to);
    const edgeGroup = svgEl('g', {
      class: `pb-chain-edge ${isFlow ? 'flow' : 'branch'}${onActivePath ? ' active' : ''}`,
    });
    edgeGroup.append(
      svgEl('path', {
        d,
        fill: 'none',
        stroke: isFlow ? '#34d399' : '#f87171',
        'stroke-width': onActivePath ? 2.4 : 1.6,
        'stroke-dasharray': isFlow ? null : '5 4',
        'stroke-opacity': onActivePath ? 0.95 : 0.48,
        'marker-end': isFlow ? 'url(#pb-arrow-flow)' : 'url(#pb-arrow-branch)',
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
          fill: 'rgba(127, 29, 29, 0.92)',
          stroke: '#f87171',
          'stroke-width': 0.9,
        }),
      );
      edgeGroup.append(
        svgEl(
          'text',
          {
            x: lx,
            y: ly + 2.5,
            'text-anchor': 'middle',
            class: 'pb-chain-edge-label',
          },
          edge.label,
        ),
      );
    }
    svg.append(edgeGroup);
  }

  // 绘制节点卡片
  for (const node of graph.nodes) {
    const inActiveBranch = activeStepSet.has(node.rawStepIdx);
    const isSelected = selectedRawIdx === node.rawStepIdx;
    const strokeColor =
      node.liveStatus === 'blocked'
        ? '#f87171'
        : node.liveStatus === 'succeeded'
          ? '#34d399'
          : isSelected
            ? '#fbbf24'
            : inActiveBranch
              ? '#38bdf8'
              : 'rgba(148, 163, 184, 0.35)';

    const g = svgEl('g', {
      class: `pb-chain-node${inActiveBranch ? ' in-path' : ''}${isSelected ? ' selected' : ''}${node.liveStatus ? ` live-${node.liveStatus}` : ''}`,
      transform: `translate(${node.x}, ${node.y})`,
      tabindex: '0',
      role: 'button',
      'aria-label': `步骤 ${node.rawStepIdx + 1}: ${node.chips.join(' ')}`,
    });

    g.append(
      svgEl('rect', {
        x: 0,
        y: 0,
        width: node.w,
        height: node.h,
        rx: 8,
        fill: isSelected ? 'rgba(30, 41, 59, 0.98)' : 'rgba(15, 23, 42, 0.9)',
        stroke: strokeColor,
        'stroke-width': isSelected || node.liveStatus ? 2.2 : 1.2,
      }),
    );

    const stepBadge = node.isCounter ? `⚡ 支路 S${node.rawStepIdx + 1}` : `步骤 ${node.rawStepIdx + 1}`;
    g.append(
      svgEl(
        'text',
        { x: 10, y: 17, class: `pb-chain-node-title${node.isCounter ? ' counter' : ''}` },
        stepBadge,
      ),
    );

    const chipLine = node.chips.join(' + ');
    const clippedChip = chipLine.length > 15 ? `${chipLine.slice(0, 14)}…` : chipLine;
    g.append(svgEl('text', { x: 10, y: 36, class: 'pb-chain-node-action' }, clippedChip));

    const condClip = node.condText.length > 17 ? `${node.condText.slice(0, 16)}…` : node.condText;
    g.append(svgEl('text', { x: 10, y: 52, class: 'pb-chain-node-cond' }, condClip));

    // 若有赛后/实时逐环漏斗统计，在节点底部绘制绿/红通顺阻塞进度条
    if (node.funnel && node.funnel.entered > 0) {
      const total = Math.max(1, node.funnel.succeeded + node.funnel.blocked);
      const okFrac = node.funnel.succeeded / total;
      const barW = node.w - 20;
      g.append(
        svgEl('rect', {
          x: 10,
          y: 61,
          width: barW,
          height: 5,
          rx: 2.5,
          fill: 'rgba(248, 113, 113, 0.78)',
        }),
      );
      g.append(
        svgEl('rect', {
          x: 10,
          y: 61,
          width: Math.round(barW * okFrac),
          height: 5,
          rx: 2.5,
          fill: '#34d399',
        }),
      );
      const pct = Math.round(okFrac * 100);
      g.append(
        svgEl(
          'text',
          { x: node.w - 10, y: 17, 'text-anchor': 'end', class: 'pb-chain-node-stat' },
          `${pct}% (${node.funnel.entered})`,
        ),
      );
    } else if (node.liveStatus === 'blocked' && node.liveBlockReason) {
      g.append(
        svgEl(
          'text',
          { x: node.w - 10, y: 17, 'text-anchor': 'end', class: 'pb-chain-node-blocked' },
          `❌ ${BLOCK_REASON_ZH[node.liveBlockReason] || node.liveBlockReason}`,
        ),
      );
    }

    const triggerSelect = () => {
      if (typeof onSelectNode !== 'function') return;
      // 查找该节点所在的最佳分支与步序号
      let targetBranchIdx = activeBranchIdx;
      let targetPathStep = activeBranch?.stepIndices?.indexOf(node.rawStepIdx) ?? -1;
      if (targetPathStep < 0) {
        targetBranchIdx = node.branchIdx;
        targetPathStep = node.pathStepIdx;
      }
      onSelectNode({
        branchIdx: targetBranchIdx,
        pathStepIdx: targetPathStep,
        rawStepIdx: node.rawStepIdx,
      });
    };
    g.addEventListener('click', triggerSelect);
    g.addEventListener('keydown', (ev) => {
      if (ev.key === 'Enter' || ev.key === ' ') {
        ev.preventDefault();
        triggerSelect();
      }
    });

    svg.append(g);
  }

  scrollWrap.append(svg);
  panel.append(scrollWrap);

  // 若存在本场逐环漏斗统计，展示紧凑文字漏斗条
  if (funnelCard?.steps?.length) {
    const funnelBar = document.createElement('div');
    funnelBar.className = 'pb-chain-funnel-bar';
    for (const sf of funnelCard.steps) {
      const total = Math.max(1, sf.succeeded + sf.blocked);
      const pct = Math.round((sf.succeeded / total) * 100);
      const blockDetail = topBlockSummary(sf);
      const pill = document.createElement('span');
      pill.className = 'pb-chain-funnel-pill';
      pill.textContent =
        `步骤 ${sf.step_idx + 1}：通顺 ${sf.succeeded}/${total} (${pct}%)` +
        (blockDetail ? ` · 阻塞：${blockDetail}` : '');
      funnelBar.append(pill);
    }
    panel.append(funnelBar);
  }

  container.replaceChildren(panel);
}
