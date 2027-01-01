// Broadcast watch helpers: possession jump, keyboard shortcuts, and compact 5v5 on-court HUD.
import { displayPlayerName } from './display-name.js';

export function findPrevPossessionIndex(frames, currentIdx) {
  if (!frames?.length) return 0;
  const idx = Math.max(0, Math.min(frames.length - 1, Math.floor(currentIdx)));
  const curSide = frames[idx]?.possession_side;
  let i = idx - 1;
  // Walk back out of current possession first (skip short dead-ball/jump stretches)
  while (i > 0 && frames[i]?.possession_side === curSide) i--;
  const targetSide = frames[i]?.possession_side;
  while (i > 0 && frames[i - 1]?.possession_side === targetSide) i--;
  return Math.max(0, i);
}

export function findNextPossessionIndex(frames, currentIdx) {
  if (!frames?.length) return 0;
  const last = frames.length - 1;
  const idx = Math.max(0, Math.min(last, Math.floor(currentIdx)));
  const curSide = frames[idx]?.possession_side;
  let i = idx + 1;
  while (i < last && (frames[i]?.possession_side === curSide || frames[i]?.possession_side === 2)) {
    i++;
  }
  return Math.min(last, i);
}

export function isTypingTarget(target) {
  if (!target) return false;
  const tag = (target.tagName || '').toUpperCase();
  return tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT' || Boolean(target.isContentEditable);
}

export function bindWatchShortcuts(handlers) {
  const onKeyDown = (event) => {
    if (event.metaKey || event.ctrlKey || event.altKey) return;
    if (isTypingTarget(event.target)) return;
    const key = event.key;
    if (key === ' ') {
      event.preventDefault();
      handlers.togglePlay?.();
    } else if (key === 'ArrowLeft') {
      event.preventDefault();
      if (event.shiftKey) handlers.prevPossession?.();
      else handlers.stepFrame?.(-1);
    } else if (key === 'ArrowRight') {
      event.preventDefault();
      if (event.shiftKey) handlers.nextPossession?.();
      else handlers.stepFrame?.(1);
    } else if (key === '1') {
      handlers.setSpeed?.(0.5);
    } else if (key === '2') {
      handlers.setSpeed?.(1);
    } else if (key === '3') {
      handlers.setSpeed?.(2);
    } else if (key === '4') {
      handlers.setSpeed?.(4);
    } else if (key === 'f' || key === 'F') {
      handlers.toggleFocus?.();
    } else if (key === 'o' || key === 'O') {
      handlers.toggleOverlays?.();
    }
  };
  window.addEventListener('keydown', onKeyDown);
  return () => window.removeEventListener('keydown', onKeyDown);
}

export function renderOnCourtHud(container, frame, header, selectedSlot, onSelectSlot) {
  if (!container) return;
  if (!frame?.players?.length) {
    container.hidden = true;
    return;
  }
  container.hidden = false;

  const owner = frame.ball_owner_slot ?? -1;
  const key = `${frame.players.map((p) => `${p.roster_idx}:${p.public_flags & 0x10}`).join(',')}|${owner}|${selectedSlot ?? -1}`;
  if (container.dataset.hudKey === key) return;
  container.dataset.hudKey = key;

  const buildSide = (side) => {
    const group = document.createElement('div');
    group.className = `hud-team-strip ${side === 0 ? 'home' : 'away'}`;
    const start = side * 5;
    for (let slot = start; slot < start + 5; slot++) {
      const p = frame.players[slot];
      if (!p || p.roster_idx >= 30) continue;
      const chip = document.createElement('button');
      chip.type = 'button';
      chip.className = 'hud-player-chip';
      if (slot === owner) chip.classList.add('has-ball');
      if (slot === selectedSlot) chip.classList.add('selected');
      const foulTrouble = (p.public_flags & 0x10) !== 0;
      if (foulTrouble) chip.classList.add('foul-trouble');

      const jersey = header?.roster_jerseys?.[p.roster_idx];
      const rawName = header?.roster_names?.[p.roster_idx] || `P${p.roster_idx}`;
      const shortName = displayPlayerName(rawName).split(' ').pop();

      const numSpan = document.createElement('span');
      numSpan.className = 'hud-num';
      numSpan.textContent = jersey != null ? `${jersey}` : `${slot % 5 + 1}`;

      const nameSpan = document.createElement('span');
      nameSpan.className = 'hud-name';
      nameSpan.textContent = shortName;

      chip.append(numSpan, nameSpan);
      if (foulTrouble) {
        const foulDot = document.createElement('span');
        foulDot.className = 'hud-foul-tag';
        foulDot.title = '4+ 次犯规困扰';
        foulDot.textContent = '犯';
        chip.appendChild(foulDot);
      }
      chip.title = `${displayPlayerName(rawName)}（点击查看五段式因果诊断）`;
      chip.addEventListener('click', () => onSelectSlot?.(slot));
      group.appendChild(chip);
    }
    return group;
  };

  container.replaceChildren(buildSide(0), buildSide(1));
}
