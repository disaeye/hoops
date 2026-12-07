//! Strict, actor-local observations. Only the projector may read authoritative state.

mod continuity;
pub mod request;

use serde::{Deserialize, Serialize};

use crate::{BallState, CommandSide, DribbleStatus, GameState, PivotFoot, PlayerActionState};

pub const SIGHT_RANGE_M: f64 = 12.0;
pub const NEAR_FIELD_M: f64 = 1.25;
pub const MEMORY_TICKS: u32 = 12;
// cos(65 degrees): a 130 degree field of view outside the near field.
const SIGHT_MIN_ALIGNMENT: f64 = 0.422_618_261_740_699_44;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CueSource {
    Sight,
    OwnTouch,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub enum Perceived<T> {
    Unknown,
    Current { source: CueSource, value: T },
    Stale { seen_at: u32, value: T },
}

impl<T> Perceived<T> {
    pub fn current(&self) -> Option<&T> {
        match self {
            Self::Current { value, .. } => Some(value),
            _ => None,
        }
    }
}

/// Only visibly distinguishable motion categories; no opponent action timers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BodyCue {
    Ordinary,
    ShotMotion,
    PlantedScreen,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PlayerCue {
    pub roster: u8,
    pub side: CommandSide,
    pub position_m: [f64; 3],
    pub velocity_m_s: [f64; 2],
    pub body: BodyCue,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BallCue {
    pub position_m: [f64; 3],
    pub velocity_m_s: [f64; 3],
    /// The holder's identity is present only if the observer sees the holder or is the holder.
    pub holder: Option<u8>,
    pub airborne: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct OwnPlayer {
    pub roster: u8,
    pub side: CommandSide,
    pub position_m: [f64; 3],
    pub velocity_m_s: [f64; 3],
    pub facing_rad: f64,
    pub dribble: DribbleStatus,
    pub pivot_foot: PivotFoot,
    pub steps_since_gather: u8,
    pub energy: f64,
    pub stamina: f64,
    pub personal_fouls: u8,
    pub controls_ball: bool,
}

/// Payload of an explicitly delivered individual instruction. It is not a
/// projection of the team's hidden graph node or another player's intent.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum AssignedRole {
    Space { anchor_m: [f64; 2] },
    Screen { anchor_m: [f64; 2], beneficiary: u8 },
    Cut { anchor_m: [f64; 2] },
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CoachInstruction {
    pub recipient: u8,
    pub sent_tick: u32,
    /// Exclusive upper bound; superseding instructions are supplied by the caller.
    pub expires_at_tick: u32,
    pub role: AssignedRole,
}

/// Owned snapshot, safe to pass to a strict callback. Unknown player entries
/// do not distinguish unobserved from absent. Entries are keyed by roster, not slot.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlayerObservation {
    pub tick: u32,
    pub quarter: u8,
    pub game_clock_ds: u16,
    pub shot_clock_ds: Option<u16>,
    pub score: [u16; 2],
    pub own: OwnPlayer,
    pub players: [Perceived<PlayerCue>; 30],
    pub ball: Perceived<BallCue>,
    pub instruction: Option<CoachInstruction>,
    /// Committed stoppage, not a pending or hidden ruling: the actor can hear or
    /// see that play has stopped.
    pub play_stopped: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(crate) struct Seen<T> {
    pub(crate) tick: u32,
    pub(crate) value: T,
}

/// Memory is bound to one roster identity. Invisible data cannot refresh it;
/// previously seen data expires after a fixed number of simulation ticks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct PlayerMemory {
    observer: Option<u8>,
    players: [Option<Seen<PlayerCue>>; 30],
    ball: Option<Seen<BallCue>>,
}

pub(crate) type PlayerMemoryParts<'a> = (
    Option<u8>,
    &'a [Option<Seen<PlayerCue>>; 30],
    Option<Seen<BallCue>>,
);

impl PlayerMemory {
    pub(crate) fn parts(&self) -> PlayerMemoryParts<'_> {
        (self.observer, &self.players, self.ball)
    }

    pub(crate) fn from_parts(
        observer: Option<u8>,
        players: [Option<Seen<PlayerCue>>; 30],
        ball: Option<Seen<BallCue>>,
    ) -> Self {
        Self {
            observer,
            players,
            ball,
        }
    }
}

/// Observe one on-court player. Calling code supplies only the instruction that
/// was delivered to the actor; a stale, future or wrong-recipient instruction
/// is discarded even if the caller passes one. No simulation state is changed.
pub fn project_player_observation(
    state: &GameState,
    roster: u8,
    memory: &mut PlayerMemory,
    delivered: Option<CoachInstruction>,
) -> Option<PlayerObservation> {
    let my_slot = state.players.get(usize::from(roster))?.on_court_slot?;
    let side = roster_side(roster)?;
    if !on_court(state, roster, my_slot) {
        return None;
    }
    let player = &state.players[usize::from(roster)];
    if memory.observer != Some(roster) {
        *memory = PlayerMemory {
            observer: Some(roster),
            ..Default::default()
        };
    }
    let tick = state.sim_tick;
    let owns_ball = state.ball.owner_slot == Some(my_slot)
        && matches!(state.ball.ball_state, BallState::Held | BallState::Dribble);
    let visible = |xy| is_visible([player.x_m, player.y_m], player.facing_rad, xy);
    let players = std::array::from_fn(|index| {
        let other = &state.players[index];
        let other_roster = index as u8;
        let now = (other_roster != roster
            && other
                .on_court_slot
                .is_some_and(|slot| on_court(state, other_roster, slot))
            && visible([other.x_m, other.y_m]))
        .then(|| {
            (
                CueSource::Sight,
                PlayerCue {
                    roster: other_roster,
                    side: roster_side(other_roster).expect("roster index from the player array"),
                    position_m: [other.x_m, other.y_m, other.z_m],
                    velocity_m_s: [other.vx_m_s, other.vy_m_s],
                    body: match other.action_state {
                        PlayerActionState::PumpFake
                        | PlayerActionState::ShootJumper
                        | PlayerActionState::Layup
                        | PlayerActionState::Dunk => BodyCue::ShotMotion,
                        PlayerActionState::SetScreen
                            if other.z_m <= 0.02
                                && other.vz_m_s <= 0.0
                                && other.vx_m_s * other.vx_m_s + other.vy_m_s * other.vy_m_s
                                    <= 0.75 * 0.75 =>
                        {
                            BodyCue::PlantedScreen
                        }
                        _ => BodyCue::Ordinary,
                    },
                },
            )
        });
        refresh(&mut memory.players[index], now, tick)
    });
    let [bx, by, _] = state.ball.position_m;
    let ball_now = (owns_ball || visible([bx, by])).then(|| {
        let holder = if owns_ball {
            Some(roster)
        } else {
            state
                .ball
                .owner_slot
                .filter(|_| matches!(state.ball.ball_state, BallState::Held | BallState::Dribble))
                .and_then(|s| {
                    let team = state.team_states.get(usize::from(s / 5))?;
                    let r = team.active_lineup_slots[usize::from(s % 5)];
                    players.get(usize::from(r))?.current().map(|cue| cue.roster)
                })
        };
        (
            if owns_ball {
                CueSource::OwnTouch
            } else {
                CueSource::Sight
            },
            BallCue {
                position_m: state.ball.position_m,
                velocity_m_s: state.ball.velocity_m_s,
                holder,
                // Local read: an unheld ball above the floor is in the air. The
                // internal flight class is not part of what an actor can see, so
                // a deflection that keeps the ball up must not clear this flag.
                airborne: holder.is_none()
                    && state.ball.position_m[2] > crate::model::BALL_RADIUS_M + 0.02,
            },
        )
    });
    let ball = refresh(&mut memory.ball, ball_now, tick);
    let instruction = delivered
        .filter(|d| d.recipient == roster && d.sent_tick <= tick && tick < d.expires_at_tick);
    Some(PlayerObservation {
        tick,
        quarter: state.quarter,
        game_clock_ds: state.game_clock_ds,
        shot_clock_ds: state.shot_clock_ds,
        score: state.team_states.each_ref().map(|team| team.score_on_court),
        own: OwnPlayer {
            roster,
            side,
            position_m: [player.x_m, player.y_m, player.z_m],
            velocity_m_s: [player.vx_m_s, player.vy_m_s, player.vz_m_s],
            facing_rad: player.facing_rad,
            dribble: player.footwork.dribble_status,
            pivot_foot: player.footwork.pivot_foot,
            steps_since_gather: player.footwork.steps_since_gather,
            energy: player.burst_energy,
            stamina: player.cumulative_stamina,
            personal_fouls: player.personal_fouls,
            controls_ball: owns_ball,
        },
        players,
        ball,
        instruction,
        play_stopped: state.game_phase.is_committed_stoppage(),
    })
}

pub(crate) fn roster_side(roster: u8) -> Option<CommandSide> {
    match roster {
        0..=14 => Some(CommandSide::Home),
        15..=29 => Some(CommandSide::Away),
        _ => None,
    }
}

fn on_court(state: &GameState, roster: u8, slot: u8) -> bool {
    state
        .team_states
        .get(usize::from(slot / 5))
        .is_some_and(|team| team.active_lineup_slots[usize::from(slot % 5)] == roster)
}

/// Local sight test: can a player at `origin` with `facing` see `target`?
/// Used by the strict path so a facing decision never reads a position the
/// player could not have seen.
pub(crate) fn sight_line_clear(origin: [f64; 2], facing: f64, target: [f64; 2]) -> bool {
    is_visible(origin, facing, target)
}

fn is_visible(origin: [f64; 2], facing: f64, target: [f64; 2]) -> bool {
    let dx = target[0] - origin[0];
    let dy = target[1] - origin[1];
    let distance = libm::hypot(dx, dy);
    if !distance.is_finite() || distance > SIGHT_RANGE_M {
        return false;
    }
    distance <= NEAR_FIELD_M
        || dx * libm::cos(facing) + dy * libm::sin(facing) >= distance * SIGHT_MIN_ALIGNMENT
}

fn refresh<T: Copy>(
    last: &mut Option<Seen<T>>,
    now: Option<(CueSource, T)>,
    tick: u32,
) -> Perceived<T> {
    if let Some((source, value)) = now {
        *last = Some(Seen { tick, value });
        return Perceived::Current { source, value };
    }
    if let Some(seen) = *last {
        if tick
            .checked_sub(seen.tick)
            .is_some_and(|age| age <= MEMORY_TICKS)
        {
            return Perceived::Stale {
                seen_at: seen.tick,
                value: seen.value,
            };
        }
    }
    *last = None;
    Perceived::Unknown
}
