const FT = 0.3048;
const IN = FT / 12;

const NBA = Object.freeze({
  name: 'NBA', length: 94 * FT, width: 50 * FT, line: 2 * IN,
  apronX: 8 * FT, apronY: 5 * FT, circle: 6 * FT, innerCircle: 2 * FT,
  board: 4 * FT, boardWidth: 6 * FT, rim: 5.25 * FT, rimRadius: 9 * IN,
  lane: 16 * FT, freeThrow: 19 * FT, freeThrowWidth: 16 * FT,
  three: 23.75 * FT, corner: 22 * FT, restricted: 4 * FT,
});
const FIBA = Object.freeze({
  name: 'FIBA', length: 28, width: 15, line: 0.05,
  apronX: 2, apronY: 2, circle: 1.8,
  board: 1.2, boardWidth: 1.8, rim: 1.575, rimRadius: 0.225,
  lane: 4.9, freeThrow: 5.8, freeThrowWidth: 3.6,
  three: 6.75, corner: 6.6, restricted: 1.30,
});

const LINE_COLOR = '#F8FAFC';
const KEY_PAINT = 'rgba(28, 41, 61, 0.92)';
const RESTRICTED_TINT = 'rgba(248, 250, 252, 0.065)';

export function courtGeometry(ruleId, header) {
  const standard = ruleId?.startsWith('fiba') || (!ruleId && header?.court_length_mm === 28000) ? FIBA : NBA;
  if (!header || (Math.round(standard.length * 1000) === header.court_length_mm &&
    Math.round(standard.width * 1000) === header.court_width_mm)) return standard;
  return { ...standard, length: header.court_length_mm / 1000, width: header.court_width_mm / 1000 };
}

export function threePointLine(court) {
  const radius = court.three - court.line / 2;
  const offset = court.corner - court.line / 2;
  return { radius, offset, angle: Math.asin(offset / radius), join: court.rim + Math.sqrt(radius ** 2 - offset ** 2) };
}

function line(ctx, x1, y1, x2, y2) {
  ctx.beginPath();
  ctx.moveTo(x1, y1);
  ctx.lineTo(x2, y2);
  ctx.stroke();
}

function arc(ctx, x, y, r, start = 0, end = 2 * Math.PI) {
  ctx.beginPath();
  ctx.arc(x, y, r, start, end);
  ctx.stroke();
}

function drawLaneMarks(ctx, court, lane) {
  const nba = court.name === 'NBA';
  for (const side of [-1, 1]) {
    const y = side * (lane + court.line / 2);
    const depth = side * (nba ? 6 * IN : 0.10);
    const marks = nba ? [7, 8, 11, 14].map((distance) => distance * FT) : [1.75, 2.60, 3.00, 3.85, 4.70];
    for (const x of marks) line(ctx, x, y, x, y + depth);
    if (nba) {
      ctx.fillStyle = 'rgba(15, 23, 42, 0.30)';
      ctx.fillRect(7 * FT, Math.min(y, y + depth), FT, Math.abs(depth));
      line(ctx, 0, y + side * 3 * FT, 6 * IN, y + side * 3 * FT);
      line(ctx, 13 * FT, y + side * 3 * FT, 13 * FT, y + side * 3 * FT + depth);
      line(ctx, 28 * FT, side * court.width / 2, 28 * FT, side * (court.width / 2 - 3 * FT));
    } else {
      const sideline = side * (court.width / 2 + court.line);
      line(ctx, 8.325 - court.line / 2, sideline, 8.325 - court.line / 2, sideline + side * 0.15);
    }
  }
}

function drawEnd(ctx, court) {
  const lane = court.lane / 2 - court.line / 2;
  const ft = court.freeThrow - court.line / 2;

  // Deep broadcast midnight-slate painted key with subtle clear-coat sheen
  ctx.fillStyle = KEY_PAINT;
  ctx.fillRect(0, -lane, ft, lane * 2);
  const keyGrad = ctx.createLinearGradient(0, -lane, ft, lane);
  keyGrad.addColorStop(0, 'rgba(148, 163, 184, 0.09)');
  keyGrad.addColorStop(0.45, 'rgba(255, 255, 255, 0.02)');
  keyGrad.addColorStop(1, 'rgba(4, 8, 16, 0.22)');
  ctx.fillStyle = keyGrad;
  ctx.fillRect(0, -lane, ft, lane * 2);
  ctx.strokeStyle = 'rgba(148, 163, 184, 0.14)';
  ctx.lineWidth = 0.04;
  ctx.strokeRect(0.08, -lane + 0.08, ft - 0.16, lane * 2 - 0.16);

  // Subtle restricted-area tint
  const restricted = court.restricted - court.line / 2;
  ctx.fillStyle = RESTRICTED_TINT;
  ctx.beginPath();
  ctx.moveTo(court.board, -restricted);
  ctx.lineTo(court.rim, -restricted);
  ctx.arc(court.rim, 0, restricted, -Math.PI / 2, Math.PI / 2);
  ctx.lineTo(court.board, restricted);
  ctx.closePath();
  ctx.fill();

  // Crisp #F3F5F8 court markings
  ctx.strokeStyle = LINE_COLOR;
  ctx.lineWidth = court.line;
  for (const side of [-1, 1]) line(ctx, 0, side * lane, ft, side * lane);
  const freeThrowHalf = court.freeThrowWidth / 2 - court.line / 2;
  if (court.name === 'FIBA') {
    ctx.save();
    ctx.globalAlpha = 0.58;
    for (const side of [-1, 1]) line(ctx, ft, side * freeThrowHalf, ft, side * lane);
    ctx.restore();
  }
  line(ctx, ft, -freeThrowHalf, ft, freeThrowHalf);
  arc(ctx, ft, 0, court.circle - court.line / 2, -Math.PI / 2, Math.PI / 2);
  if (court.name === 'NBA') {
    ctx.setLineDash([0.30, 0.28]);
    arc(ctx, ft, 0, court.circle - court.line / 2, Math.PI / 2, 3 * Math.PI / 2);
    ctx.setLineDash([]);
  }
  drawLaneMarks(ctx, court, lane);

  // Three-point arc
  const { radius, offset, angle, join } = threePointLine(court);
  ctx.beginPath();
  ctx.moveTo(0, -offset);
  ctx.lineTo(join, -offset);
  ctx.arc(court.rim, 0, radius, -angle, angle);
  ctx.lineTo(0, offset);
  ctx.stroke();

  // Restricted-area arc
  ctx.beginPath();
  ctx.moveTo(court.board, -restricted);
  ctx.lineTo(court.rim, -restricted);
  ctx.arc(court.rim, 0, restricted, -Math.PI / 2, Math.PI / 2);
  ctx.lineTo(court.board, restricted);
  ctx.stroke();

  // Elevated rim & backboard floor shadow cast onto paint (grounding 3.05m basket elevation)
  ctx.fillStyle = 'rgba(4, 7, 13, 0.24)';
  ctx.beginPath();
  ctx.ellipse(court.rim + 0.16, 0.18, court.rimRadius * 1.12, court.rimRadius * 0.92, 0, 0, Math.PI * 2);
  ctx.fill();
  ctx.strokeStyle = 'rgba(4, 7, 13, 0.34)';
  ctx.lineWidth = 0.16;
  line(ctx, court.board + 0.10, -court.boardWidth / 2 + 0.10, court.board + 0.10, court.boardWidth / 2 + 0.10);

  // Stanchion shadow & translucent glass backboard bar
  ctx.strokeStyle = 'rgba(11, 14, 20, 0.42)';
  ctx.lineWidth = 0.14;
  line(ctx, court.board - 0.07, -court.boardWidth / 2, court.board - 0.07, court.boardWidth / 2);

  ctx.strokeStyle = 'rgba(226, 232, 240, 0.72)';
  ctx.lineWidth = 0.11;
  line(ctx, court.board, -court.boardWidth / 2, court.board, court.boardWidth / 2);

  ctx.strokeStyle = 'rgba(248, 250, 252, 0.92)';
  ctx.lineWidth = 0.032;
  line(ctx, court.board + 0.035, -court.boardWidth / 2, court.board + 0.035, court.boardWidth / 2);

  // Stanchion bracket to rim
  ctx.strokeStyle = '#64748b';
  ctx.lineWidth = 0.055;
  line(ctx, court.board, 0, court.rim - court.rimRadius, 0);

  // Subtle net ring & spokes inside breakaway rim
  ctx.strokeStyle = 'rgba(248, 250, 252, 0.36)';
  ctx.lineWidth = 0.022;
  arc(ctx, court.rim, 0, court.rimRadius * 0.58);
  for (let k = 0; k < 6; k += 1) {
    const a = (k * Math.PI) / 3;
    line(
      ctx,
      court.rim + Math.cos(a) * court.rimRadius * 0.42,
      Math.sin(a) * court.rimRadius * 0.42,
      court.rim + Math.cos(a) * court.rimRadius * 0.94,
      Math.sin(a) * court.rimRadius * 0.94,
    );
  }

  // High-contrast orange breakaway rim
  ctx.strokeStyle = '#EA580C';
  ctx.lineWidth = 0.052;
  arc(ctx, court.rim, 0, court.rimRadius + 0.01);
  ctx.strokeStyle = 'rgba(251, 146, 60, 0.65)';
  ctx.lineWidth = 0.018;
  arc(ctx, court.rim, 0, court.rimRadius - 0.012);
}

export function drawCourt(ctx, court, ox, oy, scale) {
  const hx = court.length / 2;
  const hy = court.width / 2;
  ctx.save();
  ctx.translate(ox, oy);
  ctx.scale(scale, scale);

  // Dark studio arena apron with radial broadcast falloff
  const apronGrad = ctx.createRadialGradient(0, 0, hy * 0.35, 0, 0, hx + court.apronX * 1.45);
  apronGrad.addColorStop(0, '#161E2C');
  apronGrad.addColorStop(0.62, '#0E141F');
  apronGrad.addColorStop(1, '#080C12');
  ctx.fillStyle = apronGrad;
  ctx.fillRect(-hx - court.apronX, -hy - court.apronY, court.length + 2 * court.apronX, court.width + 2 * court.apronY);

  // Broadcast court apron surround trim (framed navy-slate band around the hardwood)
  const trimX = Math.min(court.apronX * 0.62, 1.35);
  const trimY = Math.min(court.apronY * 0.68, 0.95);
  ctx.fillStyle = '#151F30';
  ctx.fillRect(-hx - trimX, -hy - trimY, court.length + 2 * trimX, court.width + 2 * trimY);
  ctx.strokeStyle = 'rgba(148, 163, 184, 0.16)';
  ctx.lineWidth = 0.04;
  ctx.strokeRect(-hx - trimX, -hy - trimY, court.length + 2 * trimX, court.width + 2 * trimY);

  // Subtle architectural scorer's table & team bench floor markers on outer apron
  ctx.strokeStyle = 'rgba(148, 163, 184, 0.14)';
  ctx.lineWidth = 0.035;
  line(ctx, -2.6, hy + trimY * 0.56, 2.6, hy + trimY * 0.56);
  ctx.fillStyle = 'rgba(59, 130, 246, 0.24)';
  ctx.fillRect(-hx + 2.5, hy + trimY * 0.48, 4.2, 0.12);
  ctx.fillStyle = 'rgba(239, 68, 68, 0.24)';
  ctx.fillRect(hx - 6.7, hy + trimY * 0.48, 4.2, 0.12);

  // Crisp subtle broadcast floor drop shadow & hairline outer bevel
  ctx.fillStyle = 'rgba(0, 0, 0, 0.58)';
  ctx.fillRect(-hx - 0.18, -hy - 0.18, court.length + 0.36, court.width + 0.36);

  // Fine-grain warm maple NBA hardwood planks with staggered butt-joints
  const plankColors = ['#CFA977', '#C8A06D', '#D2AE7D', '#C49C68', '#CCA674', '#C69E6B'];
  const plankH = 0.28;
  for (let y = -hy, row = 0; y < hy; y += plankH, row += 1) {
    const h = Math.min(plankH, hy - y) + 0.01;
    ctx.fillStyle = plankColors[row % plankColors.length];
    ctx.fillRect(-hx, y, court.length, h);

    // Deterministic staggered wood-plank tone variation & subtle end joints
    const segStep = 2.6;
    const offset = ((row * 1.13) % segStep);
    for (let x = -hx - offset, seg = 0; x < hx; x += segStep, seg += 1) {
      const hash = ((row * 31 + seg * 17) & 7);
      const sx = Math.max(-hx, x);
      const ex = Math.min(hx, x + segStep);
      if (ex > sx) {
        if (hash === 0 || hash === 5) {
          ctx.fillStyle = 'rgba(255, 248, 232, 0.038)';
          ctx.fillRect(sx, y, ex - sx, h);
        } else if (hash === 2 || hash === 6) {
          ctx.fillStyle = 'rgba(72, 42, 16, 0.040)';
          ctx.fillRect(sx, y, ex - sx, h);
        }
        if (sx > -hx + 0.05) {
          ctx.fillStyle = 'rgba(72, 42, 16, 0.07)';
          ctx.fillRect(sx, y, 0.018, h);
        }
      }
    }
  }

  // Ultra-subtle plank seam hairlines
  ctx.strokeStyle = 'rgba(72, 42, 18, 0.062)';
  ctx.lineWidth = 0.013;
  for (let y = -hy + plankH; y < hy; y += plankH) {
    line(ctx, -hx, y, hx, y);
  }

  // Dual overhead arena spotlight clear-coat sheen (symmetric left/right half-court key lights)
  for (const lx of [-hx * 0.44, hx * 0.44]) {
    const halfSpot = ctx.createRadialGradient(lx, 0, 0.4, lx, 0, hy * 1.25);
    halfSpot.addColorStop(0, 'rgba(255, 252, 244, 0.11)');
    halfSpot.addColorStop(0.55, 'rgba(255, 248, 235, 0.03)');
    halfSpot.addColorStop(1, 'rgba(255, 248, 235, 0.0)');
    ctx.fillStyle = halfSpot;
    ctx.fillRect(-hx, -hy, court.length, court.width);
  }

  // Soft perimeter arena vignette
  const spot = ctx.createRadialGradient(0, 0, hy * 0.35, 0, 0, hx * 1.18);
  spot.addColorStop(0, 'rgba(255, 250, 240, 0.03)');
  spot.addColorStop(0.68, 'rgba(11, 14, 20, 0.0)');
  spot.addColorStop(1, 'rgba(8, 11, 18, 0.24)');
  ctx.fillStyle = spot;
  ctx.fillRect(-hx, -hy, court.length, court.width);

  // Refined broadcast center-court emblem (concentric slate crest + subtle basketball seam motif)
  const outerR = court.circle - court.line / 2;
  const innerR = court.innerCircle ?? court.circle * 0.34;
  ctx.fillStyle = 'rgba(28, 41, 61, 0.30)';
  ctx.beginPath();
  ctx.arc(0, 0, outerR, 0, Math.PI * 2);
  ctx.fill();

  ctx.save();
  ctx.beginPath();
  ctx.arc(0, 0, outerR - 0.08, 0, Math.PI * 2);
  ctx.clip();
  ctx.strokeStyle = 'rgba(248, 250, 252, 0.13)';
  ctx.lineWidth = 0.045;
  arc(ctx, -outerR * 0.92, 0, outerR * 0.84, -0.82, 0.82);
  arc(ctx, outerR * 0.92, 0, outerR * 0.84, Math.PI - 0.82, Math.PI + 0.82);
  ctx.restore();

  ctx.strokeStyle = 'rgba(248, 250, 252, 0.14)';
  ctx.lineWidth = 0.03;
  arc(ctx, 0, 0, outerR * 0.72);

  ctx.fillStyle = 'rgba(28, 41, 61, 0.44)';
  ctx.beginPath();
  ctx.arc(0, 0, innerR, 0, Math.PI * 2);
  ctx.fill();

  // Outer boundary, half-court line, and center circles
  ctx.strokeStyle = LINE_COLOR;
  ctx.lineWidth = court.line;
  const halfLine = court.line / 2;
  ctx.strokeRect(-hx - halfLine, -hy - halfLine, court.length + court.line, court.width + court.line);
  const extension = court.name === 'FIBA' ? 0.15 : 0;
  line(ctx, 0, -hy - extension, 0, hy + extension);
  arc(ctx, 0, 0, court.circle - halfLine);
  if (court.name === 'NBA') {
    arc(ctx, 0, 0, court.innerCircle + halfLine);
    for (const x of [-4 * FT, 4 * FT]) line(ctx, x, hy + court.line, x, hy + court.line + 3 * FT);
  } else {
    for (const side of [-1, 1]) {
      for (const offset of [5, hx]) {
        line(ctx, side * offset, hy + court.line, side * offset, hy + 2);
      }
    }
  }

  // Both ends (symmetrical matte slate keys + crisp lines + glass backboards + rims)
  for (const side of [-1, 1]) {
    ctx.save();
    ctx.translate(side * hx, 0);
    ctx.scale(-side, 1);
    drawEnd(ctx, court);
    ctx.restore();
  }
  ctx.restore();
}
