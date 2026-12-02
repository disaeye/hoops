// Keep discrete state on the displayed simulation tick; only geometry may interpolate.
export function sampleReplay(frames, debugFrames, sidecars, playhead, side) {
  const index = Math.floor(playhead);
  const frame = frames[index];
  if (!frame) return null;
  const next = frames[index + 1];
  const continuous = next?.tick === frame.tick + 1
    && next.quarter === frame.quarter
    && (next.game_phase === frame.game_phase || (next.game_phase <= 3 && frame.game_phase <= 3));
  const debug = debugFrames?.[index];
  const sidecar = sidecarAt(sidecars, frame.tick, side);
  const handlerSlot = liveHandlerSlot(frame, sidecar);
  const decisionValid = handlerSlot !== null && continuousDecision(frames, sidecars, index, sidecar, handlerSlot);
  return {
    index, frame, next: continuous ? next : frame, alpha: continuous ? playhead - index : 0,
    debug: debug?.tick === frame.tick ? debug : null,
    sidecar, handlerSlot, decisionValid,
    candidates: decisionValid ? passCandidates(frame, sidecar, handlerSlot) : [],
    matchups: matchupLines(frames, sidecars, index, sidecar),
  };
}

function sidecarAt(sidecars, tick, side) {
  const sc = sidecars.get(tick);
  return (side === 0 || side === 1) && sc?.tick === tick && sc.side === side ? sc : null;
}

function liveHandlerSlot(frame, sc) {
  if (!sc || sc.handler_slot < 0 || sc.handler_slot >= 5) return null;
  const handlerSlot = sc.side * 5 + sc.handler_slot;
  return frame.game_phase === 1 && frame.possession_side === sc.side
    && (frame.ball_state === 0 || frame.ball_state === 1)
    && frame.ball_owner_slot === handlerSlot && rosterAt(frame, handlerSlot) !== null ? handlerSlot : null;
}

function rosterAt(frame, slot) {
  const id = frame.players[slot]?.roster_idx;
  return id !== undefined && id !== 0xff ? id : null;
}

// SCD1 archives don't carry an explicit decision-owner field. Prove continuity
// within currently loaded data instead of assuming a recent decision is valid.
function continuousDecision(frames, sidecars, index, sc, slot) {
  if (sc.decision_action < 0 || sc.decision_action > 6 || sc.decision_tick > sc.tick) return false;
  const decisionIndex = index - (sc.tick - sc.decision_tick);
  if (decisionIndex < 0 || frames[decisionIndex]?.tick !== sc.decision_tick) return false;
  const roster = rosterAt(frames[index], slot);
  for (let i = index; i >= decisionIndex; i -= 1) {
    const f = frames[i];
    const past = sidecarAt(sidecars, f.tick, sc.side);
    if (f.tick !== sc.tick - (index - i) || past?.possession_id !== sc.possession_id
      || liveHandlerSlot(f, past) !== slot || rosterAt(f, slot) !== roster) return false;
  }
  return true;
}

function passCandidates(frame, sc, handler) {
  const candidates = [
    { slot: sc.pass1_slot, value: sc.pass1_value_centi, risk: sc.pass1_intercept_permille, rank: 1 },
    { slot: sc.pass2_slot, value: sc.pass2_value_centi, risk: sc.pass2_intercept_permille, rank: 2 },
  ];
  const start = sc.side * 5;
  return candidates.filter(({ slot }, index) => Number.isInteger(slot) && slot >= start && slot < start + 5
    && slot !== handler && rosterAt(frame, slot) !== null && (index === 0 || slot !== candidates[0].slot));
}

function matchupLines(frames, sidecars, index, sc) {
  if (!sc) return [];
  const frame = frames[index];
  const defending = sc.side === 1 - frame.possession_side && [1, 2, 3].includes(frame.game_phase);
  if (!defending) return [];
  const lines = [];
  for (let i = 0; i < 5; i += 1) {
    const local = sc.matchups[i];
    const defender = sc.side * 5 + i;
    const attacker = (1 - sc.side) * 5 + local;
    if (!(local >= 0 && local < 5) || rosterAt(frame, defender) === null || rosterAt(frame, attacker) === null) continue;
    let changed = false;
    for (let j = index - 1; j >= Math.max(index - 4, 0); j -= 1) {
      const f = frames[j];
      const prev = sidecarAt(sidecars, f.tick, sc.side);
      if (f.tick !== frame.tick - (index - j) || f.possession_side !== frame.possession_side
        || ![1, 2, 3].includes(f.game_phase) || prev?.possession_id !== sc.possession_id
        || rosterAt(f, defender) !== rosterAt(frame, defender)
        || rosterAt(f, attacker) !== rosterAt(frame, attacker)) break;
      const old = prev.matchups[i];
      if (old !== local) {
        const oldAttacker = (1 - sc.side) * 5 + old;
        changed = old >= 0 && old < 5 && rosterAt(f, oldAttacker) !== null
          && rosterAt(f, oldAttacker) === rosterAt(frame, oldAttacker);
        break;
      }
    }
    lines.push({ defender, attacker, changed });
  }
  return lines;
}
