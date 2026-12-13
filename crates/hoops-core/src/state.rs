// Domain match/ball/player/team state (`PIM`). Canonical bytes live in
// `wire_schema_v1::state`.
use core::fmt;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::commands::{BoundedCommandQueue, BoundedDedupWindow32, PlayId};
use crate::defense_plan::TeamDefensePlan;
use crate::enums::*;

pub const MAX_FT_QUEUE_DEPTH: usize = 8;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct CommentsIILOrigin {
    pub kind: u8,
    pub start_gc_rem_10us: u32,
    pub start_sc_rem_10us: Option<u32>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct MandatoryTimeoutState {
    pub slot_under_7m_taken: bool,
    pub slot_under_3m_taken: bool,
    pub slot_under_3m_completed: bool,
    pub first_mandatory_charged_to: Option<CommandSide>,
}

/// 33x9 RNG counter array wrapper with manual Serde & CanonicalLeBytes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct RngSampleCounters(pub [[u16; 9]; 33]);

impl Default for RngSampleCounters {
    fn default() -> Self {
        Self([[0u16; 9]; 33])
    }
}

impl fmt::Debug for RngSampleCounters {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "RngSampleCounters([[u16; 9]; 33])")
    }
}

impl Serialize for RngSampleCounters {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeTuple;
        let mut t = serializer.serialize_tuple(33)?;
        for row in &self.0 {
            t.serialize_element(row)?;
        }
        t.end()
    }
}

impl<'de> Deserialize<'de> for RngSampleCounters {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = RngSampleCounters;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                write!(f, "[[u16; 9]; 33]")
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                let mut arr = [[0u16; 9]; 33];
                for (i, slot) in arr.iter_mut().enumerate() {
                    *slot = seq
                        .next_element::<[u16; 9]>()?
                        .ok_or_else(|| serde::de::Error::invalid_length(i, &self))?;
                }
                Ok(RngSampleCounters(arr))
            }
        }
        deserializer.deserialize_tuple(33, V)
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct RuleCallSnapshot {
    pub rule_code: RuleCode,
    pub offending_side: CommandSide,
    pub offender_roster_idx: RosterIdx,
    pub victim_roster_idx: Option<RosterIdx>,
    pub points_if_made: u8,
    pub ft_count: u8,
    pub is_shooting_foul: bool,
    pub in_shooting_motion_before_whistle: bool,
    pub foul_occurred_after_shooting_motion_started: bool,
    pub whistle_after_shooting_motion_started: bool,
    pub oob_simultaneous_with_made_fg: bool,
    pub official_not_reasonably_certain: bool,
    pub basket_made_on_play: bool,
    pub ball_in_frontcourt_at_call: bool,
    pub interruption_spot: InboundSpot,
    pub stoppage_sideline_side: CourtSideLine,
    pub restart_shot_clock_ds: Option<u16>,
    pub foul_category: u8,
}

impl Default for RuleCallSnapshot {
    fn default() -> Self {
        Self {
            rule_code: RuleCode::NONE,
            offending_side: CommandSide::Home,
            offender_roster_idx: ROSTER_IDX_NONE,
            victim_roster_idx: None,
            points_if_made: 0,
            ft_count: 0,
            is_shooting_foul: false,
            in_shooting_motion_before_whistle: false,
            foul_occurred_after_shooting_motion_started: false,
            whistle_after_shooting_motion_started: false,
            oob_simultaneous_with_made_fg: false,
            official_not_reasonably_certain: false,
            basket_made_on_play: false,
            ball_in_frontcourt_at_call: false,
            interruption_spot: InboundSpot::NearestToInterruption,
            stoppage_sideline_side: CourtSideLine::TableSide,
            restart_shot_clock_ds: None,
            foul_category: 0,
        }
    }
}

#[repr(transparent)]
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct EligibleSidesMask(pub u8);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PendingRuling {
    pub ruling_id: u64,
    pub whistle_tick: u32,
    pub window_open_tick: u32,
    pub request_seq: u32,
    pub window_epoch: u32,
    pub challenge_attempts_in_window: u8,
    pub window_state: ChallengeWindowState,
    pub window_kind: ChallengeWindowKind,
    pub perceived_call: RuleCallSnapshot,
    pub ground_truth: RuleCallSnapshot,
    pub eligible_sides: EligibleSidesMask,
    pub period_expired_after_ruling: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct PendingFibaHccRequest {
    pub requester: CommandSide,
    pub target_event_seq: u64,
    pub request_seq: u32,
    pub enqueued_ingress_seq: u64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct FtSeriesSpec {
    pub shooter_roster_idx: RosterIdx,
    pub total_shots: u8,
    pub shots_remaining: u8,
    pub is_technical_or_flagrant: bool,
    pub on_complete: PostFtOutcome,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct BoundedFtQueue {
    pub items: [Option<FtSeriesSpec>; MAX_FT_QUEUE_DEPTH],
    pub len: u8,
}

impl BoundedFtQueue {
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
    pub fn clear(&mut self) {
        self.items = [None; MAX_FT_QUEUE_DEPTH];
        self.len = 0;
    }
    pub fn push(&mut self, spec: FtSeriesSpec) -> bool {
        if (self.len as usize) >= MAX_FT_QUEUE_DEPTH {
            return false;
        }
        self.items[self.len as usize] = Some(spec);
        self.len += 1;
        true
    }
    pub fn top_mut(&mut self) -> Option<&mut FtSeriesSpec> {
        if self.len == 0 {
            None
        } else {
            self.items[(self.len - 1) as usize].as_mut()
        }
    }
    pub fn pop(&mut self) -> Option<FtSeriesSpec> {
        if self.len == 0 {
            return None;
        }
        self.len -= 1;
        self.items[self.len as usize].take()
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeferredShotFoul {
    pub call: RuleCallSnapshot,
    pub whistle_tick: u32,
    pub whistle_game_clock_ds: u16,
}

/// 20-field ShotContext (§2.4 / §3.3).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ShotContext {
    pub shot_id: u32,
    pub shooter_roster_idx: RosterIdx,
    pub assist_roster_idx: Option<RosterIdx>,
    pub blocker_roster_idx: Option<RosterIdx>,
    pub shot_value: u8,
    pub ground_truth_is_three_pointer: bool,
    pub release_zone: u8,
    pub release_x_mm: i16,
    pub release_y_mm: i16,
    pub intended_outcome: IntendedOutcomeClass,
    pub release_tick: u32,
    pub release_game_clock_ds: u16,
    pub whistle_tick: Option<u32>,
    pub whistle_game_clock_ds: Option<u16>,
    pub deferred_foul_call: Option<DeferredShotFoul>,
    pub flight_resolved_tick: Option<u32>,
    pub basket_scored_tick: Option<u32>,
    pub rim_touched: bool,
    pub backboard_contact: BackboardContact,
    pub released_before_shot_clock_zero: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct InboundContext {
    pub side: CommandSide,
    pub spot: InboundSpot,
    pub sideline_side: CourtSideLine,
    pub allow_endline_run: bool,
    pub stop_clock_until_touch: bool,
    pub inbound_ball_at_disposal: bool,
    pub inbound_touched_court_player: bool,
    pub inbound_5s_timer_ds: u8,
    pub original_spot: InboundSpot,
    pub pending_shot_clock_ds: Option<u16>,
    pub is_period_start_arrow_inbound: bool,
    pub allow_both_sides_advance: bool,
    pub post_made_fg: bool,
    pub post_made_last_ft: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct JumpBallContext {
    pub spot: JumpBallSpot,
    pub jumpers: [u8; 2],
    pub toss_timer_ds: u8,
    pub ball_tossed: bool,
    pub ball_tapped: bool,
    pub is_opening_tip: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeadTimeRecord {
    pub duration_ds: u16,
    pub reason_tag: u8,
}

#[repr(u8)]
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum SuspendedGameState {
    Inbound(InboundContext) = 0,
    FreeThrows = 1,
    JumpBall(JumpBallContext) = 2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BoundedSuspendedStack<const N: usize> {
    pub items: [Option<SuspendedGameState>; N],
    pub len: u8,
}

impl<const N: usize> Default for BoundedSuspendedStack<N> {
    fn default() -> Self {
        Self {
            items: [None; N],
            len: 0,
        }
    }
}

impl<const N: usize> serde::Serialize for BoundedSuspendedStack<N> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut s = serializer.serialize_struct("BoundedSuspendedStack", 2)?;
        let active = (self.len as usize).min(N);
        s.serialize_field("items", &&self.items[..active])?;
        s.serialize_field("len", &self.len)?;
        s.end()
    }
}

impl<'de, const N: usize> serde::Deserialize<'de> for BoundedSuspendedStack<N> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Helper {
            items: Vec<Option<SuspendedGameState>>,
            len: u8,
        }
        let h = Helper::deserialize(deserializer)?;
        if (h.len as usize) > N || h.items.len() > N {
            return Err(serde::de::Error::custom("BoundedSuspendedStack overflow"));
        }
        let mut items = [None; N];
        for (i, item) in h.items.into_iter().enumerate() {
            items[i] = item;
        }
        Ok(Self { items, len: h.len })
    }
}

impl<const N: usize> BoundedSuspendedStack<N> {
    pub fn push(&mut self, item: SuspendedGameState) -> bool {
        if (self.len as usize) >= N {
            return false;
        }
        self.items[self.len as usize] = Some(item);
        self.len += 1;
        true
    }

    pub fn pop(&mut self) -> Option<SuspendedGameState> {
        if self.len == 0 {
            return None;
        }
        self.len -= 1;
        self.items[self.len as usize].take()
    }

    pub fn clear(&mut self) {
        self.items = [None; N];
        self.len = 0;
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct ReviewableEventEntry {
    pub event_seq: u64,
    pub tick: u32,
    pub quarter: u8,
    pub game_clock_ds: u16,
    pub points_awarded: u8,
    pub original_rule_code: u16,
    pub scorer_side: Option<CommandSide>,
    pub shooter_roster_idx: Option<RosterIdx>,
    pub assist_roster_idx: Option<RosterIdx>,
    pub blocker_roster_idx: Option<RosterIdx>,
    pub original_is_three_pointer: bool,
    pub original_fga_counted: bool,
    pub stoppage_occurred_since: bool,
    pub shot_clock_expired_before_release: bool,
    pub ground_truth_is_three_pointer: bool,
    pub ground_truth_oob_by_side: Option<CommandSide>,
    pub ground_truth_goaltend_violation: bool,
    pub ground_truth_def_foul_after_motion_start: bool,
    pub official_not_reasonably_certain: bool,
}

/// 256-slot bounded reviewable event ring with 2-tier eviction (§2.3 / §3.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundedReviewableEventRing<const N: usize> {
    pub head: u16,
    pub len: u16,
    pub entries: Box<[ReviewableEventEntry; N]>,
}

impl<const N: usize> Default for BoundedReviewableEventRing<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> BoundedReviewableEventRing<N> {
    pub fn new() -> Self {
        Self {
            head: 0,
            len: 0,
            entries: Box::new([ReviewableEventEntry::default(); N]),
        }
    }

    pub fn find_by_event_seq(&self, event_seq: u64) -> Option<&ReviewableEventEntry> {
        for i in 0..(self.len as usize).min(N) {
            if self.entries[i].event_seq == event_seq {
                return Some(&self.entries[i]);
            }
        }
        None
    }

    pub fn find_by_event_seq_mut(&mut self, event_seq: u64) -> Option<&mut ReviewableEventEntry> {
        let len = (self.len as usize).min(N);
        for i in 0..len {
            if self.entries[i].event_seq == event_seq {
                return Some(&mut self.entries[i]);
            }
        }
        None
    }

    pub fn mark_stoppage_occurred(&mut self, up_to_event_seq: u64) {
        for i in 0..(self.len as usize).min(N) {
            if self.entries[i].event_seq <= up_to_event_seq {
                self.entries[i].stoppage_occurred_since = true;
            }
        }
    }

    /// Push entry; if full, apply Tier-1 (`stoppage_occurred_since && !pinned`) then Tier-2 (oldest `!pinned`).
    /// Returns `Some(evicted_event_seq)` if an entry was evicted.
    pub fn push_with_eviction(
        &mut self,
        entry: ReviewableEventEntry,
        pinned_event_seqs: &[u64],
    ) -> Option<u64> {
        let cur_len = self.len as usize;
        if cur_len < N {
            self.entries[cur_len] = entry;
            self.len += 1;
            return None;
        }
        // Tier 1: oldest with stoppage_occurred_since && !pinned
        let mut best_idx: Option<usize> = None;
        let mut best_seq = u64::MAX;
        for i in 0..N {
            let e = &self.entries[i];
            if e.stoppage_occurred_since
                && !pinned_event_seqs.contains(&e.event_seq)
                && e.event_seq < best_seq
            {
                best_seq = e.event_seq;
                best_idx = Some(i);
            }
        }
        // Tier 2: oldest unpinned
        if best_idx.is_none() {
            for i in 0..N {
                let e = &self.entries[i];
                if !pinned_event_seqs.contains(&e.event_seq) && e.event_seq < best_seq {
                    best_seq = e.event_seq;
                    best_idx = Some(i);
                }
            }
        }
        let idx = best_idx.unwrap_or(0);
        let evicted_seq = self.entries[idx].event_seq;
        self.entries[idx] = entry;
        self.head = ((idx + 1) % N) as u16;
        Some(evicted_seq)
    }
}

impl<const N: usize> Serialize for BoundedReviewableEventRing<N> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut s = serializer.serialize_struct("BoundedReviewableEventRing", 3)?;
        s.serialize_field("head", &self.head)?;
        s.serialize_field("len", &self.len)?;
        let active: Vec<&ReviewableEventEntry> = self.entries.iter().collect();
        s.serialize_field("entries", &active)?;
        s.end()
    }
}

impl<'de, const N: usize> Deserialize<'de> for BoundedReviewableEventRing<N> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Helper {
            head: u16,
            len: u16,
            entries: Vec<ReviewableEventEntry>,
        }
        let h = Helper::deserialize(deserializer)?;
        if h.entries.len() != N {
            return Err(serde::de::Error::invalid_length(
                h.entries.len(),
                &"ring size N",
            ));
        }
        let mut arr = Box::new([ReviewableEventEntry::default(); N]);
        for (i, item) in h.entries.into_iter().enumerate() {
            arr[i] = item;
        }
        Ok(Self {
            head: h.head,
            len: h.len,
            entries: arr,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BoundedSubQueue<const N: usize> {
    pub len: u8,
    pub entries: [(CommandSide, u8, u8); N],
}

impl<const N: usize> Default for BoundedSubQueue<N> {
    fn default() -> Self {
        Self {
            len: 0,
            entries: [(CommandSide::Home, 0, 0); N],
        }
    }
}

impl<const N: usize> serde::Serialize for BoundedSubQueue<N> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut s = serializer.serialize_struct("BoundedSubQueue", 2)?;
        let active = (self.len as usize).min(N);
        s.serialize_field("len", &self.len)?;
        s.serialize_field("entries", &&self.entries[..active])?;
        s.end()
    }
}

impl<'de, const N: usize> serde::Deserialize<'de> for BoundedSubQueue<N> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Helper {
            len: u8,
            entries: Vec<(CommandSide, u8, u8)>,
        }
        let h = Helper::deserialize(deserializer)?;
        if (h.len as usize) > N || h.entries.len() > N {
            return Err(serde::de::Error::custom("BoundedSubQueue overflow"));
        }
        let mut entries = [(CommandSide::Home, 0, 0); N];
        for (i, e) in h.entries.into_iter().enumerate() {
            entries[i] = e;
        }
        Ok(Self {
            len: h.len,
            entries,
        })
    }
}

impl<const N: usize> BoundedSubQueue<N> {
    pub fn new() -> Self {
        Self {
            len: 0,
            entries: [(CommandSide::Home, ROSTER_IDX_NONE, ROSTER_IDX_NONE); N],
        }
    }

    pub fn push(&mut self, side: CommandSide, out_r: u8, in_r: u8) -> bool {
        if (self.len as usize) >= N {
            return false;
        }
        self.entries[self.len as usize] = (side, out_r, in_r);
        self.len += 1;
        true
    }

    pub fn clear(&mut self) {
        self.len = 0;
        self.entries = [(CommandSide::Home, ROSTER_IDX_NONE, ROSTER_IDX_NONE); N];
    }
}

/// 12-field FootworkRecord (§6.1.1).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct FootworkRecord {
    pub dribble_status: DribbleStatus,
    pub gather_tick: Option<u32>,
    pub gather_game_clock_ds: Option<u16>,
    pub gather_on_air_catch: bool,
    pub pivot_foot: PivotFoot,
    pub pivot_pos_mm: Option<(i16, i16)>,
    pub steps_since_gather: u8,
    pub landed_simultaneously_after_step1: bool,
    pub jump_tick: Option<u32>,
    pub release_tick: Option<u32>,
    pub pivot_lifted_for_shot_or_pass: bool,
    pub foot_touched_down_while_lifted: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct AdaptiveCoverageState {
    pub active_coverage: PnrCoverageKind,
    pub n_possessions: u16,
    pub observed_points: u32,
    pub escalated: bool,
    pub cooldown_remaining: u8,
}

impl Default for AdaptiveCoverageState {
    fn default() -> Self {
        Self {
            active_coverage: PnrCoverageKind::Drop,
            n_possessions: 0,
            observed_points: 0,
            escalated: false,
            cooldown_remaining: 0,
        }
    }
}

/// Validated global court slot (`0..=4` home lineup, `5..=9` away lineup).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CourtSlot(u8);

impl CourtSlot {
    pub const fn from_team_pos(team_idx: usize, lineup_pos: usize) -> Option<Self> {
        if team_idx < 2 && lineup_pos < 5 {
            Some(Self((team_idx * 5 + lineup_pos) as u8))
        } else {
            None
        }
    }

    pub const fn try_from_raw(raw: u8) -> Option<Self> {
        if raw < 10 {
            Some(Self(raw))
        } else {
            None
        }
    }

    pub const fn new_checked(raw: u8) -> Self {
        assert!(raw < 10, "CourtSlot out of range 0..10");
        Self(raw)
    }

    pub const fn raw(self) -> u8 {
        self.0
    }

    pub const fn team_index(self) -> usize {
        (self.0 as usize) / 5
    }

    pub const fn lineup_pos(self) -> usize {
        (self.0 as usize) % 5
    }
}

/// Playbook role (`0..=4`) -> lineup position (`0..=4`) mapping, where `None`
/// marks an unassigned role on a short-handed lineup (`0xFF` on the wire).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct RoleBindings([Option<u8>; 5]);

impl RoleBindings {
    pub const fn identity() -> Self {
        Self([Some(0), Some(1), Some(2), Some(3), Some(4)])
    }

    pub const fn empty() -> Self {
        Self([None; 5])
    }

    pub fn from_raw_slots(raw: [u8; 5]) -> Self {
        Self(raw.map(|v| (v < 5).then_some(v)))
    }

    pub fn try_from_raw_slots(raw: [u8; 5]) -> Option<Self> {
        let mut slots = [None; 5];
        for (dest, v) in slots.iter_mut().zip(raw) {
            if v < 5 {
                *dest = Some(v);
            } else if v == ROSTER_IDX_NONE {
                *dest = None;
            } else {
                return None;
            }
        }
        Some(Self(slots))
    }

    pub fn to_raw_slots(self) -> [u8; 5] {
        self.0.map(|slot| slot.unwrap_or(ROSTER_IDX_NONE))
    }

    pub fn slot_for_role(&self, role: usize) -> Option<usize> {
        self.0.get(role.min(4)).copied().flatten().map(usize::from)
    }

    pub fn role_for_slot(&self, lineup_pos: usize) -> Option<usize> {
        self.0
            .iter()
            .position(|&slot| slot.is_some_and(|pos| usize::from(pos) == lineup_pos))
    }

    pub fn role_for_slot_or_default(&self, lineup_pos: usize) -> usize {
        self.role_for_slot(lineup_pos).unwrap_or(lineup_pos).min(4)
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct PassFlightContext {
    pub passer_slot: CourtSlot,
    pub target_slot: CourtSlot,
    pub pass_kind: u8,
    pub is_extra_pass: bool,
    pub ticks_elapsed: u16,
    pub total_flight_ticks: u16,
    pub start_pos_m: [f64; 3],
    pub target_pos_m: [f64; 3],
    pub intercepted_by: Option<u8>,
    pub will_bobble: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct PlayerRuntimeState {
    pub is_present: bool,
    pub on_court_slot: Option<u8>,
    pub x_m: f64,
    pub y_m: f64,
    pub vx_m_s: f64,
    pub vy_m_s: f64,
    pub facing_rad: f64,
    pub action_state: PlayerActionState,
    pub action_timer_ds: u16,
    pub footwork: FootworkRecord,
    pub burst_energy: f64,
    pub cumulative_stamina: f64,
    pub rhythm_score: f64,
    pub personal_fouls: u8,
    pub foul_out_seq: Option<u8>,
    pub tech_unsportsmanlike_count: u8,
    pub tech_non_unsportsmanlike_count: u8,
    pub unsportsmanlike_fouls: u8,
    pub flagrant1_count: u8,
    pub flagrant2_count: u8,
    pub disqualifying_count: u8,
    pub ejected: bool,
    pub fouled_out_staying_on_court: bool,
    pub locked_out_for_game: bool,
    pub stint_lock_remaining_live_ticks: u16,
    pub fiba_sub_reentry_lock: FibaSubReentryLock,
    pub injury_state: PlayerInjuryState,
    pub court_time_live_ds: u32,
    pub paint_timer_ds: u16,
    pub exiting_paint_grace_ticks: u8,
    pub feet_set_ticks: u16,
    pub lgp_established_tick: Option<u32>,
    pub caught_ball_inside_ldb: bool,
    pub z_m: f64,
    pub vz_m_s: f64,
    pub oob_reentry_pending: bool,
    pub dribbles_since_catch: u8,
    pub offball_cut_kind: u8,
    pub offball_cut_timer_ds: u8,
    pub offball_cut_side: i8,
    pub help_reaction_timer_ds: u8,
    pub help_target_valid: bool,
    pub help_committed_xy: [f64; 2],
    /// 接触 / 落地 / 扑防过冲后的平衡恢复剩余拍数，期间转向与加速能力下降
    #[serde(default)]
    pub contact_recovery_ticks: u8,
    /// 投篮前摇剩余拍数，归零时球离手
    #[serde(default)]
    pub shot_windup_ticks: u8,
    /// 投篮假动作剩余拍数
    #[serde(default)]
    pub pump_fake_ticks: u8,
    /// 防守人骑髋跟随持球人的累计拍数，用于截断骑髋
    #[serde(default)]
    pub hip_ride_ticks: u8,
}

impl Default for PlayerRuntimeState {
    fn default() -> Self {
        Self {
            is_present: false,
            on_court_slot: None,
            x_m: 0.0,
            y_m: 0.0,
            vx_m_s: 0.0,
            vy_m_s: 0.0,
            facing_rad: 0.0,
            action_state: PlayerActionState::Idle,
            action_timer_ds: 0,
            footwork: FootworkRecord::default(),
            burst_energy: 100.0,
            cumulative_stamina: 100.0,
            rhythm_score: 0.0,
            personal_fouls: 0,
            foul_out_seq: None,
            tech_unsportsmanlike_count: 0,
            tech_non_unsportsmanlike_count: 0,
            unsportsmanlike_fouls: 0,
            flagrant1_count: 0,
            flagrant2_count: 0,
            disqualifying_count: 0,
            ejected: false,
            fouled_out_staying_on_court: false,
            locked_out_for_game: false,
            stint_lock_remaining_live_ticks: 0,
            fiba_sub_reentry_lock: FibaSubReentryLock::None,
            injury_state: PlayerInjuryState::Healthy,
            court_time_live_ds: 0,
            paint_timer_ds: 0,
            exiting_paint_grace_ticks: 0,
            feet_set_ticks: 0,
            lgp_established_tick: None,
            caught_ball_inside_ldb: false,
            z_m: 0.0,
            vz_m_s: 0.0,
            oob_reentry_pending: false,
            dribbles_since_catch: 0,
            offball_cut_kind: 0,
            offball_cut_timer_ds: 0,
            offball_cut_side: 1,
            help_reaction_timer_ds: 0,
            help_target_valid: false,
            help_committed_xy: [0.0, 0.0],
            contact_recovery_ticks: 0,
            shot_windup_ticks: 0,
            pump_fake_ticks: 0,
            hip_ride_ticks: 0,
        }
    }
}

/// 前摇期间保留投篮球员和合球前的接球投篮状态。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct PendingShotRelease {
    pub shooter_roster_idx: u8,
    pub is_catch_and_shoot: bool,
    /// 上摇期间已判定的投篮犯规：投篮动作已启动但球尚未离手时，防守人接触投篮人
    /// （NBA Rule 4 §XI / FIBA Art. 15.1.2–15.1.3、OBRI 15-4/15-7），
    /// 判投篮犯规并让该次投篮延续至飞行结算。
    pub deferred_foul: Option<DeferredShotFoul>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BallRuntimeState {
    pub position_m: [f64; 3],
    pub velocity_m_s: [f64; 3],
    pub ball_state: BallState,
    pub owner_slot: Option<u8>,
    pub last_touched_by_slot: Option<u8>,
    pub last_team_control_side: Option<CommandSide>,
    pub shot_ctx: Option<ShotContext>,
    pub pass_ctx: Option<PassFlightContext>,
    pub live_ball_03s_restricted: bool,
    pub rim_touched_this_shot: bool,
    pub backboard_contact_this_shot: BackboardContact,
    pub passes_over_backboard_top_plane: bool,
    pub last_passer_roster_idx: Option<u8>,
    pub last_pass_completed_tick: u32,
    /// 投篮前摇期间等待释放的投篮参数
    #[serde(default)]
    pub pending_release: Option<PendingShotRelease>,
}

impl Default for BallRuntimeState {
    fn default() -> Self {
        Self {
            position_m: [0.0, 0.0, 2.5],
            velocity_m_s: [0.0, 0.0, 0.0],
            ball_state: BallState::Dead,
            owner_slot: None,
            last_touched_by_slot: None,
            last_team_control_side: None,
            shot_ctx: None,
            pass_ctx: None,
            live_ball_03s_restricted: false,
            rim_touched_this_shot: false,
            backboard_contact_this_shot: BackboardContact::None,
            passes_over_backboard_top_plane: false,
            last_passer_roster_idx: None,
            last_pass_completed_tick: 0,
            pending_release: None,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct TeamRuntimeState {
    pub score_on_court: u16,
    pub score_official_override: Option<u16>,
    pub period_team_fouls: u8,
    pub l2m_period_fouls: u8,
    pub timeouts_remaining: u8,
    pub challenges_remaining: u8,
    pub first_challenge_used_and_won: bool,
    pub consecutive_timeouts_used_in_deadball: u8,
    pub team_momentum: f64,
    pub on_court_chemistry: f64,
    pub intentional_foul_mode: bool,
    pub consecutive_scoreless_possessions: u8,
    pub active_lineup_slots: [u8; 5],
}

impl TeamRuntimeState {
    pub fn roster_at(&self, lineup_pos: usize) -> Option<RosterIdx> {
        self.active_lineup_slots
            .get(lineup_pos)
            .copied()
            .filter(|&r| r != ROSTER_IDX_NONE)
    }

    pub fn roster_at_slot(&self, slot: CourtSlot) -> Option<RosterIdx> {
        self.roster_at(slot.lineup_pos())
    }

    pub fn active_slots(&self) -> impl Iterator<Item = (usize, RosterIdx)> + '_ {
        self.active_lineup_slots
            .iter()
            .copied()
            .enumerate()
            .filter_map(|(pos, r)| (r != ROSTER_IDX_NONE).then_some((pos, r)))
    }
}

impl Default for TeamRuntimeState {
    fn default() -> Self {
        Self {
            score_on_court: 0,
            score_official_override: None,
            period_team_fouls: 0,
            l2m_period_fouls: 0,
            timeouts_remaining: 7,
            challenges_remaining: 1,
            first_challenge_used_and_won: false,
            consecutive_timeouts_used_in_deadball: 0,
            team_momentum: 0.0,
            on_court_chemistry: 1.0,
            intentional_foul_mode: false,
            consecutive_scoreless_possessions: 0,
            active_lineup_slots: [0, 1, 2, 3, 4],
        }
    }
}

/// Complete 7-category deterministic `GameState` (§2.3 / §2.4).
/// One live fast break's lane permutation, bound to the lineup and possession.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct TransitionLanes {
    pub possession_id: u32,
    pub side: u8,
    pub lineup: [u8; 5],
    /// 0–3: perimeter/trailer lanes, 4: rim runner, 5: handler, 0xFF: vacant.
    pub lanes: [u8; 5],
    pub rim_y_positive: bool,
}

pub const SPACING_CANDIDATE_COUNT: u8 = 13;
pub const HYSTERESIS_MARGIN: f64 = 0.25;
pub const EMERGENCY_SWITCH_MARGIN: f64 = 0.90;
pub const DEFAULT_LOCK_TICKS: u8 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct OffballSpacingSlotCommitment {
    pub possession_id: u32,
    pub roster_idx: u8,
    pub target_slot_id: u8,
    pub lock_remaining_ticks: u8,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OffballSpacingHysteresis {
    pub slots: [Option<OffballSpacingSlotCommitment>; 10],
}

impl OffballSpacingHysteresis {
    pub fn is_empty(&self) -> bool {
        !self.is_non_empty()
    }

    pub fn is_non_empty(&self) -> bool {
        self.slots.iter().any(Option::is_some)
    }

    pub fn clear_all(&mut self) {
        self.slots = [None; 10];
    }

    pub fn clear_side(&mut self, side: usize) {
        if side < 2 {
            self.slots[side * 5..side * 5 + 5].fill(None);
        }
    }

    pub fn clear_slot(&mut self, global_slot: usize) {
        if global_slot < self.slots.len() {
            self.slots[global_slot] = None;
        }
    }
}

/// Independent phase of an active pre-release shot lifecycle, orthogonal to
/// `FootworkRecord` and true vertical kinematics (`z_m`, `vz_m_s`).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct TakeoffKinematicsSnapshot {
    pub speed_m_s: f64,
    pub facing_err_rad: f64,
}

impl TakeoffKinematicsSnapshot {
    pub fn validate(&self) -> Result<(), crate::canonical_le_bytes::DecodeError> {
        if !self.speed_m_s.is_finite() || !self.facing_err_rad.is_finite() {
            return Err(crate::canonical_le_bytes::DecodeError::NonFiniteValue);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[repr(u8)]
pub enum ShotPhase {
    #[default]
    None = 0,
    GroundPrep = 1,
    AirRise = 2,
}

impl ShotPhase {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::None),
            1 => Some(Self::GroundPrep),
            2 => Some(Self::AirRise),
            _ => None,
        }
    }
}

/// Authoritative pre-release shot lifecycle state attached to `GameState` via
/// the optional `SHL1` canonical extension (preserving frozen V2 per-player,
/// `PendingShotRelease`, and `BallRuntimeState` byte layouts).
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq)]
pub struct ShotLifecycleState {
    pub phase: ShotPhase,
    pub takeoff_at_tick: Option<u32>,
    pub release_at_tick: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub takeoff_kinematics: Option<TakeoffKinematicsSnapshot>,
}

impl ShotLifecycleState {
    pub const fn is_none(&self) -> bool {
        matches!(self.phase, ShotPhase::None)
            && self.takeoff_at_tick.is_none()
            && self.release_at_tick.is_none()
            && self.takeoff_kinematics.is_none()
    }

    pub const fn is_active(&self) -> bool {
        !matches!(self.phase, ShotPhase::None)
    }

    pub fn validate(&self) -> Result<(), crate::canonical_le_bytes::DecodeError> {
        if (self.phase == ShotPhase::None
            && (self.takeoff_at_tick.is_some()
                || self.release_at_tick.is_some()
                || self.takeoff_kinematics.is_some()))
            || (self.phase != ShotPhase::None && self.release_at_tick.is_none())
            || self
                .takeoff_at_tick
                .zip(self.release_at_tick)
                .is_some_and(|(takeoff, release)| takeoff > release)
            || self.takeoff_kinematics.is_some_and(|snapshot| {
                snapshot.validate().is_err()
                    || snapshot.speed_m_s < 0.0
                    || !(-core::f64::consts::PI..=core::f64::consts::PI)
                        .contains(&snapshot.facing_err_rad)
                    || !(self.phase == ShotPhase::AirRise && self.takeoff_at_tick.is_some())
            })
        {
            return Err(crate::canonical_le_bytes::DecodeError::InvalidFieldValue {
                field: "ShotLifecycleState",
            });
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenReadinessPair {
    /// Local lineup slots (0..4) at the moment this pair was established.
    pub screener_slot: Option<u8>,
    pub handler_slot: Option<u8>,
    pub possession_id: u32,
}

impl ScreenReadinessPair {
    pub const fn is_none(&self) -> bool {
        self.screener_slot.is_none() && self.handler_slot.is_none()
    }

    pub const fn slots(&self) -> Option<(u8, u8)> {
        match (self.screener_slot, self.handler_slot) {
            (Some(screener), Some(handler)) => Some((screener, handler)),
            _ => None,
        }
    }
}

pub fn screen_readiness_pair_is_empty(pairs: &[ScreenReadinessPair; 2]) -> bool {
    pairs.iter().all(ScreenReadinessPair::is_none)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct GameState {
    // 1. Clocks & Global Counters
    pub sim_tick: u32,
    pub quarter: u8,
    pub game_clock_rem_10us: u32,
    pub game_clock_ds: u16,
    pub game_clock_running: bool,
    pub game_clock_ticked_this_step: bool,
    pub q1_game_clock_ever_started: bool,
    pub shot_clock_rem_10us: Option<u32>,
    pub shot_clock_ds: Option<u16>,
    pub shot_clock_running: bool,
    pub ball_in_frontcourt: bool,
    pub backcourt_8s_timer_ds: u8,
    pub closely_guarded_timer_ds: u8,
    pub back_to_basket_timer_ds: u8,
    pub comments_iil_origin_clocks: Option<CommentsIILOrigin>,
    pub possession_id: u32,
    pub possession_tick: u16,
    pub possession_side: Option<CommandSide>,
    pub possession_arrow: CommandSide,
    pub opening_tip_winner: Option<CommandSide>,
    pub mandatory_timeout_state: MandatoryTimeoutState,
    pub rng_sample_counters: RngSampleCounters,
    pub next_ingress_seq: u64,
    pub player_commands_accepted_count: u16,
    pub system_commands_accepted_count: u16,
    pub replay_manifest_projected_bytes: u32,
    pub next_ruling_id: u64,
    pub next_event_seq: u64,
    pub next_shot_id: u32,
    pub next_foul_out_seq: u8,
    pub last_stoppage_resume_event_seq: u64,
    pub reviewable_ring_overflow_watermark_event_seq: u64,
    pub emitted_tick_event_cursor: u16,

    // 2. State Machine & Suspended Contexts
    pub cursor: EngineCursor,
    pub game_phase: GamePhase,
    pub active_pending_ruling: Option<PendingRuling>,
    pub pending_post_commit_timeout: Option<(CommandSide, AdvanceOption)>,
    pub pending_fiba_timeout_request: [bool; 2],
    pub scramble_origin: Option<ScrambleOrigin>,
    pub deferred_def_3s_violation: Option<(u8, bool)>,
    pub deferred_flopping_tech: Option<(CommandSide, u8)>,
    pub ft_series_queue: BoundedFtQueue,
    pub inbound_context: Option<InboundContext>,
    pub jump_ball_context: Option<JumpBallContext>,
    pub suspended_states: BoundedSuspendedStack<4>,
    pub pending_fiba_hcc_requests: [Option<PendingFibaHccRequest>; 2],
    pub fiba_hcc_generation: [u32; 2],
    pub recent_reviewable_events: BoundedReviewableEventRing<256>,
    pub dead_time_pending: Option<DeadTimeRecord>,
    pub end_reason: Option<GameEndReason>,

    // 3. Commands, Reservations & Dedup Watermarks
    pub command_queue: BoundedCommandQueue,
    pub pending_deadball_subs: BoundedSubQueue<10>,
    pub pending_deadball_timeouts: [Option<AdvanceOption>; 2],
    pub client_dedup_ring: [BoundedDedupWindow32; 2],
    pub highest_client_request_id: [u64; 2],

    // 4. Tactics & Adaptive State
    pub active_play_id: [PlayId; 2],
    pub pending_next_play_id: [Option<PlayId>; 2],
    pub play_phase_idx: [u8; 2],
    pub play_phase_elapsed_ds: [u16; 2],
    pub play_mirrored: [bool; 2],
    pub slot_bindings: [RoleBindings; 2],
    pub defense_plans: [TeamDefensePlan; 2],
    pub active_pace: [u8; 2],
    pub full_court_press: [bool; 2],
    pub active_drive_corridor: u8,
    pub play_screen_contact_ds: [u8; 2],
    pub transition_window_ds: [u8; 2],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transition_lanes: Option<TransitionLanes>,
    #[serde(default, skip_serializing_if = "OffballSpacingHysteresis::is_empty")]
    pub offball_spacing_hysteresis: OffballSpacingHysteresis,
    #[serde(default, skip_serializing_if = "screen_readiness_pair_is_empty")]
    pub screen_readiness_pair: [ScreenReadinessPair; 2],
    #[serde(default, skip_serializing_if = "ShotLifecycleState::is_none")]
    pub shot_lifecycle: ShotLifecycleState,
    pub shot_sub_stage: u8,
    pub shot_stage_ticks: u8,
    pub shot_gc_expired_pending: bool,
    pub scramble_ticks: u8,
    pub inbound_sub_stage: u8,
    pub inbound_stage_ticks: u8,
    pub inbound_pass_start_m: [f64; 3],
    pub inbound_pass_target_m: [f64; 3],
    pub ft_sub_stage: u8,
    pub ft_stage_ticks: u8,
    pub ft_pending_made: bool,
    pub tip_flight_ticks: u8,
    pub ball_fx_flags: u8,
    pub ball_fx_timer_ds: u8,
    pub slot_contact_timer_ds: [u8; 10],
    pub oob_spot_xy: [f64; 2],
    pub oob_is_endline: bool,
    pub last_timeout_tick: [u32; 2],
    pub scoring_run_pts: [u8; 2],
    pub screen_ready_ticks: [u8; 2],
    pub active_drive_target_xy: [f64; 2],
    pub pnr_read_branch: [u8; 2],
    pub xout_rotator_slot: [Option<CourtSlot>; 2],
    pub xout_timer_ds: [u8; 2],

    // 5. Full Roster Players (30 fixed slots)
    pub players: [PlayerRuntimeState; 30],

    // 6. Ball State
    pub ball: BallRuntimeState,

    // 7. Team States (Home=0, Away=1)
    pub team_states: [TeamRuntimeState; 2],
}
