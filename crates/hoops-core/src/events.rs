//! Domain game-record events (`PIM`). Canonical bytes live in
//! `wire_schema_v1::events`.
use serde::{Deserialize, Serialize};

pub const EVENT_HEADER_BYTES: usize = 20;

/// Helper wrapper for `[u32; 30]` in `0x1A GameEnded`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct FinalCourtTimeDs(pub [u32; 30]);

impl Serialize for FinalCourtTimeDs {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeTuple;
        let mut t = serializer.serialize_tuple(30)?;
        for &v in &self.0 {
            t.serialize_element(&v)?;
        }
        t.end()
    }
}

impl<'de> Deserialize<'de> for FinalCourtTimeDs {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = FinalCourtTimeDs;
            fn expecting(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
                write!(f, "30 u32 values")
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                let mut arr = [0u32; 30];
                for (i, slot) in arr.iter_mut().enumerate() {
                    *slot = seq
                        .next_element::<u32>()?
                        .ok_or_else(|| serde::de::Error::invalid_length(i, &self))?;
                }
                Ok(FinalCourtTimeDs(arr))
            }
        }
        deserializer.deserialize_tuple(30, V)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum GameRecordEventPayload {
    /// 0x01: 6 B
    PeriodStarted {
        quarter: u8,
        start_mode: u8,
        inbounding_side: u8,
        inbound_spot: u8,
        arrow_side: u8,
    },
    /// 0x02: 4 B
    JumpBallTapped {
        tip_winner_side: u8,
        tapper_roster_idx: u8,
        ball_tapped: u8,
    },
    /// 0x03: 10 B
    PossessionEstablished {
        possession_id: u32,
        side: u8,
        handler_roster_idx: u8,
        trigger_kind: u8,
        new_shot_clock_ds: u16,
    },
    /// 0x04: 6 B
    PassReleased {
        passer_roster_idx: u8,
        target_roster_idx: u8,
        pass_kind: u8,
        is_extra_pass: u8,
        flight_ticks: u16,
    },
    /// 0x05: 4 B
    PassCompleted {
        passer_roster_idx: u8,
        catcher_roster_idx: u8,
        bobbled_recovered: u8,
    },
    /// 0x06: 4 B
    PassIntercepted {
        passer_roster_idx: u8,
        stealer_roster_idx: u8,
        is_deflection_loose: u8,
    },
    /// 0x07: 16 B
    ShotReleased {
        shot_id: u32,
        shooter_roster_idx: u8,
        shot_value: u8,
        release_zone: u8,
        defender_slot: u8,
        nearest_def_dist_mm: u16,
        c_geom_centi: u16,
        release_x_mm: i16,
        release_y_mm: i16,
    },
    /// 0x08: 36 B
    ShotResolved {
        shot_id: u32,
        shooter_roster_idx: u8,
        scorer_team: u8,
        points_awarded: u8,
        outcome_class: u8,
        rim_touched: u8,
        backboard_contact: u8,
        is_blocked: u8,
        blocker_roster_idx: u8,
        is_goaltend: u8,
        assist_roster_idx: u8,
        foul_on_shot: u8,
        telemetry: ShotTelemetryPublic,
    },
    /// 0x09: 12 B
    FreeThrowResolved {
        ft_seq_id: u32,
        shooter_roster_idx: u8,
        team_side: u8,
        made: u8,
        shot_number: u8,
        total_shots: u8,
        is_technical_or_flagrant: u8,
        post_ft_outcome_tag: u8,
        ft_flags: u8,
    },
    /// 0x0A: 8 B
    ReboundSecured {
        rebounder_roster_idx: u8,
        rebound_team: u8,
        is_offensive: u8,
        is_deadball_team_reb: u8,
        scramble_origin: u8,
        new_shot_clock_ds: u16,
    },
    /// 0x0B: 6 B
    TurnoverCommitted {
        offender_roster_idx: u8,
        team_side: u8,
        turnover_rule_code: u16,
        stealer_roster_idx: u8,
        is_live_steal: u8,
    },
    /// 0x0C: 20 B
    ViolationTriggered {
        offender_roster_idx: u8,
        team_side: u8,
        rule_code: u16,
        footwork: FootworkTelemetryPublic,
    },
    /// 0x0D: 12 B
    RefereeInitialCall {
        ruling_id: u64,
        offending_side: u8,
        offender_roster_idx: u8,
        initial_rule_code: u16,
    },
    /// 0x0E: 24 B
    ChallengeWindowOpenedRecord {
        ruling_id: u64,
        whistle_tick: u32,
        window_open_tick: u32,
        window_epoch: u32,
        initial_rule_code: u16,
        eligible_sides_mask: u8,
        window_kind_tag: u8,
    },
    /// 0x0F: 24 B
    CoachChallengeRequested {
        ruling_id: u64,
        target_tag: u8,
        requester: u8,
        request_seq: u32,
        target_event_seq: u64,
    },
    /// 0x10: 16 B
    CoachChallengePendingGrant {
        ruling_id: u64,
        requester: u8,
        request_seq: u32,
    },
    /// 0x11: 16 B
    CoachChallengeWithdrawn {
        ruling_id: u64,
        requester: u8,
        request_seq: u32,
    },
    /// 0x12: 20 B
    CoachChallengeReviewed {
        ruling_id: u64,
        requester: u8,
        review_origin: u8,
        overturned: u8,
        reason_code: u8,
        timeout_charged_side: u8,
        final_rule_code: u16,
        adjusted_game_clock_ds: u16,
        new_shot_clock_ds: u16,
    },
    /// 0x13: 20 B
    RulingFinalized {
        ruling_id: u64,
        final_rule_code: u16,
        offending_side: u8,
        offender_roster_idx: u8,
        points_delta_signed: i8,
        ft_shots_enqueued: u8,
        resulting_possession_side: u8,
        foul_out_or_ejected_flag: u8,
        restored_game_clock_ds: u16,
        new_shot_clock_ds: u16,
    },
    /// 0x14: 12 B
    UnchallengeableChallengeChargedTimeout {
        ruling_id: u64,
        requester: u8,
        timeout_charged: u8,
        remaining_timeouts: u8,
        remaining_challenges: u8,
    },
    /// 0x15: 4 B
    TimeoutGranted {
        reason_tag: u8,
        charged_side: u8,
        home_to_rem: u8,
        away_to_rem: u8,
    },
    /// 0x16: 8 B
    SubstitutionApplied {
        team_side: u8,
        out_roster_idx: u8,
        in_roster_idx: u8,
        sub_priority_tier: u8,
        out_player_cum_court_time_ds: u32,
    },
    /// 0x17: 4 B
    DeadTime { duration_ds: u16, reason_tag: u8 },
    /// 0x18: 12 B
    AnchoredCommandAbortedRecord {
        ingress_seq: u64,
        side: u8,
        abort_reason_code: u8,
        cmd_tag: u8,
    },
    /// 0x19: 24 B
    ScoringEventAmended {
        original_shot_event_seq: u64,
        shooter_roster_idx: u8,
        assist_roster_idx: u8,
        team_side: u8,
        amend_kind: u8,
        old_points: u8,
        new_points: u8,
        pts_delta: i8,
        fga_delta: i8,
        fgm_delta: i8,
        tpa_delta: i8,
        tpm_delta: i8,
        ast_delta: i8,
        blocker_roster_idx: u8,
        blk_delta: i8,
    },
    /// 0x1A: 132 B
    GameEnded {
        score_home_official: u16,
        score_away_official: u16,
        on_court_score_home: u16,
        on_court_score_away: u16,
        winner_side: u8,
        end_reason: u8,
        final_quarter: u8,
        final_court_time_ds: FinalCourtTimeDs,
    },
    /// 0x1B: 16 B
    FoulAssessedRecord {
        ruling_id: u64,
        rule_code: u16,
        offending_side: u8,
        offender_roster_idx: u8,
        foul_category: u8,
        counts_team_foul: u8,
        resulting_personal_fouls: u8,
        ejected_or_fouled_out_flags: u8,
    },
    /// 0x1C: 20 B
    ClockAdjusted {
        adjust_reason: u8,
        delta_game_clock_ds_signed: i16,
        new_game_clock_ds: u16,
        new_shot_clock_ds: u16,
        affected_slot_mask: u16,
        affected_roster_indices: [u8; 10],
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GameRecordEventV1 {
    pub event_seq: u64,
    pub tick: u32,
    pub game_clock_ds: u16,
    pub shot_clock_ds: u16,
    pub quarter: u8,
    pub payload: GameRecordEventPayload,
}

/// Fixed 20 B ShotTelemetryPublic (§10.3).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct ShotTelemetryPublic {
    pub release_tick: u32,
    pub release_game_clock_ds: u16,
    pub whistle_game_clock_ds: u16,
    pub whistle_tick: u32,
    pub flight_resolved_tick: u32,
    pub basket_scored_tick: u32,
}

impl Default for ShotTelemetryPublic {
    fn default() -> Self {
        Self {
            release_tick: 0xFFFF_FFFF,
            release_game_clock_ds: 0xFFFF,
            whistle_game_clock_ds: 0xFFFF,
            whistle_tick: 0xFFFF_FFFF,
            flight_resolved_tick: 0xFFFF_FFFF,
            basket_scored_tick: 0xFFFF_FFFF,
        }
    }
}

/// Fixed 16 B FootworkTelemetryPublic (§10.3).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct FootworkTelemetryPublic {
    pub dribble_status: u8,
    pub pivot_foot: u8,
    pub steps_since_gather: u8,
    pub footwork_flags: u8,
    pub pivot_x_mm: i16,
    pub pivot_y_mm: i16,
    pub gather_game_clock_ds: u16,
    pub closely_guarded_timer_ds: u16,
    pub gather_tick: u32,
}

impl Default for FootworkTelemetryPublic {
    fn default() -> Self {
        Self {
            dribble_status: 0,
            pivot_foot: 0,
            steps_since_gather: 0,
            footwork_flags: 0,
            pivot_x_mm: i16::MIN,
            pivot_y_mm: i16::MIN,
            gather_game_clock_ds: 0xFFFF,
            closely_guarded_timer_ds: 0,
            gather_tick: 0xFFFF_FFFF,
        }
    }
}
