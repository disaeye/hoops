import assert from 'node:assert/strict';
import fs from 'node:fs';
import { test } from 'node:test';
import {
  BLIND_PACK_SCHEMA,
  assignBlindSlots,
  buildPublicPackSummary,
  buildVerdictPayload,
  computeDiagnostics,
  computePackWindow,
  decodeArchiveBytes,
  indexSidecars,
  mergeTimelineMarkers,
  parseBlindPackManifest,
  sliceStream,
} from '../viewer/blind-test.js';

function makeFrame(tick, opts = {}) {
  const players = Array.from({ length: 10 }, (_, idx) => ({
    roster_idx: idx,
    vx_dm_s: opts.vx_dm_s ?? 20,
    vy_dm_s: opts.vy_dm_s ?? 0,
  }));
  return {
    tick,
    game_phase: opts.game_phase ?? 1,
    score_home: opts.score_home ?? 0,
    score_away: opts.score_away ?? 0,
    players,
  };
}

test('parseBlindPackManifest validates hoops_blind_pack_v1 and rejects invalid manifests', () => {
  const valid = parseBlindPackManifest(JSON.stringify({
    schema: BLIND_PACK_SCHEMA,
    pack_id: '0123456789abcdef',
    match: { rule: 'nba', home: 'boston_five_out', away: 'mile_high_hub', seed: 42 },
    default_window: { start_tick: 90, end_tick: 270 },
    first_hash_difference_tick: 120,
    entries: [
      {
        slot_id: 'slot_0',
        file: 'slot_0.hframes.zst',
        reveal_label: 'baseline_v1',
        git_rev: 'abc1234',
        policy_override: 'configs/policies/legacy.toml',
        output_sha256: 'a'.repeat(64),
      },
      {
        slot_id: 'slot_1',
        file: 'slot_1.hframes.zst',
        reveal_label: 'candidate_v2',
        git_rev: 'abc1234',
        policy_override: 'configs/policies/scripted_on_ball.toml',
        output_sha256: 'b'.repeat(64),
      },
    ],
  }));

  assert.equal(valid.schema, 'hoops_blind_pack_v1');
  assert.equal(valid.entries.length, 2);
  assert.equal(valid.entries[0].reveal_label, 'baseline_v1');
  assert.equal(valid.first_hash_difference_tick, 120);

  assert.throws(() => parseBlindPackManifest({ schema: 'wrong', entries: [] }), /schema/);
  assert.throws(() => parseBlindPackManifest({ schema: BLIND_PACK_SCHEMA, entries: [{ slot_id: 'slot_0', file: 'a.zst' }] }), /恰好 2 个/);
  assert.throws(() => parseBlindPackManifest({
    schema: BLIND_PACK_SCHEMA,
    entries: [{ slot_id: '', file: 'a.zst' }, { slot_id: 'slot_1', file: 'b.zst' }],
  }), /slot_id/);
});

test('computePackWindow prefers default_window and falls back to [diff-30, diff+150]', () => {
  assert.deepEqual(
    computePackWindow({ default_window: { start_tick: 50, end_tick: 200 }, first_hash_difference_tick: 100 }),
    { start_tick: 50, end_tick: 200 },
  );
  assert.deepEqual(
    computePackWindow({ default_window: null, first_hash_difference_tick: 120 }),
    { start_tick: 90, end_tick: 270 },
  );
  assert.deepEqual(
    computePackWindow({ default_window: null, first_hash_difference_tick: 12 }),
    { start_tick: 0, end_tick: 162 },
  );
  assert.deepEqual(
    computePackWindow({ default_window: null, first_hash_difference_tick: null }),
    { start_tick: null, end_tick: null },
  );
});

test('buildPublicPackSummary strictly blinds reveal_label, git_rev, policy_override, and output_sha256', () => {
  const manifest = parseBlindPackManifest({
    schema: BLIND_PACK_SCHEMA,
    pack_id: 'deadbeef00112233',
    match: { rule: 'nba', home: 'boston_five_out', away: 'mile_high_hub', seed: 7 },
    default_window: null,
    first_hash_difference_tick: 80,
    entries: [
      {
        slot_id: 'slot_0',
        file: 'slot_0.hframes.zst',
        reveal_label: 'SECRET_BASELINE_TAG',
        git_rev: '9999aaa',
        policy_override: 'secret_policy_a.toml',
        output_sha256: '1'.repeat(64),
      },
      {
        slot_id: 'slot_1',
        file: 'slot_1.hframes.zst',
        reveal_label: 'SECRET_CANDIDATE_TAG',
        git_rev: '8888bbb',
        policy_override: 'secret_policy_b.toml',
        output_sha256: '2'.repeat(64),
      },
    ],
  });

  const pub = buildPublicPackSummary(manifest);
  const serialized = JSON.stringify(pub);
  assert.ok(!serialized.includes('SECRET_BASELINE_TAG'));
  assert.ok(!serialized.includes('SECRET_CANDIDATE_TAG'));
  assert.ok(!serialized.includes('9999aaa'));
  assert.ok(!serialized.includes('secret_policy_a.toml'));
  assert.ok(!serialized.includes('1'.repeat(64)));
  assert.deepEqual(pub.slots, [
    { slot_id: 'slot_0', file: 'slot_0.hframes.zst' },
    { slot_id: 'slot_1', file: 'slot_1.hframes.zst' },
  ]);
  assert.deepEqual(pub.default_window, { start_tick: 50, end_tick: 230 });
});

test('assignBlindSlots swaps tracks deterministically according to swap flag', () => {
  const s0 = { label: 'track0' };
  const s1 = { label: 'track1' };
  assert.deepEqual(assignBlindSlots(s0, s1, false), { blindA: s0, blindB: s1, swapped: false });
  assert.deepEqual(assignBlindSlots(s0, s1, true), { blindA: s1, blindB: s0, swapped: true });
});

test('computeDiagnostics counts live steals, blocks, OOB violations (rule_code===1 only), and fouls', () => {
  const stream = {
    frames: [makeFrame(10, { score_home: 0 }), makeFrame(11, { score_home: 3 })],
    events: [
      { tick: 10, payload: { ShotReleased: {} } },
      { tick: 10, payload: { ShotResolved: { points_awarded: 0, is_blocked: 1 } } },
      { tick: 11, payload: { ShotReleased: {} } },
      { tick: 11, payload: { ShotResolved: { points_awarded: 3, is_blocked: 0 } } },
      { tick: 10, payload: { TurnoverCommitted: { is_live_steal: 1 } } },
      { tick: 11, payload: { TurnoverCommitted: { is_live_steal: 0 } } },
      { tick: 10, payload: { ViolationTriggered: { rule_code: 1 } } },
      { tick: 11, payload: { ViolationTriggered: { rule_code: 2 } } },
      { tick: 11, payload: { ViolationTriggered: { rule_code: 6 } } },
      { tick: 10, payload: { RefereeInitialCall: { ruling_id: 1 } } },
      { tick: 10, payload: { FoulAssessedRecord: { ruling_id: 1 } } },
      { tick: 11, payload: { FoulAssessedRecord: { ruling_id: 2 } } },
    ],
  };
  const diag = computeDiagnostics(stream);
  assert.equal(diag.shots_released, 2);
  assert.equal(diag.shots_made, 1);
  assert.equal(diag.three_pt_made, 1);
  assert.equal(diag.blocks, 1);
  assert.equal(diag.turnovers, 2);
  assert.equal(diag.live_steals, 1);
  assert.equal(diag.oob_violations, 1);
  assert.equal(diag.fouls, 2);

  // Fallback to RefereeInitialCall when FoulAssessedRecord is absent
  const fallbackDiag = computeDiagnostics({
    frames: [makeFrame(1)],
    events: [{ tick: 1, payload: { RefereeInitialCall: { ruling_id: 9 } } }],
  });
  assert.equal(fallbackDiag.fouls, 1);
});

test('sliceStream preserves and indexes coach sidecars by side within tick window', () => {
  const raw = {
    label: 'test',
    sourceType: 'local_file',
    meta: {},
    header: {},
    frames: [makeFrame(10), makeFrame(11), makeFrame(12)],
    events: [],
    sidecars: [
      { tick: 9, side: 0, handler_slot: 0 },
      { tick: 10, side: 0, handler_slot: 1 },
      { tick: 10, side: 1, handler_slot: 2 },
      { tick: 11, side: 0, handler_slot: 3 },
      { tick: 13, side: 1, handler_slot: 4 },
    ],
  };
  const sliced = sliceStream(raw, 10, 11);
  assert.equal(sliced.sidecars.length, 3);
  assert.equal(sliced.sidecarsBySide[0].get(10)?.handler_slot, 1);
  assert.equal(sliced.sidecarsBySide[0].get(11)?.handler_slot, 3);
  assert.equal(sliced.sidecarsBySide[1].get(10)?.handler_slot, 2);
  assert.equal(sliced.sidecarsBySide[0].has(9), false);
  assert.equal(indexSidecars(null)[0].size, 0);
});

test('mergeTimelineMarkers aligns and deduplicates events from both streams', () => {
  const a = {
    frames: [makeFrame(100), makeFrame(101), makeFrame(102), makeFrame(103)],
    events: [
      { tick: 101, payload: { ShotResolved: { points_awarded: 2, scorer_team: 0 } } },
      { tick: 102, payload: { TurnoverCommitted: { is_live_steal: 1 } } },
    ],
  };
  const b = {
    frames: [makeFrame(100), makeFrame(101), makeFrame(102), makeFrame(103)],
    events: [
      { tick: 101, payload: { ShotResolved: { points_awarded: 3, scorer_team: 1 } } },
      { tick: 103, payload: { RefereeInitialCall: { ruling_id: 1 } } },
    ],
  };
  const markers = mergeTimelineMarkers(a, b, 4);
  assert.deepEqual(markers, [
    { index: 1, kind: 'score', pts: 3 },
    { index: 2, kind: 'turnover', pts: 0 },
    { index: 3, kind: 'foul', pts: 0 },
  ]);
});

test('buildVerdictPayload writes behavior_observations, blind_pack, and enhanced diagnostics', () => {
  const blindA = {
    label: 'baseline',
    sourceType: 'blind_pack',
    meta: { slot_id: 'slot_0', git_rev: 'abc1234', policy_override: null },
    frames: [makeFrame(0), makeFrame(1)],
    events: [{ tick: 1, payload: { TurnoverCommitted: { is_live_steal: 1 } } }],
  };
  const blindB = {
    label: 'candidate',
    sourceType: 'blind_pack',
    meta: { slot_id: 'slot_1', git_rev: 'abc1234', policy_override: 'scripted.toml' },
    frames: [makeFrame(0), makeFrame(1)],
    events: [{ tick: 1, payload: { ShotResolved: { points_awarded: 0, is_blocked: 1 } } }],
  };
  const payload = buildVerdictPayload({
    roundId: 1,
    tickWindow: { start_tick: 0, end_tick: 1 },
    choice: 'b_better',
    checklist: ['持球意图清晰', '掩护产生有效阻挡'],
    behaviorObservations: {
      clear_ball_handler_intent: true,
      effective_screen_separation: true,
      timely_help_rotation: false,
      no_aimless_backtrack: false,
    },
    notes: 'B 掩护后分球更果断',
    blindA,
    blindB,
    pack: { pack_id: '1234567890abcdef', match: { seed: 42 }, first_hash_difference_tick: 1 },
  });

  assert.equal(payload.schema, 'hoops_blind_test_verdict_v1');
  assert.equal(payload.verdict.preferred_source_label, 'candidate');
  assert.equal(payload.verdict.behavior_observations.clear_ball_handler_intent, true);
  assert.equal(payload.verdict.behavior_observations.timely_help_rotation, false);
  assert.equal(payload.diagnostics.A.live_steals, 1);
  assert.equal(payload.diagnostics.B.blocks, 1);
  assert.equal(payload.blind_pack.pack_id, '1234567890abcdef');
});

test('blind-test.html aligns with Wave D classes, controls, and structured checks', () => {
  const html = fs.readFileSync(new URL('../viewer/blind-test.html', import.meta.url), 'utf8');
  assert.ok(!html.includes('topbar-meta'), 'legacy .topbar-meta must be removed');
  assert.ok(html.includes('class="topbar-left"'), 'must use Wave D .topbar-left');
  assert.ok(html.includes('id="timeline-markers"'), 'must include #timeline-markers');
  assert.ok(html.includes('value="4">4×'), 'must include 4x speed option');
  assert.ok(html.includes('id="btn-tactical-overlays"'), 'must include tactical overlays toggle');
  assert.ok(html.includes('data-key="clear_ball_handler_intent"'));
  assert.ok(html.includes('data-key="effective_screen_separation"'));
  assert.ok(html.includes('data-key="timely_help_rotation"'));
  assert.ok(html.includes('data-key="no_aimless_backtrack"'));
});

test('decodeArchiveBytes never leaks reveal_label on empty frames or decode errors in blind_pack mode', async () => {
  const hsadBytes = new Uint8Array([0x48, 0x53, 0x41, 0x44, 0, 0, 0, 0]);
  const secretLabel = 'SECRET_CANDIDATE_V2';

  await assert.rejects(
    () => decodeArchiveBytes(
      hsadBytes,
      secretLabel,
      'blind_pack',
      { slot_id: 'slot_0', reveal_label: secretLabel },
      { decodeSoa: () => ({ header: {}, frames: [], events: [], sidecars: [] }) },
    ),
    (err) => {
      assert.ok(err.message.includes('slot_0'), `expected slot_0 in error: ${err.message}`);
      assert.ok(!err.message.includes(secretLabel), `reveal_label leaked in error: ${err.message}`);
      return true;
    },
  );

  await assert.rejects(
    () => decodeArchiveBytes(
      new Uint8Array([1, 2, 3, 4]),
      secretLabel,
      'blind_pack',
      { slot_id: 'slot_1', reveal_label: secretLabel },
    ),
    (err) => {
      assert.ok(err.message.includes('slot_1'), `expected slot_1 in error: ${err.message}`);
      assert.ok(!err.message.includes(secretLabel), `reveal_label leaked in error: ${err.message}`);
      return true;
    },
  );

  const okStream = await decodeArchiveBytes(
    hsadBytes,
    'slot_0',
    'blind_pack',
    { slot_id: 'slot_0', reveal_label: secretLabel },
    { decodeSoa: () => ({ header: { home_team_id: 'h', away_team_id: 'a' }, frames: [makeFrame(0)], events: [], sidecars: [] }) },
  );
  assert.equal(okStream.label, secretLabel);
});
