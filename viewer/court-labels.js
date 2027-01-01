const offsets = [
  (w, _h, r, d) => [-w / 2, r + 3 * d],
  (w, h, r, d) => [-w / 2, -r - h - 5 * d],
  (_w, h, r, d) => [r + 4 * d, -h / 2],
  (w, h, r, d) => [-r - w - 4 * d, -h / 2],
  (w, h, r, d) => [-w / 2, r + h + 7 * d],
  (w, h, r, d) => [-w / 2, -r - h * 2 - 9 * d],
];

function intersects(a, b, pad) {
  return a.x < b.x + b.w + pad && a.x + a.w + pad > b.x
    && a.y < b.y + b.h + pad && a.y + a.h + pad > b.y;
}

function touchesCircle(rect, circle, pad) {
  const x = Math.max(rect.x, Math.min(circle.x, rect.x + rect.w));
  const y = Math.max(rect.y, Math.min(circle.y, rect.y + rect.h));
  return (x - circle.x) ** 2 + (y - circle.y) ** 2 < (circle.r + pad) ** 2;
}

export function placeCourtLabels(labels, bounds, circles, reserved, previous = new Map()) {
  const { w, h, dpr } = bounds;
  const placed = [];
  const slots = new Map();
  const padding = 2 * dpr;
  const blockers = [...reserved];
  for (const label of [...labels].sort((a, b) => a.priority - b.priority)) {
    const remembered = previous.get(label.id);
    const order = [...offsets.keys()];
    if (remembered !== undefined && order.includes(remembered)) order.unshift(...order.splice(remembered, 1));
    const find = (variant, indices) => {
      if (variant.w > w - 2 * padding || variant.h > h - 2 * padding) return null;
      for (const index of indices) {
        const [dx, dy] = offsets[index](variant.w, variant.h, label.r, dpr);
        const rect = {
          x: Math.max(padding, Math.min(w - variant.w - padding, label.x + dx)),
          y: Math.max(padding, Math.min(h - variant.h - padding, label.y + dy)),
          w: variant.w, h: variant.h,
        };
        if (blockers.some((other) => intersects(rect, other, padding))
          || circles.some((circle) => touchesCircle(rect, circle, padding))) continue;
        return { ...label, ...variant, ...rect, index };
      }
      return null;
    };
    let result = null;
    if (remembered !== undefined && order[0] === remembered) {
      for (const variant of label.variants) {
        result = find(variant, [remembered]);
        if (result) break;
      }
    }
    if (!result) {
      for (const variant of label.variants) {
        result = find(variant, order);
        if (result) break;
      }
    }
    if (!result) continue;
    placed.push(result);
    blockers.push(result);
    slots.set(label.id, result.index);
  }
  return { placed, slots };
}

export function continuousTrack(history, slot, roster, tick) {
  const points = [];
  for (let i = history.length - 1; i >= 0; i -= 1, tick -= 1) {
    const frame = history[i];
    const p = frame.players[slot];
    if (frame.tick !== tick || p?.roster_idx !== roster) break;
    points.push(p);
  }
  return points.reverse();
}

export function measureCourtLabel(ctx, text, font, dpr) {
  ctx.save();
  ctx.font = font;
  ctx.textAlign = 'left';
  ctx.textBaseline = 'alphabetic';
  const m = ctx.measureText(text);
  ctx.restore();
  const left = Math.max(0, m.actualBoundingBoxLeft || 0);
  const right = Math.max(m.width, m.actualBoundingBoxRight || 0);
  const ascent = Math.max(m.actualBoundingBoxAscent || 0, m.fontBoundingBoxAscent || 0);
  const descent = Math.max(m.actualBoundingBoxDescent || 0, m.fontBoundingBoxDescent || 0);
  return { text, font, w: Math.ceil(left + right + 8 * dpr), h: Math.ceil(ascent + descent + 4 * dpr),
    insetX: left + 4 * dpr, baseline: ascent + 2 * dpr };
}

// Immutable font metrics are shared across frames but never across contexts.
// Nested maps avoid serializing keys on the render path; insertion-order eviction
// bounds memory, and the renderer clears the cache after font changes.
export function createCourtLabelMeasurer(ctx, capacity = 512) {
  let fonts = new Map();
  let count = 0;
  return {
    measure(text, font, dpr) {
      let byDpr = fonts.get(font);
      let byText = byDpr?.get(dpr);
      const found = byText?.get(text);
      if (found) return found;
      const result = measureCourtLabel(ctx, text, font, dpr);
      if (capacity <= 0) return result;
      // A wholesale reset is bounded and avoids per-frame LRU churn. A miss
      // recomputes exactly the same metrics, so eviction cannot change output.
      if (count >= capacity) { fonts = new Map(); count = 0; byDpr = null; byText = null; }
      if (!byDpr) { byDpr = new Map(); fonts.set(font, byDpr); }
      if (!byText) { byText = new Map(); byDpr.set(dpr, byText); }
      byText.set(text, result);
      count += 1;
      return result;
    },
    clear() { fonts.clear(); count = 0; },
  };
}

export function drawCourtLabel(ctx, label) {
  ctx.save();
  ctx.font = label.font;
  ctx.textAlign = 'left';
  ctx.textBaseline = 'alphabetic';
  ctx.setLineDash([]);
  if (label.style === 'minimal') {
    // Clean FM-style borderless floating surname with crisp dark halo
    ctx.lineJoin = 'round';
    ctx.strokeStyle = 'rgba(11, 16, 23, 0.88)';
    ctx.lineWidth = 3.2;
    ctx.strokeText(label.text, label.x + label.insetX, label.y + label.baseline);
    ctx.fillStyle = label.color;
    ctx.fillText(label.text, label.x + label.insetX, label.y + label.baseline);
  } else {
    ctx.fillStyle = 'rgba(11, 16, 23, 0.84)';
    if (typeof ctx.roundRect === 'function') {
      ctx.beginPath();
      ctx.roundRect(label.x, label.y, label.w, label.h, 4);
      ctx.fill();
      if (label.borderColor) {
        ctx.strokeStyle = label.borderColor;
        ctx.lineWidth = 1.1;
        ctx.stroke();
      }
    } else {
      ctx.fillRect(label.x, label.y, label.w, label.h);
    }
    ctx.fillStyle = label.color;
    ctx.fillText(label.text, label.x + label.insetX, label.y + label.baseline);
  }
  ctx.restore();
}
