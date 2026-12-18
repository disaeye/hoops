import test from 'node:test';
import assert from 'node:assert/strict';

import { hitTestPlayerGeom, formatDiagnoseStages } from '../viewer/renderer.js';

test('hitTestPlayerGeom picks closest player within padded radius and returns null outside', () => {
  const geoms = [
    { slot: 0, px: 100, py: 200, drawY: 200, rad: 14, drawRad: 14, team: 'home', jersey: '7', name: 'Brown' },
    { slot: 5, px: 120, py: 200, drawY: 194, rad: 14, drawRad: 16, team: 'away', jersey: '15', name: 'Jokic' },
  ];

  // Exact hit on slot 0
  const hit0 = hitTestPlayerGeom(geoms, 102, 201, 6);
  assert.equal(hit0?.slot, 0);
  assert.equal(hit0?.jersey, '7');

  // Closer to airborne slot 5 (drawY = 194)
  const hit5 = hitTestPlayerGeom(geoms, 122, 193, 6);
  assert.equal(hit5?.slot, 5);
  assert.equal(hit5?.team, 'away');

  // Outside padded radius -> null
  assert.equal(hitTestPlayerGeom(geoms, 300, 300, 6), null);
  assert.equal(hitTestPlayerGeom([], 100, 200, 6), null);
});

test('formatDiagnoseStages maps 5-stage server payload into structured Chinese stages', () => {
  const sample = {
    tick: 120,
    possession_id: 4,
    team_side: 1,
    player_slot: 7,
    player_roster_idx: 17,
    player_name: 'Aaron Gordon',
    stage1_perception: {
      dist_to_rim_m: 3.42,
      openness_m: 1.85,
      rim_corridor_protectors: 1,
      paint_rim_protectors: 2,
      nearest_rim_protector_dist_m: 1.45,
      defender_hip_lag_rad: 0.31,
      shot_clock_ds: 145,
      shot_window_clear: false,
    },
    stage2_situation: {
      role: 'defense',
      shell_role: 'LowMan',
      play_concept: 'FiveOutMotion',
      observed_pnr_coverage: 'Drop',
      on_ball_advantage: 0.42,
      rim_protection_index: 0.78,
      help_rotation_gap: 0.25,
      clock_urgency: 0.30,
    },
    stage3_affordances: {
      mode: 'l3_affordance_utility',
      legal_count: 3,
      top_candidates: [
        { action: 'help_rim', score: 0.912, expected_value: 0.65, spacing_value: 0.20, risk_cost: 0.05, target_slot: 0 },
        { action: 'guard_ball', score: 0.540, expected_value: 0.40, spacing_value: 0.14, risk_cost: 0.0 },
      ],
    },
    stage4_decision: {
      chosen_action: 'help_rim',
      window_state: 'open',
      source: 'l3_utility_fast_path',
      active_intent: 'help_rim',
      cooldown_remaining_ticks: 0,
      commit_ticks: 4,
      elapsed_ticks: 1,
      next_eval_tick: 121,
    },
    stage5_execution: {
      applied_action: null,
      veto_reason: 'out_of_bounds_clamped',
    },
  };

  const stages = formatDiagnoseStages(sample);
  assert.equal(stages.length, 5);
  assert.equal(stages[0].id, 'stage1');
  assert.equal(stages[1].tag, '防守');
  assert.ok(stages[1].items.some(([k, v]) => k.includes('Shell') && v.includes('LowMan')));
  assert.equal(stages[2].candidates.length, 2);
  assert.equal(stages[2].chosenAction, 'help_rim');
  assert.equal(stages[3].tag, '评估开启');
  assert.equal(stages[4].tag, '执行否决');
  assert.equal(stages[4].tagKind, 'veto');
  assert.ok(stages[4].items.some(([, v]) => String(v).includes('out_of_bounds_clamped')));
});
