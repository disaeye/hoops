import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { test } from 'node:test';
import { DEFENSE_RULE_LABELS, activeDefenseLabel } from '../viewer/defense-labels.js';

const frame = { tick: 85, game_phase: 1, possession_side: 0 };
const debug = { tick: 85, active_def_rule_idx: 4 };
function header(id) {
  return { stream_visibility: 'AuthoritativeFull', def_dict: [[4, id]] };
}

test('every compiled defense rule has a distinct Chinese HUD label, not a plan ID', () => {
  const dir = new URL('../configs/defenses/', import.meta.url);
  const ids = [...new Set(readdirSync(dir).filter(p => p.endsWith('.toml')).flatMap(path => {
    const text = readFileSync(new URL(path, dir), 'utf8');
    return [...text.matchAll(/^rule_id = "([^"]+)"$/gm)].map(m => m[1]);
  }))].sort();
  // The same rule ID can be reused by multiple plans; the HUD is keyed by ID.
  assert.deepEqual(Object.keys(DEFENSE_RULE_LABELS).sort(), ids);
  const zh = ids.map(id => activeDefenseLabel(frame, debug, header(id), true).label);
  assert.equal(new Set(zh).size, ids.length);
  assert(zh.every(v => /\p{Script=Han}/u.test(v) && !v.includes('_')));
});

test('unknown, missing index and no active rule are distinct from a configured defense scheme', () => {
  assert.equal(activeDefenseLabel(frame, debug, header('future_rule'), true).label, '未识别规则');
  assert.equal(activeDefenseLabel(frame, debug, header('switch_all'), true).label, '未识别规则');
  assert.equal(activeDefenseLabel(frame, { ...debug, active_def_rule_idx: 7 }, header('switch_like_size'), true).label, '未识别规则');
  assert.equal(activeDefenseLabel(frame, { ...debug, active_def_rule_idx: 0xffff }, header('switch_like_size'), true).label, '无专项规则');
});

test('dead ball, missing or stale debug, public archive and disabled overlay do not show an old rule', () => {
  const archive = header('switch_like_size');
  for (const phase of [0, 2, 3, 4, 5, 6, 7, 8, 9, 10]) assert.equal(activeDefenseLabel({ ...frame, game_phase: phase }, debug, archive, true), null);
  assert.equal(activeDefenseLabel(frame, null, archive, true), null);
  assert.equal(activeDefenseLabel({ ...frame, tick: 86 }, debug, archive, true), null);
  assert.equal(activeDefenseLabel(frame, debug, { ...archive, stream_visibility: 'PublicOnly' }, true), null);
  assert.equal(activeDefenseLabel(frame, debug, archive, false), null);
});
