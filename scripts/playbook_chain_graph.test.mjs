import test from 'node:test';
import assert from 'node:assert/strict';

import {
  buildActionChainGraph,
  summarizePrimitiveChips,
  topBlockSummary,
} from '../viewer/playbook-chain-graph.js';

test('buildActionChainGraph lays out main flow edges and defensive block branch edges', () => {
  const sampleAction = {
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

  const graph = buildActionChainGraph(sampleAction, {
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
