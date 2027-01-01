// Modular tactical configurator & live substitution controller aligned with CompiledTacticalCatalog.
import { displayPlayerName } from './display-name.js';

export const ACTION_NAMES_ZH = Object.freeze({
  high_pnr: '高位挡拆 (High PnR)',
  spain_pnr: '西班牙挡拆 (Spain PnR)',
  zoom_dho: 'Zoom 手递手 (Zoom DHO)',
  dho_re_screen: '手递手二次掩护 (DHO Re-Screen)',
  horns_flare: '牛角外弹掩护 (Horns Flare)',
  ghost_screen: '幽灵掩护外弹 (Ghost Screen)',
  pistol_action: '手枪战术 (Pistol)',
  post_split: '低位策应分球 (Post Split)',
  split_action: '弱侧无球传切 (Split Action)',
  zone_overload: '联防过载攻击 (Zone Overload)',
  press_break: '破全场紧逼 (Press Break)',
  blob_inbound_clear: '底线发球清空 (BLOB Clear)',
});

export const SPACING_NAMES_ZH = Object.freeze({
  five_out: '五外拉开 (5-Out)',
  four_out_dunker: '四外一扣篮位 (4-Out Dunker)',
  horns: '牛角双高位 (Horns)',
  one_four_high: '1-4 高位落位 (1-4 High)',
  press_break_middle: '破紧逼中路接应',
  zone_overload_2_1_2: '破联防 2-1-2 过载',
});

export const READ_SET_NAMES_ZH = Object.freeze({
  modern_read_and_react: '现代动态阅读反应',
  pnr_coverage_reads: '挡拆防守破解阅读',
  post_kick_reads: '内外线高低位分球阅读',
  transition_early_reads: '早攻转换阅读',
});

export const DEFENSE_NAMES_ZH = Object.freeze({
  drop_base: '沉退护筐 (Drop)',
  mile_high_drop: '丹佛沉退 (Mile High Drop)',
  switch_all: '全员换防 (Switch All)',
  blitz_heavy: '强侧夹击 (Blitz)',
  zone_2_3: '2-3 联防 (Zone 2-3)',
});

export function tacticLabel(dict, id) {
  if (!id) return '—';
  if (Object.hasOwn(dict, id)) return dict[id];
  return String(id).replace(/_/g, ' ');
}

function teamDefaults(catalog, teamId) {
  const team = catalog?.teams?.find((t) => t.team_id === teamId);
  if (!team) {
    return {
      spacing_id: catalog?.spacings?.[0]?.spacing_id ?? '',
      read_rule_set_id: catalog?.read_rule_sets?.[0]?.read_rule_set_id ?? '',
      defense_gameplan_id: catalog?.defenses?.[0]?.gameplan_id ?? '',
      pace: 60,
      full_court_press_clutch: false,
      action_weights: [],
    };
  }
  return {
    spacing_id: team.default_spacing_id || (catalog?.spacings?.[0]?.spacing_id ?? ''),
    read_rule_set_id: team.default_read_rule_set_id || (catalog?.read_rule_sets?.[0]?.read_rule_set_id ?? ''),
    defense_gameplan_id: team.defensive_gameplan_id || (catalog?.defenses?.[0]?.gameplan_id ?? ''),
    pace: Number.isFinite(team.pace) ? team.pace : 60,
    full_court_press_clutch: Boolean(team.full_court_press_clutch),
    action_weights: (team.default_actions ?? []).map((a) => [a.action_id, Number(a.weight) || 1.0]),
  };
}

export class TacticsConfigurator {
  constructor() {
    this.catalog = null;
    this.activeSide = 'home';
    this.teamIds = { home: '', away: '' };
    this.drafts = { home: null, away: null };
    this.dirty = { home: false, away: false };
    this.bound = false;
  }

  init(catalog, homeTeamId, awayTeamId) {
    this.catalog = catalog;
    this.teamIds.home = homeTeamId;
    this.teamIds.away = awayTeamId;
    this.drafts.home = teamDefaults(catalog, homeTeamId);
    this.drafts.away = teamDefaults(catalog, awayTeamId);
    this.dirty.home = false;
    this.dirty.away = false;
    this._populateStaticOptions();
    if (!this.bound) {
      this._bindEvents();
      this.bound = true;
    }
    this.render();
  }

  onTeamsChanged(homeTeamId, awayTeamId) {
    if (!this.catalog) return;
    if (homeTeamId !== this.teamIds.home) {
      this.teamIds.home = homeTeamId;
      this.drafts.home = teamDefaults(this.catalog, homeTeamId);
      this.dirty.home = false;
    }
    if (awayTeamId !== this.teamIds.away) {
      this.teamIds.away = awayTeamId;
      this.drafts.away = teamDefaults(this.catalog, awayTeamId);
      this.dirty.away = false;
    }
    this.render();
  }

  getLaunchOverrides() {
    const out = {};
    for (const side of ['home', 'away']) {
      if (!this.dirty[side] || !this.drafts[side]) continue;
      const d = this.drafts[side];
      const key = side === 'home' ? 'home_tactics' : 'away_tactics';
      out[key] = {
        spacing_id: d.spacing_id || undefined,
        read_rule_set_id: d.read_rule_set_id || undefined,
        defense_gameplan_id: d.defense_gameplan_id || undefined,
        pace: d.pace,
        full_court_press_clutch: d.full_court_press_clutch,
        action_weights: d.action_weights.length ? d.action_weights : undefined,
      };
    }
    return out;
  }

  _el(id) {
    return document.getElementById(id);
  }

  _populateStaticOptions() {
    const cat = this.catalog;
    if (!cat) return;
    const spEl = this._el('tac-spacing');
    if (spEl) {
      spEl.replaceChildren(
        ...(cat.spacings ?? []).map((s) => new Option(tacticLabel(SPACING_NAMES_ZH, s.spacing_id), s.spacing_id))
      );
    }
    const rsEl = this._el('tac-reads');
    if (rsEl) {
      rsEl.replaceChildren(
        ...(cat.read_rule_sets ?? []).map((r) => new Option(
          `${tacticLabel(READ_SET_NAMES_ZH, r.read_rule_set_id)} (${r.rule_count}条)`,
          r.read_rule_set_id
        ))
      );
    }
    const defEl = this._el('tac-defense');
    if (defEl) {
      defEl.replaceChildren(
        ...(cat.defenses ?? []).map((d) => new Option(tacticLabel(DEFENSE_NAMES_ZH, d.gameplan_id), d.gameplan_id))
      );
    }
  }

  _bindEvents() {
    for (const btn of document.querySelectorAll('.tac-side-btn')) {
      btn.addEventListener('click', () => {
        this.activeSide = btn.dataset.side === 'away' ? 'away' : 'home';
        this.render();
      });
    }
    const updateField = (fn) => () => {
      const draft = this.drafts[this.activeSide];
      if (!draft) return;
      fn(draft);
      this.dirty[this.activeSide] = true;
      this._renderBadge();
    };
    this._el('tac-spacing')?.addEventListener('change', updateField((d) => { d.spacing_id = this._el('tac-spacing').value; }));
    this._el('tac-reads')?.addEventListener('change', updateField((d) => { d.read_rule_set_id = this._el('tac-reads').value; }));
    this._el('tac-defense')?.addEventListener('change', updateField((d) => { d.defense_gameplan_id = this._el('tac-defense').value; }));
    this._el('tac-pace')?.addEventListener('input', updateField((d) => {
      d.pace = Number(this._el('tac-pace').value);
      const v = this._el('tac-pace-val');
      if (v) v.textContent = String(d.pace);
    }));
    this._el('tac-fcp')?.addEventListener('change', updateField((d) => { d.full_court_press_clutch = this._el('tac-fcp').checked; }));
    this._el('btn-tac-reset')?.addEventListener('click', () => {
      if (!this.catalog) return;
      this.drafts[this.activeSide] = teamDefaults(this.catalog, this.teamIds[this.activeSide]);
      this.dirty[this.activeSide] = false;
      this.render();
    });
  }

  _renderBadge() {
    const badge = this._el('tac-custom-badge');
    if (!badge) return;
    const anyDirty = this.dirty.home || this.dirty.away;
    badge.hidden = !anyDirty;
    if (anyDirty) {
      const parts = [];
      if (this.dirty.home) parts.push('主队');
      if (this.dirty.away) parts.push('客队');
      badge.textContent = `已自定义：${parts.join(' / ')}（下次开赛生效）`;
    }
  }

  render() {
    const draft = this.drafts[this.activeSide];
    if (!draft || !this.catalog) return;
    for (const btn of document.querySelectorAll('.tac-side-btn')) {
      const act = btn.dataset.side === this.activeSide;
      btn.classList.toggle('active', act);
      btn.setAttribute('aria-pressed', act ? 'true' : 'false');
    }
    const setVal = (id, val) => { const el = this._el(id); if (el && val !== undefined) el.value = val; };
    setVal('tac-spacing', draft.spacing_id);
    setVal('tac-reads', draft.read_rule_set_id);
    setVal('tac-defense', draft.defense_gameplan_id);
    setVal('tac-pace', String(draft.pace));
    const pv = this._el('tac-pace-val');
    if (pv) pv.textContent = String(draft.pace);
    const fcp = this._el('tac-fcp');
    if (fcp) fcp.checked = Boolean(draft.full_court_press_clutch);

    const chipsBox = this._el('tac-actions-chips');
    if (chipsBox) {
      const selected = new Map(draft.action_weights);
      chipsBox.replaceChildren();
      for (const act of (this.catalog.actions ?? [])) {
        const id = act.action_id;
        const active = selected.has(id);
        const btn = document.createElement('button');
        btn.type = 'button';
        btn.className = `tac-action-chip${active ? ' active' : ''}`;
        btn.textContent = tacticLabel(ACTION_NAMES_ZH, id).replace(/\s*\([^)]*\)/, '');
        btn.title = `${tacticLabel(ACTION_NAMES_ZH, id)} · ${act.step_count ?? 1} 步`;
        btn.setAttribute('aria-pressed', active ? 'true' : 'false');
        btn.addEventListener('click', () => {
          const cur = new Map(draft.action_weights);
          if (cur.has(id)) {
            if (cur.size > 1) cur.delete(id);
          } else {
            cur.set(id, 1.0);
          }
          draft.action_weights = Array.from(cur.entries());
          this.dirty[this.activeSide] = true;
          this.render();
        });
        chipsBox.appendChild(btn);
      }
    }
    this._renderBadge();
  }
}

export function syncSubstitutionControls(frame, header, catalog, side, sim) {
  const outEl = document.getElementById('coach-sub-out');
  const inEl = document.getElementById('coach-sub-in');
  if (!outEl || !inEl || !frame || !catalog || !sim || (side !== 0 && side !== 1)) return;
  const teamId = side === 0 ? sim.home_team_id : sim.away_team_id;
  const team = catalog.teams?.find((t) => t.team_id === teamId);
  if (!team?.players?.length) return;

  const rosterBase = side * 15;
  const onCourtRanks = new Set();
  const slotStart = side * 5;
  for (let s = slotStart; s < slotStart + 5; s++) {
    const p = frame.players?.[s];
    if (p && p.roster_idx < 30) {
      onCourtRanks.add(p.roster_idx - rosterBase);
    }
  }

  const key = `${teamId}:${Array.from(onCourtRanks).sort((a, b) => a - b).join(',')}`;
  if (outEl.dataset.subKey === key) return;
  outEl.dataset.subKey = key;

  const prevOut = outEl.value;
  const prevIn = inEl.value;
  const formatPlayer = (p, rank) => {
    const hdrName = header?.roster_names?.[rosterBase + rank];
    const name = displayPlayerName(hdrName || p.display_name || p.player_id);
    const num = p.jersey_number_code != null ? `#${p.jersey_number_code} ` : '';
    return `${num}${name}`;
  };

  const outOpts = [];
  const inOpts = [];
  for (let rank = 0; rank < team.players.length; rank++) {
    const p = team.players[rank];
    const rosterIdx = rosterBase + rank;
    const label = formatPlayer(p, rank);
    if (onCourtRanks.has(rank)) {
      outOpts.push(new Option(label, String(rosterIdx)));
    } else {
      inOpts.push(new Option(label, String(rosterIdx)));
    }
  }
  outEl.replaceChildren(...outOpts);
  inEl.replaceChildren(...inOpts);
  if (prevOut && Array.from(outEl.options).some((o) => o.value === prevOut)) outEl.value = prevOut;
  if (prevIn && Array.from(inEl.options).some((o) => o.value === prevIn)) inEl.value = prevIn;
}
