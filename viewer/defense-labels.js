// Concrete PnR rules in the authorized debug dictionary, not coaching plan IDs.
export const DEFENSE_RULE_LABELS = Object.freeze({
  ice_side_drop: '侧翼挡拆沉退',
  switch_like_size: '同体型换防',
  high_show_elite_shooter: '强投射手：上提延误',
  switch_everything_default: '常规换防',
  high_show_mismatch: '错位：上提延误',
  trap_primary_creator: '夹击主要持球手',
  ice_corner_fallback: '封中路，逼底线',
  zone_paint_drop: '联防沉退护筐',
  zone_bump_pop: '联防上提应对外弹',
});

export function activeDefenseLabel(frame, debug, header, enabled) {
  if (!enabled || header?.stream_visibility !== 'AuthoritativeFull' || debug?.tick !== frame?.tick) return null;
  // Unlike the side's chosen defense plan, a rule can only be active during
  // live offense. Never carry last-known debugging state through a dead ball.
  if (frame?.game_phase !== 1 || ![0, 1].includes(frame.possession_side)) return null;
  const index = debug.active_def_rule_idx;
  if (index === 0xffff) return { label: '无专项规则', id: null };
  const id = header.def_dict?.find(([i]) => i === index)?.[1] ?? null;
  return { label: id && Object.hasOwn(DEFENSE_RULE_LABELS, id) ? DEFENSE_RULE_LABELS[id] : '未识别规则', id };
}
