//! Bounded perception validity checks for actor-local continuity.

use super::PlayerMemory;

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
