import assert from 'node:assert/strict';
import { test } from 'node:test';
import { continuousTrack, createCourtLabelMeasurer, drawCourtLabel, measureCourtLabel, placeCourtLabels } from '../viewer/court-labels.js';

const bounds = { w: 390, h: 210, dpr: 1 };
const variant = (text, w, h = 16) => ({ text, w, h });
const label = (id, x, y, variants, priority = 0) => ({ id, x, y, r: 9, variants, priority });
const body = (x, y, r = 9) => ({ x, y, r });
const hitCircle = (r, c) => {
  const x = Math.max(r.x, Math.min(r.x + r.w, c.x));
  const y = Math.max(r.y, Math.min(r.y + r.h, c.y));
  return Math.hypot(x - c.x, y - c.y) < c.r;
};

test('ball, bodies, reserved score area and canvas edges are not obstructed', () => {
  const circles = [body(11, 14), body(14, 41), body(100, 110), body(102, 128, 8), body(94, 150)];
  const labels = [label('handler', 11, 14, [variant('long handler', 120), variant('last name', 50)]),
    label('decision', 102, 110, [variant('value', 80)], 1), label('pass', 94, 140, [variant('chance', 48)], 4)];
  const reserved = [{ x: 72, y: 37, w: 65, h: 59 }];
  const { placed } = placeCourtLabels(labels, bounds, circles, reserved);
  assert(placed.length >= 2);
  for (const r of placed) {
    assert(r.x >= 2 && r.y >= 2 && r.x + r.w <= 388 && r.y + r.h <= 208);
    assert(!circles.some((c) => hitCircle(r, c)));
    for (const b of [...reserved, ...placed.filter((other) => other !== r)]) {
      assert(r.x + r.w <= b.x || b.x + b.w <= r.x || r.y + r.h <= b.y || b.y + b.h <= r.y);
    }
  }
});

test('previous safe orientation wins, including a smaller label rather than a jump', () => {
  const initial = placeCourtLabels([label('p', 130, 75, [variant('surname', 70)])], bounds, [], [{ x: 93, y: 86, w: 74, h: 18 }]);
  assert.equal(initial.slots.get('p'), 1);
  const r = placeCourtLabels([label('p', 130, 75, [variant('surname · action', 120), variant('surname', 50)])], bounds, [], [{ x: 72, y: 45, w: 14, h: 23 }], initial.slots);
  assert.equal(r.slots.get('p'), 1);
  assert.equal(r.placed[0].text, 'surname');
});

test('impossible layout drops overlays instead of covering the court', () => {
  assert.deepEqual(placeCourtLabels([label('p', 10, 10, [variant('too wide', 700)])], bounds, [], []).placed, []);
  assert.deepEqual(placeCourtLabels([label('p', 10, 10, [variant('tiny', 16)])], { w: 30, h: 30, dpr: 1 }, [body(15, 15, 23)], []).placed, []);
});

test('trails stop at gaps, inactive slots, and substitutions even if the same player later returns', () => {
  const f = (tick, roster_idx) => ({ tick, players: [{ roster_idx, x_mm: tick }] });
  const history = [f(20, 0), f(21, 1), f(22, 0), f(23, 0), f(27, 0), f(28, 0)];
  assert.deepEqual(continuousTrack(history.slice(0, 4), 0, 0, 23).map(p => p.x_mm), [22, 23]);
  assert.deepEqual(continuousTrack(history, 0, 0, 28).map(p => p.x_mm), [27, 28]);
  assert.deepEqual(continuousTrack([...history, f(29, 255)], 0, 0, 29), []);
});

test('bounded font metric cache matches direct measurement and invalidates', () => {
  let calls = 0;
  let width = 20;
  const ctx = { save() {}, restore() {}, measureText() { calls += 1; return { width }; } };
  const cache = createCourtLabelMeasurer(ctx, 2);
  const direct = measureCourtLabel(ctx, 'A', '12px sans-serif', 1);
  assert.deepEqual(cache.measure('A', '12px sans-serif', 1), direct);
  assert.deepEqual(cache.measure('A', '12px sans-serif', 1), direct);
  assert.equal(calls, 2);
  cache.measure('A', '12px sans-serif', 2);
  cache.measure('B', '12px sans-serif', 1);
  cache.measure('A', '12px sans-serif', 1);
  assert.equal(calls, 5, 'DPR is a key and bounded eviction remeasures');
  width = 40;
  cache.clear();
  assert.equal(cache.measure('A', '12px sans-serif', 1).w, 48);
  const disabled = createCourtLabelMeasurer(ctx, 0);
  disabled.measure('A', '12px sans-serif', 1);
  disabled.measure('A', '12px sans-serif', 1);
  assert.equal(calls, 8);
});

test('measured glyph extents fit the pill, regardless of the preceding Canvas alignment', () => {
  const recorded = [];
  const ctx = {
    textAlign: 'center', textBaseline: 'middle',
    save() { this.saved = [this.textAlign, this.textBaseline]; },
    restore() { [this.textAlign, this.textBaseline] = this.saved; },
    measureText() { return { width: 78, actualBoundingBoxLeft: 2, actualBoundingBoxRight: 81, actualBoundingBoxAscent: 9, actualBoundingBoxDescent: 4 }; },
    setLineDash() {}, fillRect(...a) { recorded.push(a); },
    fillText(text, x, y) { recorded.push([text,x,y,this.textAlign,this.textBaseline]); },
  };
  const options = measureCourtLabel(ctx, '队友 · EPV', '12px sans-serif', 2);
  drawCourtLabel(ctx, { x: 40, y: 32, color: '#fff', ...options });
  assert.deepEqual(recorded, [[40, 32, 99, 21], ['队友 · EPV', 50, 45, 'left', 'alphabetic']]);
  assert.equal(ctx.textAlign, 'center');
  assert.equal(ctx.textBaseline, 'middle');
});
