// Effects consume consecutive simulation ticks, not whichever frames happen to be drawn.
const duration = { board: 3.8, rim: 4.2, swish: 8.5, bounce: 3.6, whistle: 7, block: 7.5, steal: 7.0 };
const indices = [0, 1];

export function scoreEventsByTick(events) {
  const ticks = new Map();
  const seen = new Set();
  for (const event of events ?? []) {
    const shot = event.payload?.ShotResolved;
    if (shot) {
      if (shot.is_blocked && !seen.has(`blk:${shot.shot_id}`)) {
        seen.add(`blk:${shot.shot_id}`);
        const blkTick = Number.isInteger(shot.telemetry?.flight_resolved_tick) && shot.telemetry.flight_resolved_tick !== 0xffffffff
          ? shot.telemetry.flight_resolved_tick
          : event.tick;
        if (Number.isInteger(blkTick)) {
          if (!ticks.has(blkTick)) ticks.set(blkTick, []);
          ticks.get(blkTick).push({ kind: 'block', side: shot.scorer_team, shotId: shot.shot_id });
        }
      }
      if (shot.points_awarded <= 0 || !indices.includes(shot.scorer_team)) continue;
      const tick = shot.telemetry?.basket_scored_tick;
      if (!Number.isInteger(tick) || tick === 0xffffffff || seen.has(shot.shot_id)) continue;
      seen.add(shot.shot_id);
      if (!ticks.has(tick)) ticks.set(tick, []);
      ticks.get(tick).push({ kind: 'score', side: shot.scorer_team, points: shot.points_awarded, shotId: shot.shot_id });
      continue;
    }
    const steal = event.payload?.PassIntercepted;
    if (steal && !steal.is_deflection_loose && Number.isInteger(event.tick)) {
      if (!ticks.has(event.tick)) ticks.set(event.tick, []);
      ticks.get(event.tick).push({ kind: 'steal', side: 0 });
    }
  }
  return ticks;
}

/**
 * Index PassReleased events by release tick so the renderer can style
 * Chest (0), Bounce (1), Lob (2), Outlet (3), and Handoff (5) passes distinctly.
 */
export function passEventsByTick(events) {
  const ticks = new Map();
  for (const event of events ?? []) {
    const pass = event.payload?.PassReleased;
    if (!pass || !Number.isInteger(event.tick)) continue;
    ticks.set(event.tick, {
      passKind: pass.pass_kind ?? 0,
      isExtra: Boolean(pass.is_extra_pass),
      passerSlot: pass.passer_slot,
      targetSlot: pass.target_slot,
    });
  }
  return ticks;
}

export class PlaybackEffects {
  constructor() {
    this.reset();
  }

  reset(frame = null) {
    this.previous = frame;
    this.effects = [];
  }

  consume(frames, start, stop, eventIndex) {
    for (let i = start; i <= stop; i += 1) {
      const frame = frames[i];
      const prev = this.previous;
      if (prev && frame.tick <= prev.tick) continue;
      if (!prev || frame.tick !== prev.tick + 1) {
        this.reset(frame);
        continue;
      }
      this.previous = frame;
      const rising = (frame.ball_flags ?? 0) & ~(prev.ball_flags ?? 0);
      const end = frame.ball_x_mm >= 0 ? 1 : -1;
      const point = { x: frame.ball_x_mm / 1000, y: frame.ball_y_mm / 1000 };
      if (rising & 2) this.add('board', frame.tick, { end });
      if (rising & 1) this.add('rim', frame.tick, { end });
      if (frame.ball_state === 4 && prev.ball_state === 4 && prev.ball_z_mm > 320 && frame.ball_z_mm <= 220) {
        this.add('bounce', frame.tick, point);
      }
      if (isWhistle(frame.game_phase) && !isWhistle(prev.game_phase)) this.add('whistle', frame.tick, point);
      const atTick = eventIndex.get(frame.tick) ?? [];
      for (const ev of atTick) {
        if (ev.kind === 'block') this.add('block', frame.tick, { ...point, end });
        else if (ev.kind === 'steal') this.add('steal', frame.tick, point);
      }
      const hadDunk = prev.players?.some((p) => p && p.visible_action === 12) || frame.players?.some((p) => p && p.visible_action === 12);
      for (const side of indices) {
        const score = side === 0 ? 'score_home' : 'score_away';
        const delta = frame[score] - prev[score];
        const event = atTick.find((s) => s.side === side && (s.kind === undefined || s.kind === 'score'));
        // Frames also drive live/legacy playback when the event is absent or arrives later.
        if (delta > 0 && (event || (rising & 16) || prev.game_phase === 2 || prev.game_phase === 6)) {
          const pts = event?.points ?? delta;
          this.add('swish', frame.tick, {
            end: side === 0 ? 1 : -1,
            pts,
            side,
            isDunk: pts === 2 && Boolean(hadDunk),
          });
        }
      }
    }
  }

  add(kind, tick, position) {
    this.effects.push({ kind, tick, dur: duration[kind], ...position });
  }

  at(playTick) {
    this.effects = this.effects.filter((fx) => playTick - fx.tick < fx.dur);
    return this.effects.map((fx) => ({ ...fx, progress: Math.max(0, (playTick - fx.tick) / fx.dur) }));
  }
}

function isWhistle(phase) {
  return phase === 4 || phase === 5;
}
