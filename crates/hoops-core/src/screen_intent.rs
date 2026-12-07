//! Actor-local screen lifecycle. It proposes routes and interactions, never contact.

use serde::{Deserialize, Serialize};

use crate::intent::{InteractionIntent, OffBallRoute};
use crate::perception::{read_finite, write_finite, AssignedRole, PlayerObservation};
use crate::{CanonicalLeBytes, CanonicalReader, DecodeError};

const PLANT_RADIUS_M: f64 = 0.55;
const PLANT_SPEED_M_S: f64 = 0.75;
const USE_RADIUS_M: f64 = 2.0;
const CLEAR_RADIUS_M: f64 = 2.6;
const PRESSURE_RADIUS_M: f64 = 1.8;
const MAX_SEEN_STEP_M: f64 = 1.2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScreenStage {
    Approaching,
    Planted,
    Engaged,
    Released,
}

/// Only confirmed own actions or felt contact, not the team's hidden screen
/// classifier. Contact must involve this actor as the screener. `forced_exit`
/// is an execution fact supplied by the kernel (for example, a paint exit),
/// not a strategy hint.
#[derive(Debug, Default, Clone, Copy)]
pub struct OwnScreenFacts {
    pub planted: bool,
    pub felt_contact: bool,
    pub forced_exit: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ScreenDirective {
    Move(OffBallRoute),
    Plant(InteractionIntent),
    Hold,
    /// Route choice for the existing locomotion path, not a blocking action.
    Released(OffBallRoute),
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ScreenProgress {
    active: Option<ActiveScreen>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
struct ActiveScreen {
    roster: u8,
    sent_tick: u32,
    anchor_m: [f64; 2],
    beneficiary: u8,
    stage: ScreenStage,
    last_tick: Option<u32>,
    last_visible_distance: Option<f64>,
    release_route: Option<OffBallRoute>,
}

impl CanonicalLeBytes for ScreenProgress {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.active.is_some().write_canonical_le(out);
        if let Some(screen) = self.active {
            screen.roster.write_canonical_le(out);
            screen.sent_tick.write_canonical_le(out);
            write_finite(screen.anchor_m, out);
            screen.beneficiary.write_canonical_le(out);
            out.push(match screen.stage {
                ScreenStage::Approaching => 0,
                ScreenStage::Planted => 1,
                ScreenStage::Engaged => 2,
                ScreenStage::Released => 3,
            });
            screen.last_tick.write_canonical_le(out);
            screen
                .last_visible_distance
                .map(f64::to_bits)
                .write_canonical_le(out);
            screen.release_route.write_canonical_le(out);
        }
    }

    fn read_canonical_le(r: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        if !bool::read_canonical_le(r)? {
            return Ok(Self::default());
        }
        let roster = u8::read_canonical_le(r)?;
        let sent_tick = u32::read_canonical_le(r)?;
        let anchor_m = read_finite(r)?;
        let beneficiary = u8::read_canonical_le(r)?;
        let stage = match r.read_u8()? {
            0 => ScreenStage::Approaching,
            1 => ScreenStage::Planted,
            2 => ScreenStage::Engaged,
            3 => ScreenStage::Released,
            value => {
                return Err(DecodeError::InvalidEnumValue {
                    field: "screen stage",
                    value: value.into(),
                })
            }
        };
        let last_tick = Option::<u32>::read_canonical_le(r)?;
        let last_visible_distance = Option::<u64>::read_canonical_le(r)?.map(f64::from_bits);
        let release_route = Option::<OffBallRoute>::read_canonical_le(r)?;
        Ok(Self {
            active: Some(ActiveScreen {
                roster,
                sent_tick,
                anchor_m,
                beneficiary,
                stage,
                last_tick,
                last_visible_distance,
                release_route,
            }),
        })
    }
}

impl ScreenProgress {
    pub(crate) fn valid_at(&self, roster: u8, completed_tick: u32) -> bool {
        self.active.is_none_or(|screen| {
            screen.roster == roster
                && screen.beneficiary != roster
                && screen.beneficiary / 15 == roster / 15
                && screen.anchor_m.into_iter().all(f64::is_finite)
                && screen
                    .last_tick
                    .is_some_and(|tick| (screen.sent_tick..=completed_tick).contains(&tick))
                && screen
                    .last_visible_distance
                    .is_none_or(|d| d.is_finite() && d >= 0.0)
                && if screen.stage == ScreenStage::Released {
                    matches!(
                        screen.release_route,
                        Some(
                            OffBallRoute::RollToRim
                                | OffBallRoute::ShortRoll
                                | OffBallRoute::PopOut
                                | OffBallRoute::Slip
                                | OffBallRoute::GortatRoute
                        )
                    )
                } else {
                    screen.release_route.is_none()
                }
        })
    }

    pub fn stage(&self) -> Option<ScreenStage> {
        self.active.map(|screen| screen.stage)
    }

    /// Advance at most once per tick for the delivered assignment. Stale player
    /// sightings cannot establish use, separation, or pressure.
    pub fn advance(
        &mut self,
        view: &PlayerObservation,
        facts: OwnScreenFacts,
    ) -> Option<ScreenDirective> {
        let assignment = view.instruction.and_then(|instruction| {
            let AssignedRole::Screen {
                anchor_m,
                beneficiary,
            } = instruction.role
            else {
                return None;
            };
            (instruction.recipient == view.own.roster
                && instruction.sent_tick <= view.tick
                && view.tick < instruction.expires_at_tick
                && anchor_m.into_iter().all(f64::is_finite)
                && beneficiary != view.own.roster
                && view
                    .own
                    .side
                    .team_index()
                    .is_some_and(|side| usize::from(beneficiary) / 15 == side))
            .then_some((instruction.sent_tick, anchor_m, beneficiary))
        });
        let Some((sent_tick, anchor_m, beneficiary)) =
            assignment.filter(|_| !view.own.controls_ball)
        else {
            self.active = None;
            return None;
        };
        if self.active.is_none_or(|active| {
            (
                active.roster,
                active.sent_tick,
                active.anchor_m,
                active.beneficiary,
            ) != (view.own.roster, sent_tick, anchor_m, beneficiary)
        }) {
            self.active = Some(ActiveScreen {
                roster: view.own.roster,
                sent_tick,
                anchor_m,
                beneficiary,
                stage: ScreenStage::Approaching,
                last_tick: None,
                last_visible_distance: None,
                release_route: None,
            });
        }
        let active = self.active.as_mut()?;
        if active.last_tick.is_some_and(|last| last >= view.tick) {
            return None;
        }
        let [x, y, z] = view.own.position_m;
        let own = [x, y];
        let beneficiary_cue = view.players[usize::from(beneficiary)].current();
        let visible_distance =
            beneficiary_cue.map(|cue| planar_distance(own, [cue.position_m[0], cue.position_m[1]]));
        let approach_distance = planar_distance(own, anchor_m);
        let previous_distance = active
            .last_visible_distance
            .filter(|_| active.last_tick.and_then(|last| last.checked_add(1)) == Some(view.tick));
        let crossing = previous_distance.zip(visible_distance);
        active.last_tick = Some(view.tick);
        active.last_visible_distance = visible_distance;
        let pressure = |at| {
            view.players
                .iter()
                .filter_map(|p| p.current())
                .filter(|p| {
                    p.side == view.own.side.opponent()
                        && planar_distance(at, [p.position_m[0], p.position_m[1]])
                            <= PRESSURE_RADIUS_M
                })
                .take(2)
                .count()
        };

        // A rule or execution-owned exit must end the current planted/engaged
        // state. Keep the assignment so a later tick can retry the screen after
        // the forced route is complete; do not turn the exit into a strategy
        // release event or consume the same release twice.
        if facts.forced_exit && active.stage != ScreenStage::Released {
            active.stage = ScreenStage::Approaching;
            active.release_route = None;
            return Some(ScreenDirective::Move(OffBallRoute::ApproachScreen {
                anchor_m,
            }));
        }

        let directive = match active.stage {
            ScreenStage::Approaching => {
                let [vx, vy, vz] = view.own.velocity_m_s;
                let at_anchor = approach_distance <= PLANT_RADIUS_M
                    && z <= 0.02
                    && vz <= 0.0
                    && libm::hypot(vx, vy) <= PLANT_SPEED_M_S;
                if at_anchor && facts.planted {
                    // A contact observed on the same tick that confirms the
                    // actor planted is a valid first contact. Consume it here
                    // instead of waiting for a later tick and losing the cue.
                    active.stage = if facts.felt_contact {
                        ScreenStage::Engaged
                    } else {
                        ScreenStage::Planted
                    };
                    ScreenDirective::Hold
                } else if approach_distance > PLANT_RADIUS_M && pressure(anchor_m) == 2 {
                    release(active, OffBallRoute::Slip)
                } else if at_anchor {
                    ScreenDirective::Plant(InteractionIntent::SetScreen)
                } else {
                    ScreenDirective::Move(OffBallRoute::ApproachScreen { anchor_m })
                }
            }
            ScreenStage::Planted => {
                let used = crossing.is_some_and(|(before, now)| {
                    now <= USE_RADIUS_M && before - now >= 0.10 && before - now <= MAX_SEEN_STEP_M
                });
                if !facts.planted {
                    active.stage = ScreenStage::Approaching;
                    active.release_route = None;
                    ScreenDirective::Move(OffBallRoute::ApproachScreen { anchor_m })
                } else {
                    if facts.felt_contact || used {
                        active.stage = ScreenStage::Engaged;
                    }
                    ScreenDirective::Hold
                }
            }
            ScreenStage::Engaged => {
                // Losing the planted state invalidates the old engagement. The
                // same assignment may approach and plant again, but it cannot
                // remain Engaged while the actor is no longer set.
                if !facts.planted {
                    active.stage = ScreenStage::Approaching;
                    active.release_route = None;
                    return Some(ScreenDirective::Move(OffBallRoute::ApproachScreen {
                        anchor_m,
                    }));
                }
                let cleared = crossing.is_some_and(|(before, now)| {
                    before < CLEAR_RADIUS_M
                        && now >= CLEAR_RADIUS_M
                        && now - before <= MAX_SEEN_STEP_M
                });
                if let Some(cue) = beneficiary_cue.filter(|_| cleared) {
                    let [bx, by, _] = cue.position_m;
                    let attack = crate::rules::attack_direction(
                        view.quarter,
                        view.own.side.team_index().unwrap_or(0),
                    );
                    let route = if pressure([bx, by]) == 2 {
                        OffBallRoute::ShortRoll
                    } else if cue.velocity_m_s[0] * attack >= 0.8 {
                        OffBallRoute::RollToRim
                    } else {
                        OffBallRoute::PopOut
                    };
                    release(active, route)
                } else {
                    ScreenDirective::Hold
                }
            }
            // `Released` is an event, not a persistent route instruction. The
            // first crossing emitted it when the stage changed; subsequent ticks
            // preserve the terminal stage without rebuilding the old intent.
            ScreenStage::Released => return None,
        };
        Some(directive)
    }
}

fn planar_distance(a: [f64; 2], b: [f64; 2]) -> f64 {
    libm::hypot(a[0] - b[0], a[1] - b[1])
}

fn release(screen: &mut ActiveScreen, route: OffBallRoute) -> ScreenDirective {
    screen.stage = ScreenStage::Released;
    screen.release_route = Some(route);
    ScreenDirective::Released(route)
}
