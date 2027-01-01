import test from 'node:test';
import assert from 'node:assert/strict';

import {
  buildActionChainGraph,
  resolveLiveChainSnapshot,
  summarizePrimitiveChips,
  topBlockSummary,
} from '../viewer/playbook-chain-graph.js';

const SAMPLE_ACTION = {
  action_id: 'high_pnr',
  min_shot_clock_ds: 60,
  steps: [
    {
      advance_on: { kind: 'screen_planted', timeout_ds: 20 },
      primitives: [
        {
          kind: 'ball_screen',
          handler: 'primary_creator',
          screener: 'rim_runner',
          side: 'toward_middle',
          roll_bias: 0.75,
          pop_bias: 0.25,
        },
      ],
      default_next: 1,
      terminal: false,
      branches: [
        { when: 'defense_switch', next_step: 2 },
      ],
    },
    {
      advance_on: { kind: 'advantage_created', timeout_ds: 20 },
      primitives: [
        { kind: 'ghost_slip', actor: 'rim_runner', beneficiary: 'primary_creator', pop_bias: 0.2 },
      ],
      terminal: true,
      branches: [],
    },
    {
      advance_on: { kind: 'pass_completed', role: 'rim_runner', timeout_ds: 20 },
      primitives: [
        { kind: 'post_seal', actor: 'rim_runner', target: 'primary_creator' },
      ],
      terminal: true,
      branches: [],
    },
  ],
};

test('buildActionChainGraph lays out main flow edges and defensive block branch edges', () => {
  const funnelCard = {
    side: 0,
    action_id: 0,
    play_id: 'high_pnr',
    steps: [
      {
        step_idx: 0,
        entered: 10,
        succeeded: 6,
        blocked: 4,
        blocked_switched: 3,
        blocked_blitzed: 1,
      },
    ],
  };

  const graph = buildActionChainGraph(SAMPLE_ACTION, {
    funnelCard,
    liveState: { step_idx: 0, status: 'blocked', block_reason: 'switched' },
  });

  assert.equal(graph.nodes.length, 3);
  const n0 = graph.nodes.find((n) => n.rawStepIdx === 0);
  const n1 = graph.nodes.find((n) => n.rawStepIdx === 1);
  const n2 = graph.nodes.find((n) => n.rawStepIdx === 2);

  assert.equal(n0.row, 0);
  assert.equal(n1.row, 0);
  assert.equal(n2.row, 1);
  assert.equal(n2.isCounter, true);
  assert.equal(n0.liveStatus, 'blocked');
  assert.equal(n0.liveBlockReason, 'switched');
  assert.equal(n0.funnel.succeeded, 6);

  const flowEdge = graph.edges.find((e) => e.kind === 'flow' && e.from === 0 && e.to === 1);
  const branchEdge = graph.edges.find((e) => e.kind === 'branch' && e.from === 0 && e.to === 2);
  assert.ok(flowEdge, 'must include main flow edge 0 -> 1');
  assert.ok(branchEdge, 'must include counter branch edge 0 -> 2');
  assert.equal(branchEdge.when, 'defense_switch');
});

test('resolveLiveChainSnapshot tracks live flow, blocked branches, backward scrubbing, and cumulative funnel', () => {
  const catalog = { actions: [SAMPLE_ACTION] };
  const events = [
    // Possession 1: step 0 succeeds -> step 1 active
    { tick: 100, possession_id: 1, side: 0, action_id: 0, step_idx: 0, status: 'active', block_reason: 'none', blocker_slot: 255, next_step: 255 },
    { tick: 118, possession_id: 1, side: 0, action_id: 0, step_idx: 0, status: 'succeeded', block_reason: 'none', blocker_slot: 255, next_step: 1 },
    { tick: 118, possession_id: 1, side: 0, action_id: 0, step_idx: 1, status: 'active', block_reason: 'none', blocker_slot: 255, next_step: 255 },
    // Possession 3: step 0 blocked by switch -> branch to step 2
    { tick: 250, possession_id: 3, side: 0, action_id: 0, step_idx: 0, status: 'active', block_reason: 'none', blocker_slot: 255, next_step: 255 },
    { tick: 265, possession_id: 3, side: 0, action_id: 0, step_idx: 0, status: 'blocked', block_reason: 'switched', blocker_slot: 9, next_step: 2 },
    { tick: 265, possession_id: 3, side: 0, action_id: 0, step_idx: 2, status: 'active', block_reason: 'none', blocker_slot: 255, next_step: 255 },
  ];

  // Scrubbed to tick 120 (Possession 1, flow succeeded 0->1)
  const snap1 = resolveLiveChainSnapshot(events, 120, catalog, { possessionSide: 0 });
  assert.equal(snap1.possessionId, 1);
  assert.equal(snap1.stepStates.get(0)?.status, 'succeeded');
  assert.equal(snap1.stepStates.get(1)?.status, 'active');
  assert.ok(snap1.traversedEdges.has('flow:0->1'));
  assert.equal(snap1.traversedEdges.has('branch:0->2'), false);
  assert.equal(snap1.funnelCard.steps[0].entered, 1);
  assert.equal(snap1.funnelCard.steps[0].succeeded, 1);
  assert.equal(snap1.funnelCard.steps[0].blocked, 0);

  // Live at tick 270 (Possession 3, blocked by switch 0->2, cumulative funnel reflects both possessions)
  const snap3 = resolveLiveChainSnapshot(events, 270, catalog, { possessionSide: 0 });
  assert.equal(snap3.possessionId, 3);
  assert.equal(snap3.stepStates.get(0)?.status, 'blocked');
  assert.equal(snap3.stepStates.get(0)?.blockReason, 'switched');
  assert.equal(snap3.stepStates.get(0)?.blockerSlot, 9);
  assert.equal(snap3.stepStates.get(2)?.status, 'active');
  assert.ok(snap3.traversedEdges.has('branch:0->2'));
  assert.equal(snap3.funnelCard.steps[0].entered, 2);
  assert.equal(snap3.funnelCard.steps[0].succeeded, 1);
  assert.equal(snap3.funnelCard.steps[0].blocked, 1);
  assert.equal(snap3.funnelCard.steps[0].blocked_switched, 1);

  // Before any chain event: uses fallbackPlayId cleanly
  const snap0 = resolveLiveChainSnapshot(events, 50, catalog, { fallbackPlayId: 'high_pnr', possessionSide: 0 });
  assert.equal(snap0.action?.action_id, 'high_pnr');
  assert.equal(snap0.latestEvent, null);
  assert.equal(snap0.funnelCard, null);
});

test('summarizePrimitiveChips and topBlockSummary format concise Chinese labels', () => {
  const chips = summarizePrimitiveChips([
    { kind: 'ball_screen', screener: 'hub_big', handler: 'primary_creator' },
    { kind: 'off_ball_screen', screener: 'rim_runner', beneficiary: 'shooter' },
  ]);
  assert.deepEqual(chips, ['挡拆 策应→主控', '无球掩护 内线→射手']);

  const blk = topBlockSummary({
    blocked: 5,
    blocked_switched: 3,
    blocked_denied: 2,
    blocked_dropped: 0,
  });
  assert.equal(blk, '换防×3 · 断传×2');
});

test('resolveLiveChainSnapshot counts branched reads as smooth flow and traverses branch edge', () => {
  const catalog = { actions: [SAMPLE_ACTION] };
  const events = [
    { tick: 100, possession_id: 2, side: 0, action_id: 0, step_idx: 0, status: 'active', block_reason: 'none', blocker_slot: 255, next_step: 255 },
    { tick: 112, possession_id: 2, side: 0, action_id: 0, step_idx: 0, status: 'branched', block_reason: 'switched', blocker_slot: 255, next_step: 2 },
    { tick: 112, possession_id: 2, side: 0, action_id: 0, step_idx: 2, status: 'active', block_reason: 'none', blocker_slot: 255, next_step: 255 },
  ];

  const snap = resolveLiveChainSnapshot(events, 115, catalog, { possessionSide: 0 });
  assert.equal(snap.stepStates.get(0)?.status, 'branched');
  assert.equal(snap.stepStates.get(0)?.blockReason, 'switched');
  assert.ok(snap.traversedEdges.has('branch:0->2'));
  assert.equal(snap.funnelCard.steps[0].entered, 1);
  assert.equal(snap.funnelCard.steps[0].succeeded, 1);
  assert.equal(snap.funnelCard.steps[0].branched, 1);
  assert.equal(snap.funnelCard.steps[0].blocked, 0);
});
