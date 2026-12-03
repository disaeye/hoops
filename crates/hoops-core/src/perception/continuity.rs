//! Exact finite floats and bounded perception memory for the native checkpoint.

use crate::{CanonicalLeBytes, CanonicalReader, DecodeError};

use super::{roster_side, BallCue, BodyCue, PlayerCue, PlayerMemory, Seen};

pub(crate) fn write_finite<const N: usize>(values: [f64; N], out: &mut Vec<u8>) {
    values.map(f64::to_bits).write_canonical_le(out);
}

pub(crate) fn read_finite<const N: usize>(
    r: &mut CanonicalReader<'_>,
) -> Result<[f64; N], DecodeError> {
    let values = <[u64; N]>::read_canonical_le(r)?.map(f64::from_bits);
    if !values.into_iter().all(f64::is_finite) {
        return Err(DecodeError::NonFiniteValue);
    }
    Ok(values)
}

impl CanonicalLeBytes for PlayerMemory {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.observer.write_canonical_le(out);
        for player in &self.players {
            player.is_some().write_canonical_le(out);
            if let Some(Seen { tick, value }) = player {
                tick.write_canonical_le(out);
                write_finite(value.position_m, out);
                write_finite(value.velocity_m_s, out);
                out.push(match value.body {
                    BodyCue::Ordinary => 0,
                    BodyCue::ShotMotion => 1,
                    BodyCue::PlantedScreen => 2,
                });
            }
        }
        self.ball.is_some().write_canonical_le(out);
        if let Some(Seen { tick, value }) = self.ball {
            tick.write_canonical_le(out);
            write_finite(value.position_m, out);
            write_finite(value.velocity_m_s, out);
            value.holder.write_canonical_le(out);
            value.airborne.write_canonical_le(out);
        }
    }

    fn read_canonical_le(r: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let observer = Option::<u8>::read_canonical_le(r)?;
        let mut players = [None; 30];
        for (roster, p) in players.iter_mut().enumerate() {
            if bool::read_canonical_le(r)? {
                let tick = u32::read_canonical_le(r)?;
                let position_m = read_finite(r)?;
                let velocity_m_s = read_finite(r)?;
                let body = match r.read_u8()? {
                    0 => BodyCue::Ordinary,
                    1 => BodyCue::ShotMotion,
                    2 => BodyCue::PlantedScreen,
                    value => {
                        return Err(DecodeError::InvalidEnumValue {
                            field: "body cue",
                            value: value.into(),
                        })
                    }
                };
                let roster = roster as u8;
                let side = roster_side(roster).expect("fixed roster array");
                *p = Some(Seen {
                    tick,
                    value: PlayerCue {
                        roster,
                        side,
                        position_m,
                        velocity_m_s,
                        body,
                    },
                });
            }
        }
        let ball = if bool::read_canonical_le(r)? {
            Some(Seen {
                tick: u32::read_canonical_le(r)?,
                value: BallCue {
                    position_m: read_finite(r)?,
                    velocity_m_s: read_finite(r)?,
                    holder: Option::<u8>::read_canonical_le(r)?,
                    airborne: bool::read_canonical_le(r)?,
                },
            })
        } else {
            None
        };
        Ok(Self {
            observer,
            players,
            ball,
        })
    }
}

impl PlayerMemory {
    pub(crate) fn valid_at(&self, roster: u8, completed_tick: u32) -> bool {
        self.observer == Some(roster)
            && self.players.iter().flatten().all(|seen| {
                seen.tick <= completed_tick
                    && seen.value.roster != roster
                    && seen
                        .value
                        .position_m
                        .into_iter()
                        .chain(seen.value.velocity_m_s)
                        .all(f64::is_finite)
            })
            && self.ball.is_none_or(|seen| {
                seen.tick <= completed_tick
                    && seen.value.holder.is_none_or(|holder| holder < 30)
                    && seen
                        .value
                        .position_m
                        .into_iter()
                        .chain(seen.value.velocity_m_s)
                        .all(f64::is_finite)
            })
    }
}
