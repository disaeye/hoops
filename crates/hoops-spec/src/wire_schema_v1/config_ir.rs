//! Canonical wire codecs for compiled configuration types (`PSM`), plus pre-V2
//! `MatchInitSpecV1` and `PGB2`/`DEF2` binary suffix extensions.
//! Domain configuration structs and methods live in `crate::config_ir`.
use serde::{Deserialize, Serialize};

use crate::canonical_le_bytes::{
    validate_id_string, CanonicalLeBytes, CanonicalReader, DecodeError,
};
use crate::wire_schema_v1::commands::InlinePlayerList;
use crate::wire_schema_v1::commands::{GameplanId, PlayId, PnrRuleId};
use crate::wire_schema_v1::enums::*;
use crate::wire_schema_v1::tunables::EngineTunables;

pub use crate::config_ir::*;

impl CanonicalLeBytes for CourtRules {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.length_m.write_canonical_le(out);
        self.width_m.write_canonical_le(out);
        self.rim_offset_m.write_canonical_le(out);
        self.rim_height_m.write_canonical_le(out);
        self.three_arc_radius_m.write_canonical_le(out);
        self.corner_three_dist_m.write_canonical_le(out);
        self.paint_width_m.write_canonical_le(out);
        self.paint_length_m.write_canonical_le(out);
        self.restricted_area_radius_m.write_canonical_le(out);
        self.oob_runoff_m.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            length_m: f64::read_canonical_le(reader)?,
            width_m: f64::read_canonical_le(reader)?,
            rim_offset_m: f64::read_canonical_le(reader)?,
            rim_height_m: f64::read_canonical_le(reader)?,
            three_arc_radius_m: f64::read_canonical_le(reader)?,
            corner_three_dist_m: f64::read_canonical_le(reader)?,
            paint_width_m: f64::read_canonical_le(reader)?,
            paint_length_m: f64::read_canonical_le(reader)?,
            restricted_area_radius_m: f64::read_canonical_le(reader)?,
            oob_runoff_m: f64::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for RosterRules {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.max_team_players.write_canonical_le(out);
        self.fiba_sub_clock_run_reentry_rule.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            max_team_players: u8::read_canonical_le(reader)?,
            fiba_sub_clock_run_reentry_rule: bool::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for ClockRules {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.quarter_sec.write_canonical_le(out);
        self.ot_sec.write_canonical_le(out);
        self.stop_on_made_reg_last_sec.write_canonical_le(out);
        self.stop_on_made_final_ot_sec.write_canonical_le(out);
        self.min_catch_and_shoot_ds.write_canonical_le(out);
        self.live_rebound_03s_enabled.write_canonical_le(out);
        self.free_throw_timer_ds.write_canonical_le(out);
        self.shot_clock_airball_defense_control_continues
            .write_canonical_le(out);
        self.shot_clock_policy.write_canonical_le(out);
        self.full_shot_clock_ds.write_canonical_le(out);
        self.reset_shot_clock_ds.write_canonical_le(out);
        self.defensive_3sec_enabled.write_canonical_le(out);
        self.back_to_basket_zone.write_canonical_le(out);
        self.closely_guarded_5sec_enabled.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            quarter_sec: u16::read_canonical_le(reader)?,
            ot_sec: u16::read_canonical_le(reader)?,
            stop_on_made_reg_last_sec: u16::read_canonical_le(reader)?,
            stop_on_made_final_ot_sec: u16::read_canonical_le(reader)?,
            min_catch_and_shoot_ds: u16::read_canonical_le(reader)?,
            live_rebound_03s_enabled: bool::read_canonical_le(reader)?,
            free_throw_timer_ds: u16::read_canonical_le(reader)?,
            shot_clock_airball_defense_control_continues: bool::read_canonical_le(reader)?,
            shot_clock_policy: ShotClockResetPolicy::read_canonical_le(reader)?,
            full_shot_clock_ds: u16::read_canonical_le(reader)?,
            reset_shot_clock_ds: u16::read_canonical_le(reader)?,
            defensive_3sec_enabled: bool::read_canonical_le(reader)?,
            back_to_basket_zone: u8::read_canonical_le(reader)?,
            closely_guarded_5sec_enabled: bool::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for FoulRules {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.foul_out_limit.write_canonical_le(out);
        self.offensive_foul_counts_toward_team_fouls
            .write_canonical_le(out);
        self.regulation_bonus_threshold.write_canonical_le(out);
        self.regulation_l2m_bonus_threshold.write_canonical_le(out);
        self.ot_team_foul_reset_each.write_canonical_le(out);
        self.ot_bonus_threshold.write_canonical_le(out);
        self.ot_l2m_bonus_threshold.write_canonical_le(out);
        self.goaltend_mode.write_canonical_le(out);
        self.possession_start_mode.write_canonical_le(out);
        self.short_handed_rule.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            foul_out_limit: u8::read_canonical_le(reader)?,
            offensive_foul_counts_toward_team_fouls: bool::read_canonical_le(reader)?,
            regulation_bonus_threshold: u8::read_canonical_le(reader)?,
            regulation_l2m_bonus_threshold: Option::<u8>::read_canonical_le(reader)?,
            ot_team_foul_reset_each: bool::read_canonical_le(reader)?,
            ot_bonus_threshold: u8::read_canonical_le(reader)?,
            ot_l2m_bonus_threshold: Option::<u8>::read_canonical_le(reader)?,
            goaltend_mode: u8::read_canonical_le(reader)?,
            possession_start_mode: u8::read_canonical_le(reader)?,
            short_handed_rule: u8::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for TimeoutRules {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.team_to_ds.write_canonical_le(out);
        self.mandatory_to_ds.write_canonical_le(out);
        self.quarter_break_ds.write_canonical_le(out);
        self.ot_break_ds.write_canonical_le(out);
        self.halftime_ds.write_canonical_le(out);
        self.review_dead_time_ds.write_canonical_le(out);
        self.q_total_to.write_canonical_le(out);
        self.q4_enter_cap.write_canonical_le(out);
        self.q4_l3m_cap.write_canonical_le(out);
        self.h1_to.write_canonical_le(out);
        self.h2_to.write_canonical_le(out);
        self.h2_l2m_cap.write_canonical_le(out);
        self.ot_to.write_canonical_le(out);
        self.mandatory_first_charge_policy.write_canonical_le(out);
        self.live_ball_player_to_allowed.write_canonical_le(out);
        self.to_between_fts_allowed.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            team_to_ds: u16::read_canonical_le(reader)?,
            mandatory_to_ds: u16::read_canonical_le(reader)?,
            quarter_break_ds: u16::read_canonical_le(reader)?,
            ot_break_ds: u16::read_canonical_le(reader)?,
            halftime_ds: u16::read_canonical_le(reader)?,
            review_dead_time_ds: u16::read_canonical_le(reader)?,
            q_total_to: u8::read_canonical_le(reader)?,
            q4_enter_cap: u8::read_canonical_le(reader)?,
            q4_l3m_cap: u8::read_canonical_le(reader)?,
            h1_to: u8::read_canonical_le(reader)?,
            h2_to: u8::read_canonical_le(reader)?,
            h2_l2m_cap: u8::read_canonical_le(reader)?,
            ot_to: u8::read_canonical_le(reader)?,
            mandatory_first_charge_policy: MandatoryFirstChargePolicy::read_canonical_le(reader)?,
            live_ball_player_to_allowed: bool::read_canonical_le(reader)?,
            to_between_fts_allowed: bool::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for ChallengeRules {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.mode.write_canonical_le(out);
        self.max_base.write_canonical_le(out);
        self.bonus_on_first_success.write_canonical_le(out);
        self.requires_and_charges_timeout.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            mode: u8::read_canonical_le(reader)?,
            max_base: u8::read_canonical_le(reader)?,
            bonus_on_first_success: bool::read_canonical_le(reader)?,
            requires_and_charges_timeout: bool::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for RuleSet {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.rule_id.write_canonical_le(out);
        self.court.write_canonical_le(out);
        self.roster.write_canonical_le(out);
        self.clocks.write_canonical_le(out);
        self.fouls.write_canonical_le(out);
        self.timeouts.write_canonical_le(out);
        self.challenges.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let rule_id = String::read_canonical_le(reader)?;
        validate_id_string(&rule_id)?;
        Ok(Self {
            rule_id,
            court: CourtRules::read_canonical_le(reader)?,
            roster: RosterRules::read_canonical_le(reader)?,
            clocks: ClockRules::read_canonical_le(reader)?,
            fouls: FoulRules::read_canonical_le(reader)?,
            timeouts: TimeoutRules::read_canonical_le(reader)?,
            challenges: ChallengeRules::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for PhaseExitTriggerKind {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        (*self as u8).write_canonical_le(out);
    }

    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let value = reader.read_u8()?;
        Self::from_u8(value).ok_or(DecodeError::InvalidEnumValue {
            field: "PhaseExitTriggerKind",
            value: value as u32,
        })
    }
}

#[cfg(test)]
mod phase_exit_trigger_tests {
    use super::PhaseExitTriggerKind;
    use crate::canonical_le_bytes::{CanonicalLeBytes, DecodeError};

    #[test]
    fn phase_exit_trigger_codes_are_frozen_and_reject_unknown_values() {
        let expected = [
            PhaseExitTriggerKind::TimerFallbackOnly,
            PhaseExitTriggerKind::OnScreenContact,
            PhaseExitTriggerKind::OnPassCompleted,
            PhaseExitTriggerKind::OnPlayerReachedAnchor,
        ];
        for (code, trigger) in expected.into_iter().enumerate() {
            let code = code as u8;
            assert_eq!(PhaseExitTriggerKind::from_u8(code), Some(trigger));
            assert_eq!(trigger.to_canonical_le_bytes(), [code]);
            assert_eq!(
                PhaseExitTriggerKind::from_canonical_le_bytes(&[code]),
                Ok(trigger)
            );
        }
        assert_eq!(PhaseExitTriggerKind::from_u8(4), None);
        assert_eq!(
            PhaseExitTriggerKind::from_canonical_le_bytes(&[4]),
            Err(DecodeError::InvalidEnumValue {
                field: "PhaseExitTriggerKind",
                value: 4,
            })
        );
    }

    #[test]
    fn phase_exit_trigger_serde_preserves_the_numeric_config_encoding() {
        let trigger = PhaseExitTriggerKind::OnPassCompleted;
        let encoded = serde_json::to_string(&trigger).unwrap();
        assert_eq!(encoded, "2");
        assert_eq!(
            serde_json::from_str::<PhaseExitTriggerKind>(&encoded).unwrap(),
            trigger
        );
        assert!(serde_json::from_str::<PhaseExitTriggerKind>("4").is_err());
    }

    #[test]
    fn compiled_phase_keeps_the_v1_exit_trigger_byte_position() {
        let phase = super::CompiledPlayPhase {
            base_epv: 1.25,
            max_duration_ds: 42,
            exit_trigger_kind: PhaseExitTriggerKind::OnPassCompleted,
            exit_target_role: 3,
            exit_fallback_ds: 30,
            actions: [(0, 1, 2, 3, 0.25, -0.5, 45.0); 5],
        };
        let bytes = phase.to_canonical_le_bytes();
        assert_eq!(bytes.len(), 154);
        assert_eq!(bytes[10], 2);
        assert_eq!(
            super::CompiledPlayPhase::from_canonical_le_bytes(&bytes).unwrap(),
            phase
        );

        let mut invalid = bytes;
        invalid[10] = 4;
        assert_eq!(
            super::CompiledPlayPhase::from_canonical_le_bytes(&invalid),
            Err(DecodeError::InvalidEnumValue {
                field: "PhaseExitTriggerKind",
                value: 4,
            })
        );
    }
}

impl CanonicalLeBytes for CompiledPlayPhase {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.base_epv.write_canonical_le(out);
        self.max_duration_ds.write_canonical_le(out);
        (self.exit_trigger_kind as u8).write_canonical_le(out);
        self.exit_target_role.write_canonical_le(out);
        self.exit_fallback_ds.write_canonical_le(out);
        self.actions.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let base_epv = f64::read_canonical_le(reader)?;
        let max_duration_ds = u16::read_canonical_le(reader)?;
        let raw_exit_trigger_kind = reader.read_u8()?;
        let exit_trigger_kind = PhaseExitTriggerKind::from_u8(raw_exit_trigger_kind).ok_or(
            DecodeError::InvalidEnumValue {
                field: "PhaseExitTriggerKind",
                value: raw_exit_trigger_kind as u32,
            },
        )?;
        Ok(Self {
            base_epv,
            max_duration_ds,
            exit_trigger_kind,
            exit_target_role: u8::read_canonical_le(reader)?,
            exit_fallback_ds: u16::read_canonical_le(reader)?,
            actions: <[(u8, u8, u8, u8, f64, f64, f64); 5]>::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for CompiledPlaybook {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.play_id.write_canonical_le(out);
        self.min_shot_clock_ds.write_canonical_le(out);
        self.allow_mirror.write_canonical_le(out);
        self.role_priority.write_canonical_le(out);
        self.slot_weights.write_canonical_le(out);
        self.initial_positions.write_canonical_le(out);
        self.phases.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            play_id: PlayId::read_canonical_le(reader)?,
            min_shot_clock_ds: u16::read_canonical_le(reader)?,
            allow_mirror: bool::read_canonical_le(reader)?,
            role_priority: <[u8; 5]>::read_canonical_le(reader)?,
            slot_weights: <[Vec<(u16, f64)>; 5]>::read_canonical_le(reader)?,
            initial_positions: <[(u8, u8, f64, f64); 5]>::read_canonical_le(reader)?,
            phases: Vec::<CompiledPlayPhase>::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for PlayActionKindV2 {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        (*self as u8).write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let value = reader.read_u8()?;
        Self::from_u8(value).ok_or(DecodeError::InvalidEnumValue {
            field: "PlayActionKindV2",
            value: value as u32,
        })
    }
}

impl CanonicalLeBytes for CompiledActionV2 {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.action_kind.write_canonical_le(out);
        self.anchor_kind.write_canonical_le(out);
        self.side_tag.write_canonical_le(out);
        self.target_role.write_canonical_le(out);
        self.dx_m.write_canonical_le(out);
        self.dy_m.write_canonical_le(out);
        self.tempo.write_canonical_le(out);
        self.screen_angle_rad.write_canonical_le(out);
        self.cut_kind.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            action_kind: PlayActionKindV2::read_canonical_le(reader)?,
            anchor_kind: u8::read_canonical_le(reader)?,
            side_tag: u8::read_canonical_le(reader)?,
            target_role: u8::read_canonical_le(reader)?,
            dx_m: f64::read_canonical_le(reader)?,
            dy_m: f64::read_canonical_le(reader)?,
            tempo: f64::read_canonical_le(reader)?,
            screen_angle_rad: f64::read_canonical_le(reader)?,
            cut_kind: u8::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for CompiledPlayNodeV2 {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.node_id.write_canonical_le(out);
        self.actions.write_canonical_le(out);
        self.max_duration_ds.write_canonical_le(out);
        self.fallback_node.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            node_id: u8::read_canonical_le(reader)?,
            actions: <[CompiledActionV2; 5]>::read_canonical_le(reader)?,
            max_duration_ds: u16::read_canonical_le(reader)?,
            fallback_node: Option::<u8>::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for PlayEdgeConditionV2 {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        match self {
            Self::Always => 0u8.write_canonical_le(out),
            Self::AfterDs { ds } => {
                1u8.write_canonical_le(out);
                ds.write_canonical_le(out);
            }
            Self::ScreenReady => 2u8.write_canonical_le(out),
            Self::PassCompletedToRole { role } => {
                3u8.write_canonical_le(out);
                role.write_canonical_le(out);
            }
            Self::ObservedCoverage { coverage } => {
                4u8.write_canonical_le(out);
                coverage.write_canonical_le(out);
            }
            Self::TargetAdvantage {
                role,
                min_separation_m,
            } => {
                5u8.write_canonical_le(out);
                role.write_canonical_le(out);
                min_separation_m.write_canonical_le(out);
            }
            Self::DefenderOverplaysScreen {
                side_tag,
                min_cosine,
            } => {
                6u8.write_canonical_le(out);
                side_tag.write_canonical_le(out);
                min_cosine.write_canonical_le(out);
            }
        }
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        match reader.read_u8()? {
            0 => Ok(Self::Always),
            1 => Ok(Self::AfterDs {
                ds: u16::read_canonical_le(reader)?,
            }),
            2 => Ok(Self::ScreenReady),
            3 => Ok(Self::PassCompletedToRole {
                role: u8::read_canonical_le(reader)?,
            }),
            4 => Ok(Self::ObservedCoverage {
                coverage: PnrCoverageKind::read_canonical_le(reader)?,
            }),
            5 => Ok(Self::TargetAdvantage {
                role: u8::read_canonical_le(reader)?,
                min_separation_m: f64::read_canonical_le(reader)?,
            }),
            6 => Ok(Self::DefenderOverplaysScreen {
                side_tag: u8::read_canonical_le(reader)?,
                min_cosine: f64::read_canonical_le(reader)?,
            }),
            value => Err(DecodeError::InvalidEnumValue {
                field: "PlayEdgeConditionV2",
                value: value as u32,
            }),
        }
    }
}

impl CanonicalLeBytes for CompiledPlayEdgeV2 {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.from_node.write_canonical_le(out);
        self.to_node.write_canonical_le(out);
        self.priority.write_canonical_le(out);
        self.condition.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            from_node: u8::read_canonical_le(reader)?,
            to_node: u8::read_canonical_le(reader)?,
            priority: u8::read_canonical_le(reader)?,
            condition: PlayEdgeConditionV2::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for CompiledPlaybookGraphV2 {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.play_id.write_canonical_le(out);
        self.initial_node.write_canonical_le(out);
        self.nodes.write_canonical_le(out);
        self.edges.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            play_id: PlayId::read_canonical_le(reader)?,
            initial_node: u8::read_canonical_le(reader)?,
            nodes: Vec::<CompiledPlayNodeV2>::read_canonical_le(reader)?,
            edges: Vec::<CompiledPlayEdgeV2>::read_canonical_le(reader)?,
        })
    }
}

const PLAYBOOK_GRAPH_EXTENSION_MAGIC: u32 = 0x3242_4750; // "PGB2"
const PLAYBOOK_GRAPH_EXTENSION_VERSION: u16 = 1;
const DEFENSE_STRATEGY_EXTENSION_MAGIC: u32 = 0x3246_4544; // "DEF2"
const DEFENSE_STRATEGY_EXTENSION_VERSION: u16 = 2;
const SHOT_KINEMATICS_EXTENSION_MAGIC: u32 = 0x3143_4B53; // "SKC1"
const SHOT_KINEMATICS_EXTENSION_VERSION: u16 = 1;

impl CanonicalLeBytes for CompiledOpponentAdjustmentV2 {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        (self.adjustment as u8).write_canonical_le(out);
        self.opponent_team_id.write_canonical_le(out);
        self.target.write_canonical_le(out);
        self.strength.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let raw = u8::read_canonical_le(reader)?;
        let adjustment =
            OpponentAdjustmentV2::from_u8(raw).ok_or(DecodeError::InvalidEnumValue {
                field: "OpponentAdjustmentV2",
                value: raw as u32,
            })?;
        Ok(Self {
            adjustment,
            opponent_team_id: GameplanId::read_canonical_le(reader)?,
            target: Option::<u8>::read_canonical_le(reader)?,
            strength: f64::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for CompiledLineupConstraintsV2 {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.min_primary_creators.write_canonical_le(out);
        self.min_spacers.write_canonical_le(out);
        self.min_point_of_attack.write_canonical_le(out);
        self.min_rim_protectors.write_canonical_le(out);
        self.closing_five_small_ball_exempt.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            min_primary_creators: u8::read_canonical_le(reader)?,
            min_spacers: u8::read_canonical_le(reader)?,
            min_point_of_attack: u8::read_canonical_le(reader)?,
            min_rim_protectors: u8::read_canonical_le(reader)?,
            closing_five_small_ball_exempt: bool::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for CompiledTeamDefenseStrategyV2 {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.domino_rotation.write_canonical_le(out);
        self.opponent_adjustments.write_canonical_le(out);
        self.lineup_constraints.write_canonical_le(out);
        self.closing_lineup_ranks.write_canonical_le(out);
        self.stagger_groups.write_canonical_le(out);
        self.sideline_trap_enabled.write_canonical_le(out);
        self.possession_platoons.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            domino_rotation: <[u8; 5]>::read_canonical_le(reader)?,
            opponent_adjustments: Vec::<CompiledOpponentAdjustmentV2>::read_canonical_le(reader)?,
            lineup_constraints: CompiledLineupConstraintsV2::read_canonical_le(reader)?,
            closing_lineup_ranks: Option::<[u8; 5]>::read_canonical_le(reader)?,
            stagger_groups: Vec::<[u8; 2]>::read_canonical_le(reader)?,
            sideline_trap_enabled: bool::read_canonical_le(reader)?,
            possession_platoons: Vec::<[u8; 2]>::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for CompiledDefenseStrategyV2 {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        for team in &self.teams {
            team.write_canonical_le(out);
        }
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            teams: [
                Option::<CompiledTeamDefenseStrategyV2>::read_canonical_le(reader)?,
                Option::<CompiledTeamDefenseStrategyV2>::read_canonical_le(reader)?,
            ],
        })
    }
}

pub fn playbook_graphs_extension_bytes(graphs: &[CompiledPlaybookGraphV2]) -> Vec<u8> {
    let mut bytes = Vec::new();
    write_playbook_graphs_extension(&mut bytes, graphs);
    bytes
}

pub fn defense_strategy_extension_bytes(strategy: Option<&CompiledDefenseStrategyV2>) -> Vec<u8> {
    let mut bytes = Vec::new();
    write_defense_strategy_extension(&mut bytes, strategy);
    bytes
}

impl CanonicalLeBytes for PredicateExpr {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        match self {
            Self::All(v) => {
                out.push(0);
                v.write_canonical_le(out);
            }
            Self::Any(v) => {
                out.push(1);
                v.write_canonical_le(out);
            }
            Self::Not(inner) => {
                out.push(2);
                inner.write_canonical_le(out);
            }
            Self::Cmp {
                subject,
                metric_key,
                op,
                val,
            } => {
                out.push(3);
                subject.write_canonical_le(out);
                metric_key.write_canonical_le(out);
                op.write_canonical_le(out);
                val.write_canonical_le(out);
            }
        }
    }

    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        match reader.read_u8()? {
            0 => Ok(Self::All(Vec::<PredicateExpr>::read_canonical_le(reader)?)),
            1 => Ok(Self::Any(Vec::<PredicateExpr>::read_canonical_le(reader)?)),
            2 => Ok(Self::Not(Box::new(PredicateExpr::read_canonical_le(
                reader,
            )?))),
            3 => Ok(Self::Cmp {
                subject: u8::read_canonical_le(reader)?,
                metric_key: u16::read_canonical_le(reader)?,
                op: u8::read_canonical_le(reader)?,
                val: f64::read_canonical_le(reader)?,
            }),
            v => Err(DecodeError::InvalidEnumValue {
                field: "PredicateExpr",
                value: v as u32,
            }),
        }
    }
}

impl CanonicalLeBytes for CompiledPnrRule {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.rule_id.write_canonical_le(out);
        self.predicates.write_canonical_le(out);
        self.coverage.write_canonical_le(out);
        self.on_ball_action.write_canonical_le(out);
        self.help_rule.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            rule_id: PnrRuleId::read_canonical_le(reader)?,
            predicates: Vec::<PredicateExpr>::read_canonical_le(reader)?,
            coverage: PnrCoverageKind::read_canonical_le(reader)?,
            on_ball_action: u8::read_canonical_le(reader)?,
            help_rule: u8::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for CompiledAdaptationTrigger {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.watch_coverage.write_canonical_le(out);
        self.min_possessions.write_canonical_le(out);
        self.prior_weight.write_canonical_le(out);
        self.prior_ppp.write_canonical_le(out);
        self.escalate_ppp_threshold.write_canonical_le(out);
        self.deescalate_ppp_threshold.write_canonical_le(out);
        self.revert_if_escalated_ppp_exceeds.write_canonical_le(out);
        self.revert_min_possessions.write_canonical_le(out);
        self.deescalate_min_possessions.write_canonical_le(out);
        self.threat_absent_three_point_lt.write_canonical_le(out);
        self.cooldown_possessions.write_canonical_le(out);
        self.escalate_to_coverage.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            watch_coverage: PnrCoverageKind::read_canonical_le(reader)?,
            min_possessions: u16::read_canonical_le(reader)?,
            prior_weight: f64::read_canonical_le(reader)?,
            prior_ppp: f64::read_canonical_le(reader)?,
            escalate_ppp_threshold: f64::read_canonical_le(reader)?,
            deescalate_ppp_threshold: f64::read_canonical_le(reader)?,
            revert_if_escalated_ppp_exceeds: f64::read_canonical_le(reader)?,
            revert_min_possessions: u16::read_canonical_le(reader)?,
            deescalate_min_possessions: u16::read_canonical_le(reader)?,
            threat_absent_three_point_lt: u8::read_canonical_le(reader)?,
            cooldown_possessions: u8::read_canonical_le(reader)?,
            escalate_to_coverage: PnrCoverageKind::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for CompiledDefenseGameplan {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.gameplan_id.write_canonical_le(out);
        self.base_scheme.write_canonical_le(out);
        self.switch_max_height_diff_cm.write_canonical_le(out);
        self.help_shrink_level.write_canonical_le(out);
        self.role_defs.write_canonical_le(out);
        self.protect_roles.write_canonical_le(out);
        self.hide_on_weakest_shooter.write_canonical_le(out);
        self.pre_switch_enabled.write_canonical_le(out);
        self.pre_switch_trigger_radius_m.write_canonical_le(out);
        self.scram_switch_enabled.write_canonical_le(out);
        self.peel_switch_enabled.write_canonical_le(out);
        self.pnr_rules.write_canonical_le(out);
        self.adaptation_triggers.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            gameplan_id: GameplanId::read_canonical_le(reader)?,
            base_scheme: u8::read_canonical_le(reader)?,
            switch_max_height_diff_cm: f64::read_canonical_le(reader)?,
            help_shrink_level: u8::read_canonical_le(reader)?,
            role_defs: Vec::<(String, RoleDefExpr)>::read_canonical_le(reader)?,
            protect_roles: Vec::<String>::read_canonical_le(reader)?,
            hide_on_weakest_shooter: bool::read_canonical_le(reader)?,
            pre_switch_enabled: bool::read_canonical_le(reader)?,
            pre_switch_trigger_radius_m: f64::read_canonical_le(reader)?,
            scram_switch_enabled: bool::read_canonical_le(reader)?,
            peel_switch_enabled: bool::read_canonical_le(reader)?,
            pnr_rules: Vec::<CompiledPnrRule>::read_canonical_le(reader)?,
            adaptation_triggers: Vec::<CompiledAdaptationTrigger>::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for BadgeDef {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.badge_id.write_canonical_le(out);
        self.hook.write_canonical_le(out);
        self.op.write_canonical_le(out);
        self.value.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let badge_id = String::read_canonical_le(reader)?;
        validate_id_string(&badge_id)?;
        Ok(Self {
            badge_id,
            hook: u8::read_canonical_le(reader)?,
            op: u8::read_canonical_le(reader)?,
            value: f64::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for PhysicalProfile {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.height_cm.write_canonical_le(out);
        self.wingspan_cm.write_canonical_le(out);
        self.standing_reach_cm.write_canonical_le(out);
        self.weight_kg.write_canonical_le(out);
        self.age.write_canonical_le(out);
        self.dominant_hand.write_canonical_le(out);
        self.display_position.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            height_cm: f64::read_canonical_le(reader)?,
            wingspan_cm: f64::read_canonical_le(reader)?,
            standing_reach_cm: f64::read_canonical_le(reader)?,
            weight_kg: f64::read_canonical_le(reader)?,
            age: u8::read_canonical_le(reader)?,
            dominant_hand: u8::read_canonical_le(reader)?,
            display_position: u8::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for PlayerTendencies {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.zone_weights.write_canonical_le(out);
        self.drive_vs_pullup.write_canonical_le(out);
        self.pass_vs_shoot.write_canonical_le(out);
        self.pnr_roll_vs_pop.write_canonical_le(out);
        self.crash_orb.write_canonical_le(out);
        self.gamble_steal.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            zone_weights: <[f64; 5]>::read_canonical_le(reader)?,
            drive_vs_pullup: f64::read_canonical_le(reader)?,
            pass_vs_shoot: f64::read_canonical_le(reader)?,
            pnr_roll_vs_pop: f64::read_canonical_le(reader)?,
            crash_orb: f64::read_canonical_le(reader)?,
            gamble_steal: f64::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for PlayerFunctionalProfile {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.scores.write_canonical_le(out);
        self.guard_tiers.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            scores: <[f64; 9]>::read_canonical_le(reader)?,
            guard_tiers: <[bool; 5]>::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for PlayerAttributes38 {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.0.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self(<[u8; 38]>::read_canonical_le(reader)?))
    }
}

impl CanonicalLeBytes for CompiledPlayerSnapshot {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.player_id.write_canonical_le(out);
        self.display_name.write_canonical_le(out);
        self.jersey_number_code.write_canonical_le(out);
        self.physical.write_canonical_le(out);
        self.attributes.write_canonical_le(out);
        self.tendencies.write_canonical_le(out);
        self.functional.write_canonical_le(out);
        self.badge_indices.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let player_id = String::read_canonical_le(reader)?;
        validate_id_string(&player_id)?;
        let display_name = String::read_canonical_le(reader)?;
        validate_id_string(&display_name)?;
        let jersey_number_code = u8::read_canonical_le(reader)?;
        if jersey_number_code > 100 {
            return Err(DecodeError::InvalidEnumValue {
                field: "jersey_number_code",
                value: jersey_number_code as u32,
            });
        }
        Ok(Self {
            player_id,
            display_name,
            jersey_number_code,
            physical: PhysicalProfile::read_canonical_le(reader)?,
            attributes: PlayerAttributes38::read_canonical_le(reader)?,
            tendencies: PlayerTendencies::read_canonical_le(reader)?,
            functional: PlayerFunctionalProfile::read_canonical_le(reader)?,
            badge_indices: Vec::<u16>::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for CompiledRotationStint {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.quarter_mask.write_canonical_le(out);
        self.start_game_clock_ds.write_canonical_le(out);
        self.end_game_clock_ds.write_canonical_le(out);
        self.target_lineup_ranks.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            quarter_mask: u8::read_canonical_le(reader)?,
            start_game_clock_ds: u16::read_canonical_le(reader)?,
            end_game_clock_ds: u16::read_canonical_le(reader)?,
            target_lineup_ranks: <[u8; 5]>::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for CompiledRotationScript {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.stints.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            stints: Vec::<CompiledRotationStint>::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for TeamTacticsConfig {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.pace.write_canonical_le(out);
        self.transition_push.write_canonical_le(out);
        self.default_spacing.write_canonical_le(out);
        self.primary_handlers.write_canonical_le(out);
        self.play_weights.write_canonical_le(out);
        self.orb_crash_count.write_canonical_le(out);
        self.defensive_gameplan_id.write_canonical_le(out);
        self.sag_off_3pt_threshold.write_canonical_le(out);
        self.foul_up_three_policy.write_canonical_le(out);
        self.matchup_overrides.write_canonical_le(out);
        self.full_court_press_clutch.write_canonical_le(out);
        self.rotation_script.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            pace: u8::read_canonical_le(reader)?,
            transition_push: u8::read_canonical_le(reader)?,
            default_spacing: u8::read_canonical_le(reader)?,
            primary_handlers: InlinePlayerList::<5>::read_canonical_le(reader)?,
            play_weights: Vec::<(String, f64)>::read_canonical_le(reader)?,
            orb_crash_count: u8::read_canonical_le(reader)?,
            defensive_gameplan_id: GameplanId::read_canonical_le(reader)?,
            sag_off_3pt_threshold: u8::read_canonical_le(reader)?,
            foul_up_three_policy: FoulUpThreePolicy::read_canonical_le(reader)?,
            matchup_overrides: Vec::<(u8, u8)>::read_canonical_le(reader)?,
            full_court_press_clutch: bool::read_canonical_le(reader)?,
            rotation_script: CompiledRotationScript::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for CompiledTeamSnapshot {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.team_id.write_canonical_le(out);
        self.tactics.write_canonical_le(out);
        self.players.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let team_id = String::read_canonical_le(reader)?;
        validate_id_string(&team_id)?;
        Ok(Self {
            team_id,
            tactics: TeamTacticsConfig::read_canonical_le(reader)?,
            players: Vec::<CompiledPlayerSnapshot>::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for ConfigHashes {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.ruleset_sha256.write_canonical_le(out);
        self.tunables_sha256.write_canonical_le(out);
        self.playbooks_sha256.write_canonical_le(out);
        self.defenses_sha256.write_canonical_le(out);
        self.badges_sha256.write_canonical_le(out);
        self.rosters_sha256.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            ruleset_sha256: <[u8; 32]>::read_canonical_le(reader)?,
            tunables_sha256: <[u8; 32]>::read_canonical_le(reader)?,
            playbooks_sha256: <[u8; 32]>::read_canonical_le(reader)?,
            defenses_sha256: <[u8; 32]>::read_canonical_le(reader)?,
            badges_sha256: <[u8; 32]>::read_canonical_le(reader)?,
            rosters_sha256: <[u8; 32]>::read_canonical_le(reader)?,
        })
    }
}

/// Match initialization spec, revision 1 (pre-V2).
///
/// Frozen layout: the embedded [`EngineTunables`] payload is revision 1, which
/// carries none of the physics parameter arrays. This type is kept so archives
/// written before V2 stay loadable and re-encode byte-identically. New specs are
/// [`MatchInitSpecV2`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MatchInitSpecV1 {
    pub schema_version: u16,
    pub engine_semver: String,
    pub engine_git_sha: String,
    pub rustc_version_sha256: [u8; 32],
    pub engine_wasm_sha256: [u8; 32],
    pub cargo_lock_sha256: [u8; 32],
    pub seed: u64,
    pub canonical_team_id_override: Option<[u8; 2]>,
    pub intentional_foul_policy: IntentionalFoulPolicy,
    pub config_hashes: ConfigHashes,
    pub ruleset: RuleSet,
    pub tunables: EngineTunables,
    pub playbooks: Vec<CompiledPlaybook>,
    pub defenses: Vec<CompiledDefenseGameplan>,
    pub badges: Vec<BadgeDef>,
    pub home_team: CompiledTeamSnapshot,
    pub away_team: CompiledTeamSnapshot,
    pub state_hash_mode: StateHashMode,
}

impl CanonicalLeBytes for MatchInitSpecV1 {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.schema_version.write_canonical_le(out);
        self.engine_semver.write_canonical_le(out);
        self.engine_git_sha.write_canonical_le(out);
        self.rustc_version_sha256.write_canonical_le(out);
        self.engine_wasm_sha256.write_canonical_le(out);
        self.cargo_lock_sha256.write_canonical_le(out);
        self.seed.write_canonical_le(out);
        self.canonical_team_id_override.write_canonical_le(out);
        self.intentional_foul_policy.write_canonical_le(out);
        self.config_hashes.write_canonical_le(out);
        self.ruleset.write_canonical_le(out);
        self.tunables.write_canonical_le(out);
        self.playbooks.write_canonical_le(out);
        self.defenses.write_canonical_le(out);
        self.badges.write_canonical_le(out);
        self.home_team.write_canonical_le(out);
        self.away_team.write_canonical_le(out);
        self.state_hash_mode.write_canonical_le(out);
    }

    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let schema_version = u16::read_canonical_le(reader)?;
        if schema_version != 1 {
            return Err(DecodeError::UnsupportedVersion {
                version: schema_version,
            });
        }
        Ok(Self {
            schema_version,
            engine_semver: String::read_canonical_le(reader)?,
            engine_git_sha: String::read_canonical_le(reader)?,
            rustc_version_sha256: <[u8; 32]>::read_canonical_le(reader)?,
            engine_wasm_sha256: <[u8; 32]>::read_canonical_le(reader)?,
            cargo_lock_sha256: <[u8; 32]>::read_canonical_le(reader)?,
            seed: u64::read_canonical_le(reader)?,
            canonical_team_id_override: Option::<[u8; 2]>::read_canonical_le(reader)?,
            intentional_foul_policy: IntentionalFoulPolicy::read_canonical_le(reader)?,
            config_hashes: ConfigHashes::read_canonical_le(reader)?,
            ruleset: RuleSet::read_canonical_le(reader)?,
            tunables: EngineTunables::read_canonical_le(reader)?,
            playbooks: Vec::<CompiledPlaybook>::read_canonical_le(reader)?,
            defenses: Vec::<CompiledDefenseGameplan>::read_canonical_le(reader)?,
            badges: Vec::<BadgeDef>::read_canonical_le(reader)?,
            home_team: CompiledTeamSnapshot::read_canonical_le(reader)?,
            away_team: CompiledTeamSnapshot::read_canonical_le(reader)?,
            state_hash_mode: StateHashMode::read_canonical_le(reader)?,
        })
    }
}

fn write_playbook_graphs_extension(out: &mut Vec<u8>, graphs: &[CompiledPlaybookGraphV2]) {
    if graphs.is_empty() {
        return;
    }
    PLAYBOOK_GRAPH_EXTENSION_MAGIC.write_canonical_le(out);
    PLAYBOOK_GRAPH_EXTENSION_VERSION.write_canonical_le(out);
    (graphs.len() as u16).write_canonical_le(out);
    graphs.to_vec().write_canonical_le(out);
}

fn read_playbook_graphs_extension(
    reader: &mut CanonicalReader<'_>,
) -> Result<Vec<CompiledPlaybookGraphV2>, DecodeError> {
    if reader.remaining() < 4 {
        return Ok(Vec::new());
    }
    let start = reader.position();
    let magic = u32::read_canonical_le(reader)?;
    if magic != PLAYBOOK_GRAPH_EXTENSION_MAGIC {
        reader.seek(start);
        return Ok(Vec::new());
    }
    let version = u16::read_canonical_le(reader)?;
    if version != PLAYBOOK_GRAPH_EXTENSION_VERSION {
        return Err(DecodeError::UnsupportedVersion { version });
    }
    let count = u16::read_canonical_le(reader)? as usize;
    if count > 32 {
        return Err(DecodeError::ManifestTooLarge {
            bytes: count,
            limit: 32,
        });
    }
    let graphs = Vec::<CompiledPlaybookGraphV2>::read_canonical_le(reader)?;
    if graphs.len() != count {
        return Err(DecodeError::InvalidFieldValue {
            field: "CompiledPlaybookGraphV2.count",
        });
    }
    for graph in &graphs {
        graph.validate()?;
    }
    Ok(graphs)
}

fn write_defense_strategy_extension(
    out: &mut Vec<u8>,
    strategy: Option<&CompiledDefenseStrategyV2>,
) {
    let Some(strategy) = strategy else {
        return;
    };
    DEFENSE_STRATEGY_EXTENSION_MAGIC.write_canonical_le(out);
    DEFENSE_STRATEGY_EXTENSION_VERSION.write_canonical_le(out);
    strategy.write_canonical_le(out);
}

fn read_defense_strategy_v1(
    reader: &mut CanonicalReader<'_>,
) -> Result<CompiledDefenseStrategyV2, DecodeError> {
    // DEF2 v1 carried the three original team fields. Read them explicitly so
    // an existing v1 suffix remains decodable after the v2 additive extension.
    let mut teams = [None, None];
    for team in &mut teams {
        *team = match reader.read_u8()? {
            0 => None,
            1 => Some(CompiledTeamDefenseStrategyV2 {
                domino_rotation: <[u8; 5]>::read_canonical_le(reader)?,
                opponent_adjustments: Vec::<CompiledOpponentAdjustmentV2>::read_canonical_le(
                    reader,
                )?,
                lineup_constraints: CompiledLineupConstraintsV2::read_canonical_le(reader)?,
                closing_lineup_ranks: None,
                stagger_groups: Vec::new(),
                sideline_trap_enabled: false,
                possession_platoons: Vec::new(),
            }),
            value => {
                return Err(DecodeError::InvalidEnumValue {
                    field: "Option",
                    value: u32::from(value),
                });
            }
        };
    }
    Ok(CompiledDefenseStrategyV2 { teams })
}

fn read_defense_strategy_extension(
    reader: &mut CanonicalReader<'_>,
) -> Result<Option<CompiledDefenseStrategyV2>, DecodeError> {
    if reader.remaining() < 4 {
        return Ok(None);
    }
    let start = reader.position();
    let magic = u32::read_canonical_le(reader)?;
    if magic != DEFENSE_STRATEGY_EXTENSION_MAGIC {
        reader.seek(start);
        return Ok(None);
    }
    let version = u16::read_canonical_le(reader)?;
    let strategy = match version {
        1 => read_defense_strategy_v1(reader)?,
        DEFENSE_STRATEGY_EXTENSION_VERSION => CompiledDefenseStrategyV2::read_canonical_le(reader)?,
        _ => return Err(DecodeError::UnsupportedVersion { version }),
    };
    strategy.validate()?;
    Ok(Some(strategy))
}

fn read_shot_kinematics_extension(
    reader: &mut CanonicalReader<'_>,
) -> Result<Option<ShotKinematicsConfigV1>, DecodeError> {
    match reader.remaining() {
        0 => return Ok(None),
        1..=3 => {
            return Err(DecodeError::UnexpectedEof {
                offset: reader.position(),
            })
        }
        _ => {}
    }
    if reader.peek_bytes(4) != Some(b"SKC1") {
        return Ok(None);
    }
    let _tag = reader.read_bytes(4)?;
    let version = u16::read_canonical_le(reader)?;
    if version != SHOT_KINEMATICS_EXTENSION_VERSION {
        return Err(DecodeError::UnsupportedVersion { version });
    }
    let config = ShotKinematicsConfigV1 {
        ground_prep_brake_accel_m_s2: f64::read_canonical_le(reader)?,
        ground_prep_turn_rate_rad_s: f64::read_canonical_le(reader)?,
        speed_free_threshold_m_s: f64::read_canonical_le(reader)?,
        speed_penalty_span_m_s: f64::read_canonical_le(reader)?,
        facing_free_threshold_rad: f64::read_canonical_le(reader)?,
        facing_penalty_span_rad: f64::read_canonical_le(reader)?,
        max_imbalance_logit_penalty: f64::read_canonical_le(reader)?,
    };
    config.validate()?;
    Ok(Some(config))
}

impl CanonicalLeBytes for MatchInitSpecV2 {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.schema_version.write_canonical_le(out);
        self.engine_semver.write_canonical_le(out);
        self.engine_git_sha.write_canonical_le(out);
        self.rustc_version_sha256.write_canonical_le(out);
        self.engine_wasm_sha256.write_canonical_le(out);
        self.cargo_lock_sha256.write_canonical_le(out);
        self.seed.write_canonical_le(out);
        self.canonical_team_id_override.write_canonical_le(out);
        self.intentional_foul_policy.write_canonical_le(out);
        self.config_hashes.write_canonical_le(out);
        self.ruleset.write_canonical_le(out);
        self.tunables.write_canonical_le(out);
        self.playbooks.write_canonical_le(out);
        self.defenses.write_canonical_le(out);
        self.badges.write_canonical_le(out);
        self.home_team.write_canonical_le(out);
        self.away_team.write_canonical_le(out);
        self.state_hash_mode.write_canonical_le(out);
        write_playbook_graphs_extension(out, &self.playbook_graphs);
        write_defense_strategy_extension(out, self.defense_strategy.as_ref());
        if let Some(config) = &self.shot_kinematics {
            SHOT_KINEMATICS_EXTENSION_MAGIC.write_canonical_le(out);
            SHOT_KINEMATICS_EXTENSION_VERSION.write_canonical_le(out);
            config.ground_prep_brake_accel_m_s2.write_canonical_le(out);
            config.ground_prep_turn_rate_rad_s.write_canonical_le(out);
            config.speed_free_threshold_m_s.write_canonical_le(out);
            config.speed_penalty_span_m_s.write_canonical_le(out);
            config.facing_free_threshold_rad.write_canonical_le(out);
            config.facing_penalty_span_rad.write_canonical_le(out);
            config.max_imbalance_logit_penalty.write_canonical_le(out);
        }
    }

    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let schema_version = u16::read_canonical_le(reader)?;
        if schema_version != 2 {
            return Err(DecodeError::UnsupportedVersion {
                version: schema_version,
            });
        }
        Ok(Self {
            schema_version,
            engine_semver: String::read_canonical_le(reader)?,
            engine_git_sha: String::read_canonical_le(reader)?,
            rustc_version_sha256: <[u8; 32]>::read_canonical_le(reader)?,
            engine_wasm_sha256: <[u8; 32]>::read_canonical_le(reader)?,
            cargo_lock_sha256: <[u8; 32]>::read_canonical_le(reader)?,
            seed: u64::read_canonical_le(reader)?,
            canonical_team_id_override: Option::<[u8; 2]>::read_canonical_le(reader)?,
            intentional_foul_policy: IntentionalFoulPolicy::read_canonical_le(reader)?,
            config_hashes: ConfigHashes::read_canonical_le(reader)?,
            ruleset: RuleSet::read_canonical_le(reader)?,
            tunables: EngineTunables::read_canonical_le(reader)?,
            playbooks: Vec::<CompiledPlaybook>::read_canonical_le(reader)?,
            defenses: Vec::<CompiledDefenseGameplan>::read_canonical_le(reader)?,
            badges: Vec::<BadgeDef>::read_canonical_le(reader)?,
            home_team: CompiledTeamSnapshot::read_canonical_le(reader)?,
            away_team: CompiledTeamSnapshot::read_canonical_le(reader)?,
            state_hash_mode: StateHashMode::read_canonical_le(reader)?,
            playbook_graphs: read_playbook_graphs_extension(reader)?,
            defense_strategy: read_defense_strategy_extension(reader)?,
            shot_kinematics: read_shot_kinematics_extension(reader)?,
        })
    }
}

impl MatchInitSpecV2 {
    /// Decode an init spec of either revision using explicit leading schema
    /// version / envelope dispatch (never speculative trial decoding).
    pub fn decode_compat(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = CanonicalReader::new(bytes);
        let spec = Self::read_canonical_le_compat(&mut reader)?;
        reader.ensure_eof()?;
        Ok(spec)
    }

    /// Read an init spec of either revision from a stream using explicit
    /// leading version / envelope dispatch.
    pub fn read_canonical_le_compat(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        if let Some(hdr_bytes) = reader.peek_bytes(super::ENVELOPE_HEADER_BYTES) {
            if let Some(hdr) = super::VersionedEnvelopeHeader::peek(hdr_bytes) {
                if hdr.magic == super::MAGIC_SPEC_V3 {
                    return Err(DecodeError::UnsupportedVersion {
                        version: hdr.version,
                    });
                }
            }
        }
        let Some(ver_bytes) = reader.peek_bytes(2) else {
            return Err(DecodeError::UnexpectedEof {
                offset: reader.position(),
            });
        };
        match u16::from_le_bytes([ver_bytes[0], ver_bytes[1]]) {
            1 => Ok(Self::from_legacy(MatchInitSpecV1::read_canonical_le(
                reader,
            )?)),
            2 => Self::read_canonical_le(reader),
            version => Err(DecodeError::UnsupportedVersion { version }),
        }
    }

    /// Build a revision 2 spec from a legacy revision 1 spec.
    ///
    /// The legacy tunables payload carries no physics parameter arrays, so they
    /// are filled with their documented defaults and the tunables revision is
    /// advanced.
    pub fn from_legacy(mut legacy: MatchInitSpecV1) -> Self {
        legacy.tunables.upgrade_wire_version();
        Self {
            schema_version: 2,
            engine_semver: legacy.engine_semver,
            engine_git_sha: legacy.engine_git_sha,
            rustc_version_sha256: legacy.rustc_version_sha256,
            engine_wasm_sha256: legacy.engine_wasm_sha256,
            cargo_lock_sha256: legacy.cargo_lock_sha256,
            seed: legacy.seed,
            canonical_team_id_override: legacy.canonical_team_id_override,
            intentional_foul_policy: legacy.intentional_foul_policy,
            config_hashes: legacy.config_hashes,
            ruleset: legacy.ruleset,
            tunables: legacy.tunables,
            playbooks: legacy.playbooks,
            defenses: legacy.defenses,
            badges: legacy.badges,
            home_team: legacy.home_team,
            away_team: legacy.away_team,
            state_hash_mode: legacy.state_hash_mode,
            playbook_graphs: Vec::new(),
            defense_strategy: None,
            shot_kinematics: None,
        }
    }
}

#[cfg(test)]
mod shot_kinematics_extension_tests {
    use super::*;

    fn config() -> ShotKinematicsConfigV1 {
        ShotKinematicsConfigV1 {
            ground_prep_brake_accel_m_s2: 4.0,
            ground_prep_turn_rate_rad_s: 6.0,
            speed_free_threshold_m_s: 1.0,
            speed_penalty_span_m_s: 3.0,
            facing_free_threshold_rad: 0.2,
            facing_penalty_span_rad: 1.0,
            max_imbalance_logit_penalty: 1.5,
        }
    }

    #[test]
    fn skc1_extension_is_a_62_byte_ordered_tail_and_round_trips() {
        let value = config();
        let mut encoded = Vec::new();
        SHOT_KINEMATICS_EXTENSION_MAGIC.write_canonical_le(&mut encoded);
        SHOT_KINEMATICS_EXTENSION_VERSION.write_canonical_le(&mut encoded);
        value
            .ground_prep_brake_accel_m_s2
            .write_canonical_le(&mut encoded);
        value
            .ground_prep_turn_rate_rad_s
            .write_canonical_le(&mut encoded);
        value
            .speed_free_threshold_m_s
            .write_canonical_le(&mut encoded);
        value
            .speed_penalty_span_m_s
            .write_canonical_le(&mut encoded);
        value
            .facing_free_threshold_rad
            .write_canonical_le(&mut encoded);
        value
            .facing_penalty_span_rad
            .write_canonical_le(&mut encoded);
        value
            .max_imbalance_logit_penalty
            .write_canonical_le(&mut encoded);
        assert_eq!(encoded.len(), 62);
        assert_eq!(&encoded[..4], b"SKC1");
        assert_eq!(&encoded[4..6], &1u16.to_le_bytes());
        let mut reader = CanonicalReader::new(&encoded);
        assert_eq!(
            read_shot_kinematics_extension(&mut reader).unwrap(),
            Some(value)
        );
        reader.ensure_eof().unwrap();
    }

    #[test]
    fn skc1_rejects_partial_unknown_bad_version_and_invalid_payloads() {
        for suffix in [b"S".as_slice(), b"SKC".as_slice(), b"SKC1\x01".as_slice()] {
            assert!(matches!(
                read_shot_kinematics_extension(&mut CanonicalReader::new(suffix)),
                Err(DecodeError::UnexpectedEof { .. })
            ));
        }
        assert_eq!(
            read_shot_kinematics_extension(&mut CanonicalReader::new(b"NOPE")),
            Ok(None)
        );
        let mut bad_version = b"SKC1".to_vec();
        bad_version.extend_from_slice(&2u16.to_le_bytes());
        assert_eq!(
            read_shot_kinematics_extension(&mut CanonicalReader::new(&bad_version)),
            Err(DecodeError::UnsupportedVersion { version: 2 })
        );
        let mut invalid = b"SKC1".to_vec();
        1u16.write_canonical_le(&mut invalid);
        for value in [f64::NAN, 6.0, 4.0, 3.0, 0.2, 1.0, 1.5] {
            value.write_canonical_le(&mut invalid);
        }
        assert!(matches!(
            read_shot_kinematics_extension(&mut CanonicalReader::new(&invalid)),
            Err(DecodeError::NonFiniteValue)
        ));
    }

    #[test]
    fn config_validation_rejects_nonfinite_and_out_of_range_values() {
        assert!(config().validate().is_ok());
        let mut invalid = config();
        invalid.max_imbalance_logit_penalty = f64::INFINITY;
        assert_eq!(
            invalid.validate(),
            Err(ShotKinematicsConfigError::NonFiniteField(
                "max_imbalance_logit_penalty"
            ))
        );
        invalid = config();
        invalid.speed_penalty_span_m_s = 0.0;
        assert!(matches!(
            invalid.validate(),
            Err(ShotKinematicsConfigError::OutOfRange {
                field: "speed_penalty_span_m_s",
                ..
            })
        ));
    }
}

#[cfg(test)]
mod defense_strategy_extension_tests {
    use super::*;

    fn away_strategy() -> CompiledTeamDefenseStrategyV2 {
        CompiledTeamDefenseStrategyV2 {
            domino_rotation: [1, 2, 3, 4, 0],
            opponent_adjustments: vec![CompiledOpponentAdjustmentV2 {
                adjustment: OpponentAdjustmentV2::HackTarget,
                opponent_team_id: GameplanId::new("boston_five_out").unwrap(),
                target: Some(0),
                strength: 0.9,
            }],
            lineup_constraints: CompiledLineupConstraintsV2 {
                min_primary_creators: 1,
                min_spacers: 0,
                min_point_of_attack: 0,
                min_rim_protectors: 0,
                closing_five_small_ball_exempt: false,
            },
            closing_lineup_ranks: Some([0, 5, 6, 7, 8]),
            stagger_groups: vec![[0, 1], [5, 6]],
            sideline_trap_enabled: true,
            possession_platoons: vec![[1, 6]],
        }
    }

    #[test]
    fn def2_v2_suffix_round_trips_and_carries_version_2() {
        let strategy = CompiledDefenseStrategyV2 {
            teams: [None, Some(away_strategy())],
        };
        let bytes = defense_strategy_extension_bytes(Some(&strategy));
        assert_eq!(&bytes[..4], &DEFENSE_STRATEGY_EXTENSION_MAGIC.to_le_bytes());
        assert_eq!(
            &bytes[4..6],
            &DEFENSE_STRATEGY_EXTENSION_VERSION.to_le_bytes()
        );
        assert_eq!(DEFENSE_STRATEGY_EXTENSION_VERSION, 2);
        let mut reader = CanonicalReader::new(&bytes);
        let decoded = read_defense_strategy_extension(&mut reader)
            .unwrap()
            .unwrap();
        reader.ensure_eof().unwrap();
        assert_eq!(decoded, strategy);
        assert!(defense_strategy_extension_bytes(None).is_empty());
    }

    #[test]
    fn def2_v1_suffix_still_decodes_with_the_v2_fields_defaulted() {
        // DEF2 v1 carried only the rotation, adjustments and constraints per team.
        let legacy = CompiledTeamDefenseStrategyV2 {
            closing_lineup_ranks: None,
            stagger_groups: Vec::new(),
            sideline_trap_enabled: false,
            possession_platoons: Vec::new(),
            ..away_strategy()
        };
        let mut bytes = Vec::new();
        DEFENSE_STRATEGY_EXTENSION_MAGIC.write_canonical_le(&mut bytes);
        1u16.write_canonical_le(&mut bytes);
        1u8.write_canonical_le(&mut bytes);
        legacy.domino_rotation.write_canonical_le(&mut bytes);
        legacy.opponent_adjustments.write_canonical_le(&mut bytes);
        legacy.lineup_constraints.write_canonical_le(&mut bytes);
        0u8.write_canonical_le(&mut bytes);
        let mut reader = CanonicalReader::new(&bytes);
        let decoded = read_defense_strategy_extension(&mut reader)
            .unwrap()
            .unwrap();
        reader.ensure_eof().unwrap();
        assert_eq!(decoded.teams, [Some(legacy), None]);
    }

    #[test]
    fn def2_rejects_unknown_versions_and_malformed_groups() {
        let mut bytes = Vec::new();
        DEFENSE_STRATEGY_EXTENSION_MAGIC.write_canonical_le(&mut bytes);
        99u16.write_canonical_le(&mut bytes);
        assert_eq!(
            read_defense_strategy_extension(&mut CanonicalReader::new(&bytes)),
            Err(DecodeError::UnsupportedVersion { version: 99 })
        );
        let duplicate_closing = CompiledTeamDefenseStrategyV2 {
            closing_lineup_ranks: Some([0, 1, 1, 2, 3]),
            ..away_strategy()
        };
        assert_eq!(
            duplicate_closing.validate(),
            Err(DecodeError::InvalidFieldValue {
                field: "CompiledTeamDefenseStrategyV2.closing_lineup_ranks",
            })
        );
        let self_pair = CompiledTeamDefenseStrategyV2 {
            stagger_groups: vec![[2, 2]],
            ..away_strategy()
        };
        assert_eq!(
            self_pair.validate(),
            Err(DecodeError::InvalidFieldValue {
                field: "CompiledTeamDefenseStrategyV2.stagger_groups",
            })
        );
        let bad_platoons = CompiledTeamDefenseStrategyV2 {
            possession_platoons: vec![[1, 6], [6, 7]],
            ..away_strategy()
        };
        assert_eq!(
            bad_platoons.validate(),
            Err(DecodeError::InvalidFieldValue {
                field: "CompiledTeamDefenseStrategyV2.possession_platoons",
            })
        );
        let self_paired = CompiledTeamDefenseStrategyV2 {
            possession_platoons: vec![[3, 3]],
            ..away_strategy()
        };
        assert_eq!(
            self_paired.validate(),
            Err(DecodeError::InvalidFieldValue {
                field: "CompiledTeamDefenseStrategyV2.possession_platoons",
            })
        );
        assert!(away_strategy().validate().is_ok());
    }

    #[test]
    fn explicit_spec_version_dispatch_and_envelope_header_behave_explicitly() {
        let hdr = crate::wire_schema_v1::VersionedEnvelopeHeader::new(
            crate::wire_schema_v1::MAGIC_SPEC_V3,
            3,
        );
        let mut buf = Vec::new();
        hdr.write_le(&mut buf);
        assert_eq!(buf.len(), crate::wire_schema_v1::ENVELOPE_HEADER_BYTES);
        assert_eq!(
            crate::wire_schema_v1::VersionedEnvelopeHeader::peek(&buf),
            Some(hdr)
        );
        let mut reader = CanonicalReader::new(&buf);
        assert_eq!(
            crate::wire_schema_v1::VersionedEnvelopeHeader::read_le(&mut reader),
            Ok(hdr)
        );
        reader.ensure_eof().unwrap();

        // V3 envelope magic fails with its explicit header version rather than falling back.
        assert_eq!(
            MatchInitSpecV2::decode_compat(&buf),
            Err(DecodeError::UnsupportedVersion { version: 3 })
        );

        // Truncated V2 payload reports the V2 UnexpectedEof directly rather than V1's UnsupportedVersion.
        let mut truncated_v2 = Vec::new();
        2u16.write_canonical_le(&mut truncated_v2);
        8u32.write_canonical_le(&mut truncated_v2);
        truncated_v2.extend_from_slice(b"abc");
        assert!(matches!(
            MatchInitSpecV2::decode_compat(&truncated_v2),
            Err(DecodeError::UnexpectedEof { .. })
        ));
    }
}
