import assert from 'node:assert/strict';
import { readdirSync } from 'node:fs';
import { test } from 'node:test';
import {
  ACTION_NAMES_ZH,
  SPACING_NAMES_ZH,
  READ_SET_NAMES_ZH,
  DEFENSE_NAMES_ZH,
} from '../viewer/tactics-ui.js';
import {
  findPrevPossessionIndex,
  findNextPossessionIndex,
} from '../viewer/watch-controls.js';

function stemIds(relDir) {
  const dir = new URL(relDir, import.meta.url);
  return readdirSync(dir)
    .filter((f) => f.endsWith('.toml'))
    .map((f) => f.replace(/\.toml$/, ''))
    .sort();
}

test('every compiled action, spacing, offense read set, and defense has a Chinese UI label', () => {
  for (const [label, dir, dict] of [
    ['actions', '../configs/actions/', ACTION_NAMES_ZH],
    ['spacings', '../configs/spacings/', SPACING_NAMES_ZH],
    ['offense_reads', '../configs/offense_reads/', READ_SET_NAMES_ZH],
    ['defenses', '../configs/defenses/', DEFENSE_NAMES_ZH],
  ]) {
    const ids = stemIds(dir);
    for (const id of ids) {
      assert.ok(Object.hasOwn(dict, id), `missing ${label} Chinese label for ${id}`);
      assert.match(dict[id], /\p{Script=Han}/u, `${label}.${id} should contain Chinese label`);
    }
  }
});

test('possession jump helpers navigate cleanly across possession flips and dead balls', () => {
  const frames = [
    { possession_side: 0 }, // 0
    { possession_side: 0 }, // 1
    { possession_side: 2 }, // 2 (dead/contested)
    { possession_side: 1 }, // 3
    { possession_side: 1 }, // 4
    { possession_side: 0 }, // 5
  ];
  assert.equal(findNextPossessionIndex(frames, 0), 3);
  assert.equal(findNextPossessionIndex(frames, 3), 5);
  assert.equal(findNextPossessionIndex(frames, 5), 5);
  assert.equal(findPrevPossessionIndex(frames, 5), 3);
  assert.equal(findPrevPossessionIndex(frames, 3), 2);
  assert.equal(findPrevPossessionIndex(frames, 0), 0);
});
