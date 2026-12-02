import assert from 'node:assert/strict';
import { test } from 'node:test';
import { readFileSync, readdirSync } from 'node:fs';
import { displayPlayerName } from '../viewer/display-name.js';

test('all authored built-in names lose only their trailing marker in the viewer', () => {
  const configs = new URL('../configs/teams/', import.meta.url);
  for (const file of readdirSync(configs).filter(name => name.endsWith('.toml'))) {
    const matches = [...readFileSync(new URL(file, configs), 'utf8').matchAll(/^player_id = "([^"]+)"\s+display_name = "([^"]+ Arch)"/gm)];
    assert.equal(matches.length, 12, file);
    for (const [, player_id, display_name] of matches) {
      const raw = Object.freeze({ player_id, display_name, jersey_number_code: 100 });
      assert.equal(displayPlayerName(raw), display_name.slice(0, -5));
      assert.deepEqual(raw, { player_id, display_name, jersey_number_code: 100 });
    }
  }
});

test('names with a real Arch surname or substring remain untouched', () => {
  assert.equal(displayPlayerName({ player_id: 'custom_player', display_name: 'Jordan Arch' }), 'Jordan Arch');
  assert.equal(displayPlayerName({ player_id: 'bos_p13', display_name: 'Jordan Arch' }), 'Jordan Arch');
  assert.equal(displayPlayerName({ player_id: 'bos_p01', display_name: 'Arch' }), 'Arch');
  assert.equal(displayPlayerName({ player_id: 'bos_p01', display_name: 'Arch Smith' }), 'Arch Smith');
});
