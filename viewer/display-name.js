// Only our built-in roster archetypes carry the synthetic trailing marker.
// Other names, including "Arch" as a real surname, must pass through intact.
const BUILTIN_ARCHETYPES = /^(?:bay|bos|den|min)_p(?:0[1-9]|1[0-2])$/;

export function displayPlayerName(player) {
  const name = String(player?.display_name ?? '').trim();
  return BUILTIN_ARCHETYPES.test(player?.player_id ?? '') ? name.replace(/\s+Arch$/, '') : name;
}
