// Whole-game scan over a filmroom dump (frames + events). Not a gate: a review aid
// that groups possessions, shots, stops and substitutions and flags the patterns a
// full-game watch should confirm against video. Usage: node scripts/filmroom_scan.mjs <dump.json>
import { readFileSync } from 'node:fs';

const d = JSON.parse(readFileSync(process.argv[2], 'utf8'));
const frames = d.frames;
const events = d.events;
const roster = new Map(d.header.roster.map((r) => [r.roster_idx, r.display_name.replace(' Arch', '').split(' ')[0] + '#' + r.roster_idx]));
const nm = (r) => (r == null || r >= 30 ? '-' : roster.get(r) ?? '#' + r);
const ACT = ['idle', 'jog', 'sprint', 'dribble', 'drive', 'post', 'setscreen', 'navscreen', 'pass', 'catch', 'shootjumper', 'layup', 'dunk', 'defslide', 'closeout', 'contest', 'boxout', 'reboundjump', 'hustledive', 'fallen'];
const A = (a) => (a < 21 ? ACT[a] : String(a));

const ev = (e) => Object.entries(e.payload)[0];
const stats = {
  possessions: 0, reestablishedPossessions: 0, passes: 0, extraPasses: 0, shots: 0, threes: 0, makes: 0, threeMakes: 0,
  assists: 0, steals: 0, blocks: 0, turnovers: 0, fouls: 0, techs: 0, flagrants: 0, rebounds: 0, offReb: 0,
  jumpBalls: 0, violations: {}, timeouts: 0, subs: 0, challenges: 0, rulings: 0, ft: 0, ftMade: 0, goaltend: 0,
};
const possessions = [];
const shotDefDist = [];
const threeDefDist = [];
const twoDefDist = [];
const actionHist = new Array(21).fill(0);
const playerDist = new Map();
const speedHist = new Array(12).fill(0);
let totalPlayerSamples = 0;
let liveTicks = 0;
const phaseHist = {};
let prev = null;
for (const f of frames) {
  phaseHist[f.game_phase] = (phaseHist[f.game_phase] ?? 0) + 1;
  if (f.ball_flags & 0x20) liveTicks++;
  if (prev) {
    for (let i = 0; i < 10; i++) {
      const p = f.players[i];
      const q = prev.players[i];
      if (p.roster_idx !== q.roster_idx || p.roster_idx >= 30) continue;
      const dx = (p.x_mm - q.x_mm) / 1000;
      const dy = (p.y_mm - q.y_mm) / 1000;
      const v = Math.hypot(dx, dy) / 0.1;
      speedHist[Math.min(11, Math.round(v))]++;
      totalPlayerSamples++;
      playerDist.set(p.roster_idx, (playerDist.get(p.roster_idx) ?? 0) + Math.hypot(dx, dy));
      actionHist[p.visible_action]++;
    }
  }
  prev = f;
}

let cur = null;
let shotRelease = null;
for (const e of events) {
  const [kind, p] = ev(e);
  switch (kind) {
    case 'PossessionEstablished': {
      // A re-emission with the same possession_id is a control transfer inside the same
      // possession (old dumps carry trigger_kind 4 for offensive recoveries), not a new possession.
      if (cur && cur.id === p.possession_id) {
        stats.reestablishedPossessions++;
        break;
      }
      if (cur) possessions.push(cur);
      stats.possessions++;
      cur = { id: p.possession_id, side: p.side, start: e.tick, passes: 0, shots: 0, trigger: p.trigger_kind };
      break;
    }
    case 'PassReleased':
      stats.passes++;
      if (p.is_extra_pass) stats.extraPasses++;
      if (cur) cur.passes++;
      break;
    case 'ShotReleased': {
      stats.shots++;
      if (p.shot_value === 3) {
        stats.threes++;
        threeDefDist.push(p.nearest_def_dist_mm);
      } else twoDefDist.push(p.nearest_def_dist_mm);
      shotDefDist.push(p.nearest_def_dist_mm);
      if (cur) cur.shots++;
      shotRelease = { three: p.shot_value === 3 };
      break;
    }
    case 'ShotResolved': {
      if (p.points_awarded > 0) {
        stats.makes++;
        if (shotRelease?.three) stats.threeMakes++;
      }
      if (p.assist_roster_idx < 30) stats.assists++;
      if (p.is_blocked) stats.blocks++;
      if (p.is_goaltend) stats.goaltend++;
      if (p.foul_on_shot) stats.fouls++;
      break;
    }
    case 'TurnoverCommitted':
      stats.turnovers++;
      if (p.is_live_steal) stats.steals++;
      break;
    case 'ViolationTriggered': {
      const k = 'vio_' + p.rule_code;
      stats.violations[k] = (stats.violations[k] ?? 0) + 1;
      break;
    }
    case 'ReboundSecured':
      if (!p.is_deadball_team_reb) {
        stats.rebounds++;
        if (p.is_offensive) stats.offReb++;
      }
      break;
    case 'FreeThrowResolved':
      stats.ft++;
      if (p.made) stats.ftMade++;
      break;
    case 'JumpBallTapped': stats.jumpBalls++; break;
    case 'TimeoutGranted': stats.timeouts++; break;
    case 'SubstitutionApplied': stats.subs++; break;
    case 'ChallengeWindowOpenedRecord': stats.challenges++; break;
    case 'RulingFinalized': stats.rulings++; break;
    default: {
      if (kind === 'FoulAssessedRecord') {
        if (p.foul_category === 1) stats.techs++;
        else if (p.foul_category >= 2) stats.flagrants++;
        else stats.fouls++;
      }
      break;
    }
  }
}
if (cur) possessions.push(cur);
const dist = (arr) => {
  if (!arr.length) return { n: 0 };
  const s = [...arr].sort((a, b) => a - b);
  const q = (x) => s[Math.min(s.length - 1, Math.floor(x * s.length))];
  return { n: s.length, min: s[0], p25: q(0.25), p50: q(0.5), p75: q(0.75), p90: q(0.9), max: s[s.length - 1] };
};
const lens = possessions.slice(0, -1).map((x, i) => possessions[i + 1].start - x.start).filter((x) => x > 0);
const out = {
  frames: frames.length,
  liveTicks,
  liveShare: +(liveTicks / frames.length).toFixed(3),
  phaseHist,
  possessions: stats.possessions,
  reestablishedPossessions: stats.reestablishedPossessions,
  possessionLenTicks: dist(lens),
  zeroPassPossessions: possessions.filter((x) => x.passes === 0).length,
  zeroShotPossessions: possessions.filter((x) => x.shots === 0).length,
  passesPerPossession: +(stats.passes / stats.possessions).toFixed(2),
  extraPassShare: +(stats.extraPasses / stats.passes).toFixed(2),
  shotsPerPossession: +(stats.shots / stats.possessions).toFixed(2),
  threeShareOfShots: +(stats.threes / stats.shots).toFixed(3),
  threePct: +(stats.threeMakes / stats.threes).toFixed(3),
  twoPct: +((stats.makes - stats.threeMakes) / (stats.shots - stats.threes)).toFixed(3),
  assistRate: +(stats.assists / stats.makes).toFixed(3),
  steals: stats.steals,
  blocks: stats.blocks,
  goaltends: stats.goaltend,
  turnovers: stats.turnovers,
  fouls: stats.fouls,
  techs: stats.techs,
  flagrants: stats.flagrants,
  ft: stats.ft,
  ftPct: +(stats.ftMade / stats.ft).toFixed(3),
  rebounds: stats.rebounds,
  offReb: stats.offReb,
  orbRate: +(stats.offReb / stats.rebounds).toFixed(3),
  jumpBalls: stats.jumpBalls,
  timeouts: stats.timeouts,
  subs: stats.subs,
  challenges: stats.challenges,
  rulings: stats.rulings,
  violations: stats.violations,
  shotDefDistMm: dist(shotDefDist),
  threeDefDistMm: dist(threeDefDist),
  twoDefDistMm: dist(twoDefDist),
  playerSpeedHistMps: speedHist,
  playerSpeedShare: speedHist.map((x) => +(x / totalPlayerSamples).toFixed(3)),
  actionHist: actionHist.map((x, i) => [A(i), x]),
  distanceTravelledM: [...playerDist.entries()].sort((a, b) => b[1] - a[1]).map(([r, v]) => [nm(r), +v.toFixed(0)]),
};
console.log(JSON.stringify(out, null, 1));
