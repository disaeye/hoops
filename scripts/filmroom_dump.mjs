// Film-room helper (not a gate): decode a hoops-cli `run` export's RawStream with the
// viewer's own codec and dump a tick-indexed JSON of public frames + events.
// Usage: node scripts/filmroom_dump.mjs <run-dir> <out.json> [from_tick] [to_tick]
import { readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { decodeHps1Header, decodeRawStream } from '../viewer/codec.js';

const [dir, out, from = '0', to = '999999'] = process.argv.slice(2);
const header = decodeHps1Header(readFileSync(join(dir, 'header.hps1')));
const { frames, events } = decodeRawStream(readFileSync(join(dir, 'stream.hrw1')), header);
const f0 = +from, f1 = +to;
writeFileSync(out, JSON.stringify({
  header: { rule: header.rule_id ?? null, roster: header.roster },
  frames: frames.filter((f) => f.tick >= f0 && f.tick <= f1),
  events: events.filter((e) => e.tick >= f0 && e.tick <= f1),
}));
console.log(`frames=${frames.length} events=${events.length} roster=${header.roster.length}`);
