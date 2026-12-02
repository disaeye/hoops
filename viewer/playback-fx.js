// Effects consume consecutive simulation ticks, not whichever frames happen to be drawn.
const duration = { board: 3.8, rim: 4.2, swish: 8.5, bounce: 3.6, whistle: 7 };
const indices = [0, 1];

export function scoreEventsByTick(events) {
  const ticks = new Map();
  const seen = new Set();
  for (const event of events ?? []) {
    const shot = event.payload?.ShotResolved;
    if (!shot || shot.points_awarded <= 0 || !indices.includes(shot.scorer_team)) continue;
    const tick = shot.telemetry?.basket_scored_tick;
    if (!Number.isInteger(tick) || tick === 0xffffffff || seen.has(shot.shot_id)) continue;
    seen.add(shot.shot_id);
    if (!ticks.has(tick)) ticks.set(tick, []);
    ticks.get(tick).push({ side: shot.scorer_team, points: shot.points_awarded, shotId: shot.shot_id });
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
      for (const side of indices) {
        const score = side === 0 ? 'score_home' : 'score_away';
        const delta = frame[score] - prev[score];
        const event = atTick.find((s) => s.side === side);
        // Frames also drive live/legacy playback when the event is absent or arrives later.
        if (delta > 0 && (event || (rising & 16) || prev.game_phase === 2 || prev.game_phase === 6)) {
          this.add('swish', frame.tick, { end: side === 0 ? 1 : -1, pts: event?.points ?? delta, side });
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
