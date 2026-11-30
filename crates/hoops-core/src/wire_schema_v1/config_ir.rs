use serde::{Deserialize, Serialize};

use crate::canonical_le_bytes::{
    validate_id_string, CanonicalLeBytes, CanonicalReader, DecodeError,
};
use crate::wire_schema_v1::commands::InlinePlayerList;
use crate::wire_schema_v1::commands::{GameplanId, PlayId, PnrRuleId};
use crate::wire_schema_v1::enums::*;
use crate::wire_schema_v1::tunables::EngineTunables;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CourtRules {
    pub length_m: f64,
    pub width_m: f64,
    pub rim_offset_m: f64,
    pub rim_height_m: f64,
    pub three_arc_radius_m: f64,
    pub corner_three_dist_m: f64,
    pub paint_width_m: f64,
    pub paint_length_m: f64,
    pub restricted_area_radius_m: f64,
    pub oob_runoff_m: f64,
}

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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RosterRules {
    pub max_team_players: u8,
    pub fiba_sub_clock_run_reentry_rule: bool,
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ClockRules {
    pub quarter_sec: u16,
    pub ot_sec: u16,
    pub stop_on_made_reg_last_sec: u16,
    pub stop_on_made_final_ot_sec: u16,
    pub min_catch_and_shoot_ds: u16,
    pub live_rebound_03s_enabled: bool,
    pub free_throw_timer_ds: u16,
    pub shot_clock_airball_defense_control_continues: bool,
    pub shot_clock_policy: ShotClockResetPolicy,
    pub full_shot_clock_ds: u16,
    pub reset_shot_clock_ds: u16,
    pub defensive_3sec_enabled: bool,
    pub back_to_basket_zone: u8,
    pub closely_guarded_5sec_enabled: bool,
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FoulRules {
    pub foul_out_limit: u8,
    pub offensive_foul_counts_toward_team_fouls: bool,
    pub regulation_bonus_threshold: u8,
    pub regulation_l2m_bonus_threshold: Option<u8>,
    pub ot_team_foul_reset_each: bool,
    pub ot_bonus_threshold: u8,
    pub ot_l2m_bonus_threshold: Option<u8>,
    pub goaltend_mode: u8,
    pub possession_start_mode: u8,
    pub short_handed_rule: u8,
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TimeoutRules {
    pub team_to_ds: u16,
    pub mandatory_to_ds: u16,
    pub quarter_break_ds: u16,
    pub ot_break_ds: u16,
    pub halftime_ds: u16,
    pub review_dead_time_ds: u16,
    pub q_total_to: u8,
    pub q4_enter_cap: u8,
    pub q4_l3m_cap: u8,
    pub h1_to: u8,
    pub h2_to: u8,
    pub h2_l2m_cap: u8,
    pub ot_to: u8,
    pub mandatory_first_charge_policy: MandatoryFirstChargePolicy,
    pub live_ball_player_to_allowed: bool,
    pub to_between_fts_allowed: bool,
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChallengeRules {
    pub mode: u8,
    pub max_base: u8,
    pub bonus_on_first_success: bool,
    pub requires_and_charges_timeout: bool,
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RuleSet {
    pub rule_id: String,
    pub court: CourtRules,
    pub roster: RosterRules,
    pub clocks: ClockRules,
    pub fouls: FoulRules,
    pub timeouts: TimeoutRules,
    pub challenges: ChallengeRules,
}

impl RuleSet {
    pub fn nba_default() -> Self {
        Self {
            rule_id: "nba_2023_24".to_owned(),
            court: CourtRules {
                length_m: 28.6512,
                width_m: 15.24,
                rim_offset_m: 1.6002,
                rim_height_m: 3.048,
                three_arc_radius_m: 7.239,
                corner_three_dist_m: 6.7056,
                paint_width_m: 4.8768,
                paint_length_m: 5.7912,
                restricted_area_radius_m: 1.2192,
                oob_runoff_m: 3.0,
            },
            roster: RosterRules {
                max_team_players: 15,
                fiba_sub_clock_run_reentry_rule: false,
            },
            clocks: ClockRules {
                quarter_sec: 720,
                ot_sec: 300,
                stop_on_made_reg_last_sec: 60,
                stop_on_made_final_ot_sec: 120,
                min_catch_and_shoot_ds: 3,
                live_rebound_03s_enabled: true,
                free_throw_timer_ds: 100,
                shot_clock_airball_defense_control_continues: false,
                shot_clock_policy: ShotClockResetPolicy::NbaRule7,
                full_shot_clock_ds: 240,
                reset_shot_clock_ds: 140,
                defensive_3sec_enabled: true,
                back_to_basket_zone: 1,
                closely_guarded_5sec_enabled: false,
            },
            fouls: FoulRules {
                foul_out_limit: 6,
                offensive_foul_counts_toward_team_fouls: false,
                regulation_bonus_threshold: 5,
                regulation_l2m_bonus_threshold: Some(2),
                ot_team_foul_reset_each: true,
                ot_bonus_threshold: 4,
                ot_l2m_bonus_threshold: Some(2),
                goaltend_mode: 0,
                possession_start_mode: 0,
                short_handed_rule: 0,
            },
            timeouts: TimeoutRules {
                team_to_ds: 750,
                mandatory_to_ds: 1650,
                quarter_break_ds: 1500,
                ot_break_ds: 1500,
                halftime_ds: 9000,
                review_dead_time_ds: 300,
                q_total_to: 7,
                q4_enter_cap: 4,
                q4_l3m_cap: 2,
                h1_to: 4,
                h2_to: 4,
                h2_l2m_cap: 2,
                ot_to: 2,
                mandatory_first_charge_policy: MandatoryFirstChargePolicy::HomeFirst,
                live_ball_player_to_allowed: true,
                to_between_fts_allowed: true,
            },
            challenges: ChallengeRules {
                mode: 1,
                max_base: 1,
                bonus_on_first_success: true,
                requires_and_charges_timeout: true,
            },
        }
    }

    pub fn fiba_default() -> Self {
        Self {
            rule_id: "fiba_2024".to_owned(),
            court: CourtRules {
                length_m: 28.0,
                width_m: 15.0,
                rim_offset_m: 1.575,
                rim_height_m: 3.05,
                three_arc_radius_m: 6.75,
                corner_three_dist_m: 6.60,
                paint_width_m: 4.90,
                paint_length_m: 5.80,
                restricted_area_radius_m: 1.25,
                oob_runoff_m: 3.0,
            },
            roster: RosterRules {
                max_team_players: 12,
                fiba_sub_clock_run_reentry_rule: true,
            },
            clocks: ClockRules {
                quarter_sec: 600,
                ot_sec: 300,
                stop_on_made_reg_last_sec: 0,
                stop_on_made_final_ot_sec: 120,
                min_catch_and_shoot_ds: 3,
                live_rebound_03s_enabled: false,
                free_throw_timer_ds: 50,
                shot_clock_airball_defense_control_continues: true,
                shot_clock_policy: ShotClockResetPolicy::FibaArt29,
                full_shot_clock_ds: 240,
                reset_shot_clock_ds: 140,
                defensive_3sec_enabled: false,
                back_to_basket_zone: 0,
                closely_guarded_5sec_enabled: true,
            },
            fouls: FoulRules {
                foul_out_limit: 5,
                offensive_foul_counts_toward_team_fouls: true,
                regulation_bonus_threshold: 5,
                regulation_l2m_bonus_threshold: None,
                ot_team_foul_reset_each: false,
                ot_bonus_threshold: 5,
                ot_l2m_bonus_threshold: None,
                goaltend_mode: 1,
                possession_start_mode: 1,
                short_handed_rule: 1,
            },
            timeouts: TimeoutRules {
                team_to_ds: 600,
                mandatory_to_ds: 0,
                quarter_break_ds: 1200,
                ot_break_ds: 1200,
                halftime_ds: 9000,
                review_dead_time_ds: 300,
                q_total_to: 5,
                q4_enter_cap: 3,
                q4_l3m_cap: 2,
                h1_to: 2,
                h2_to: 3,
                h2_l2m_cap: 2,
                ot_to: 1,
                mandatory_first_charge_policy: MandatoryFirstChargePolicy::HomeFirst,
                live_ball_player_to_allowed: false,
                to_between_fts_allowed: false,
            },
            challenges: ChallengeRules {
                mode: 2,
                max_base: 1,
                bonus_on_first_success: false,
                requires_and_charges_timeout: false,
            },
        }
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

/// Typed meaning of the frozen `CompiledPlayPhase.exit_trigger_kind` byte.
/// Keep the numeric mapping stable: this is encoded as a raw u8 in V1.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhaseExitTriggerKind {
    TimerFallbackOnly = 0,
    OnScreenContact = 1,
    OnPassCompleted = 2,
    OnPlayerReachedAnchor = 3,
}

impl PhaseExitTriggerKind {
    pub const fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::TimerFallbackOnly),
            1 => Some(Self::OnScreenContact),
            2 => Some(Self::OnPassCompleted),
            3 => Some(Self::OnPlayerReachedAnchor),
            _ => None,
        }
    }
}

impl Serialize for PhaseExitTriggerKind {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u8(*self as u8)
    }
}

impl<'de> Deserialize<'de> for PhaseExitTriggerKind {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = u8::deserialize(deserializer)?;
        Self::from_u8(value).ok_or_else(|| {
            serde::de::Error::custom(format!("invalid PhaseExitTriggerKind value {value}"))
        })
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct CompiledPlayPhase {
    pub base_epv: f64,
    pub max_duration_ds: u16,
    pub exit_trigger_kind: PhaseExitTriggerKind,
    pub exit_target_role: u8,
    pub exit_fallback_ds: u16,
    pub actions: [(u8, u8, u8, u8, f64, f64, f64); 5],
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CompiledPlaybook {
    pub play_id: PlayId,
    pub min_shot_clock_ds: u16,
    pub allow_mirror: bool,
    pub role_priority: [u8; 5],
    pub slot_weights: [Vec<(u16, f64)>; 5],
    pub initial_positions: [(u8, u8, f64, f64); 5],
    pub phases: Vec<CompiledPlayPhase>,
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

/// V2 action vocabulary. V1 `CompiledPlayPhase.actions` remains frozen; V2
/// adds an independently tunable screen angle and is carried in the init-spec
/// extension rather than shifting any V1/V2 playbook field.
#[repr(u8)]
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PlayActionKindV2 {
    SpaceAnchor = 0,
    DribbleHold = 1,
    SetScreen = 2,
    RollToRim = 3,
    HoverPaint = 4,
    Dho = 5,
    OffballCut = 6,
    GhostScreen = 7,
    GortatSeal = 8,
    FakeDhoKeep = 9,
    Backdoor = 10,
    ZoneHighLow = 11,
}

impl PlayActionKindV2 {
    pub const fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::SpaceAnchor),
            1 => Some(Self::DribbleHold),
            2 => Some(Self::SetScreen),
            3 => Some(Self::RollToRim),
            4 => Some(Self::HoverPaint),
            5 => Some(Self::Dho),
            6 => Some(Self::OffballCut),
            7 => Some(Self::GhostScreen),
            8 => Some(Self::GortatSeal),
            9 => Some(Self::FakeDhoKeep),
            10 => Some(Self::Backdoor),
            11 => Some(Self::ZoneHighLow),
            _ => None,
        }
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

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct CompiledActionV2 {
    pub action_kind: PlayActionKindV2,
    pub anchor_kind: u8,
    pub side_tag: u8,
    pub target_role: u8,
    pub dx_m: f64,
    pub dy_m: f64,
    pub tempo: f64,
    pub screen_angle_rad: f64,
    pub cut_kind: u8,
}

impl CompiledActionV2 {
    pub fn as_legacy_action(self) -> (u8, u8, u8, u8, f64, f64, f64) {
        (
            match self.action_kind {
                PlayActionKindV2::OffballCut | PlayActionKindV2::Backdoor => {
                    PlayActionKindV2::HoverPaint as u8
                }
                PlayActionKindV2::GhostScreen => PlayActionKindV2::SetScreen as u8,
                PlayActionKindV2::GortatSeal => PlayActionKindV2::RollToRim as u8,
                PlayActionKindV2::FakeDhoKeep => PlayActionKindV2::Dho as u8,
                PlayActionKindV2::ZoneHighLow => PlayActionKindV2::SpaceAnchor as u8,
                other => other as u8,
            },
            self.anchor_kind,
            self.side_tag,
            self.target_role,
            self.dx_m,
            self.dy_m,
            self.tempo,
        )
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

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct CompiledPlayNodeV2 {
    pub node_id: u8,
    pub actions: [CompiledActionV2; 5],
    pub max_duration_ds: u16,
    pub fallback_node: Option<u8>,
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

/// Public-court conditions available to the play graph; no private defense
/// plan or ground-truth audit state is exposed to offense.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PlayEdgeConditionV2 {
    Always,
    AfterDs { ds: u16 },
    ScreenReady,
    PassCompletedToRole { role: u8 },
    ObservedCoverage { coverage: PnrCoverageKind },
    TargetAdvantage { role: u8, min_separation_m: f64 },
    DefenderOverplaysScreen { side_tag: u8, min_cosine: f64 },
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

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct CompiledPlayEdgeV2 {
    pub from_node: u8,
    pub to_node: u8,
    pub priority: u8,
    pub condition: PlayEdgeConditionV2,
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CompiledPlaybookGraphV2 {
    pub play_id: PlayId,
    pub initial_node: u8,
    pub nodes: Vec<CompiledPlayNodeV2>,
    pub edges: Vec<CompiledPlayEdgeV2>,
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

/// Per-opponent defensive adjustments a coach can configure (§9 P5).
///
/// These are strategy descriptors evaluated at runtime against the *observed*
/// opponent lineup; they never expose the opponent's private plan.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[repr(u8)]
#[serde(rename_all = "snake_case")]
pub enum OpponentAdjustmentV2 {
    /// Sag off the opponent's weakest shooter: the defense gives the
    /// lowest three-point rating more space.
    PerOppSag = 0,
    /// Hunt the matchup mismatch: the defense sends its best point-of-attack
    /// defender at the opponent's weakest perimeter matchup.
    MismatchHunt = 1,
    /// Double the catch: the defense sends a second defender at any player
    /// who catches the ball above the break.
    DoubleOnCatch = 2,
    /// Hack the target: the defense fouls the opponent's primary scorer.
    HackTarget = 3,
}

impl OpponentAdjustmentV2 {
    pub const fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::PerOppSag),
            1 => Some(Self::MismatchHunt),
            2 => Some(Self::DoubleOnCatch),
            3 => Some(Self::HackTarget),
            _ => None,
        }
    }
}

/// A configured opponent adjustment.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct CompiledOpponentAdjustmentV2 {
    pub adjustment: OpponentAdjustmentV2,
    /// The opponent team id this adjustment applies to.
    pub opponent_team_id: GameplanId,
    /// The opponent role or player id the adjustment targets, when the
    /// adjustment is player specific.
    pub target: Option<u8>,
    /// The adjustment strength in `[0.0, 1.0]`.
    pub strength: f64,
}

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

/// Functional lineup constraints for a team's own rotation (§9).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct CompiledLineupConstraintsV2 {
    pub min_primary_creators: u8,
    pub min_spacers: u8,
    pub min_point_of_attack: u8,
    pub min_rim_protectors: u8,
    /// When set, the closing five may be an explicit small-ball unit that
    /// is exempt from the guard-tier coverage requirement.
    pub closing_five_small_ball_exempt: bool,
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

/// The V2 defense strategy of one team.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CompiledTeamDefenseStrategyV2 {
    /// Domino rotation slots: for each defensive slot, the slot it rotates to
    /// when the rotation fires.
    pub domino_rotation: [u8; 5],
    pub opponent_adjustments: Vec<CompiledOpponentAdjustmentV2>,
    pub lineup_constraints: CompiledLineupConstraintsV2,
    /// Explicit five-player closing unit by team roster rank.
    pub closing_lineup_ranks: Option<[u8; 5]>,
    /// Pairs of roster ranks which should be staggered so at least one member
    /// of each pair remains on court.
    pub stagger_groups: Vec<[u8; 2]>,
    /// Enable the configured sideline two-man trap while full-court pressure is on.
    pub sideline_trap_enabled: bool,
    /// Offense/defense platoon pairs `[offense_rank, defense_rank]` by team
    /// roster rank: in the clutch window the right specialist for the
    /// upcoming possession side is the one kept on court (§9 攻防换人).
    pub possession_platoons: Vec<[u8; 2]>,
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

impl CompiledTeamDefenseStrategyV2 {
    pub fn validate(&self) -> Result<(), DecodeError> {
        for slot in self.domino_rotation {
            if slot > 4 {
                return Err(DecodeError::InvalidFieldValue {
                    field: "CompiledTeamDefenseStrategyV2.domino_rotation",
                });
            }
        }
        // The domino rotation must be a permutation of the defensive slots,
        // otherwise the matchup map would lose or duplicate an attacker.
        let mut seen = [false; 5];
        for slot in self.domino_rotation {
            if seen[usize::from(slot)] {
                return Err(DecodeError::InvalidFieldValue {
                    field: "CompiledTeamDefenseStrategyV2.domino_rotation_permutation",
                });
            }
            seen[usize::from(slot)] = true;
        }
        if self.closing_lineup_ranks.is_some_and(|ranks| {
            ranks.iter().any(|&rank| rank >= 15)
                || (0..5).any(|i| (i + 1..5).any(|j| ranks[i] == ranks[j]))
        }) {
            return Err(DecodeError::InvalidFieldValue {
                field: "CompiledTeamDefenseStrategyV2.closing_lineup_ranks",
            });
        }
        if self.stagger_groups.len() > 5
            || self
                .stagger_groups
                .iter()
                .any(|group| group[0] >= 15 || group[1] >= 15 || group[0] == group[1])
        {
            return Err(DecodeError::InvalidFieldValue {
                field: "CompiledTeamDefenseStrategyV2.stagger_groups",
            });
        }
        self.validate_platoons()?;
        if self.opponent_adjustments.len() > 8 {
            return Err(DecodeError::InvalidFieldValue {
                field: "CompiledTeamDefenseStrategyV2.opponent_adjustments",
            });
        }
        for adjustment in &self.opponent_adjustments {
            if !adjustment.strength.is_finite() || !(0.0..=1.0).contains(&adjustment.strength) {
                return Err(DecodeError::InvalidFieldValue {
                    field: "CompiledOpponentAdjustmentV2.strength",
                });
            }
        }
        let constraints = &self.lineup_constraints;
        if constraints.min_primary_creators > 5
            || constraints.min_spacers > 5
            || constraints.min_point_of_attack > 5
            || constraints.min_rim_protectors > 5
        {
            return Err(DecodeError::InvalidFieldValue {
                field: "CompiledLineupConstraintsV2.minimums",
            });
        }
        Ok(())
    }

    /// Platoon pairs: bounded, valid roster ranks, never self-paired, and a
    /// player may sit in at most one pair so two pairs cannot fight over him.
    fn validate_platoons(&self) -> Result<(), DecodeError> {
        const FIELD: &str = "CompiledTeamDefenseStrategyV2.possession_platoons";
        if self.possession_platoons.len() > 5 {
            return Err(DecodeError::InvalidFieldValue { field: FIELD });
        }
        let mut paired = [false; 15];
        for pair in &self.possession_platoons {
            if pair[0] == pair[1] {
                return Err(DecodeError::InvalidFieldValue { field: FIELD });
            }
            for &rank in pair.iter() {
                if usize::from(rank) >= 15 || paired[usize::from(rank)] {
                    return Err(DecodeError::InvalidFieldValue { field: FIELD });
                }
                paired[usize::from(rank)] = true;
            }
        }
        Ok(())
    }
}

/// The V2 defense-strategy extension carried in the init-spec suffix.
///
/// The per-team strategies live here rather than in `TeamTacticsConfig` so
/// that the frozen V1/V2 init-spec bytes stay unchanged.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CompiledDefenseStrategyV2 {
    /// Index 0 is Home, index 1 is Away.
    pub teams: [Option<CompiledTeamDefenseStrategyV2>; 2],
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

impl CompiledDefenseStrategyV2 {
    pub fn validate(&self) -> Result<(), DecodeError> {
        for team in self.teams.iter().flatten() {
            team.validate()?;
        }
        Ok(())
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

impl CompiledPlaybookGraphV2 {
    pub fn validate(&self) -> Result<(), DecodeError> {
        if self.nodes.is_empty() || self.nodes.len() > 12 {
            return Err(DecodeError::InvalidFieldValue {
                field: "CompiledPlaybookGraphV2.nodes",
            });
        }
        if self.edges.len() > 32 {
            return Err(DecodeError::InvalidFieldValue {
                field: "CompiledPlaybookGraphV2.edges",
            });
        }
        let mut node_present = [false; 12];
        for node in &self.nodes {
            let id = usize::from(node.node_id);
            if id >= node_present.len() || node_present[id] || node.max_duration_ds == 0 {
                return Err(DecodeError::InvalidFieldValue {
                    field: "CompiledPlayNodeV2.id_or_duration",
                });
            }
            node_present[id] = true;
            let screen_count = node
                .actions
                .iter()
                .filter(|action| {
                    matches!(
                        action.action_kind,
                        PlayActionKindV2::SetScreen
                            | PlayActionKindV2::GhostScreen
                            | PlayActionKindV2::GortatSeal
                    )
                })
                .count();
            if screen_count > 4 {
                return Err(DecodeError::InvalidFieldValue {
                    field: "CompiledPlayNodeV2.concurrent_screens",
                });
            }
            for action in &node.actions {
                if action.anchor_kind > 7
                    || action.side_tag > 2
                    || action.target_role > 4
                    || !action.dx_m.is_finite()
                    || !action.dy_m.is_finite()
                    || !action.tempo.is_finite()
                    || !(0.0..=1.2).contains(&action.tempo)
                    || !action.screen_angle_rad.is_finite()
                    || !(-core::f64::consts::PI..=core::f64::consts::PI)
                        .contains(&action.screen_angle_rad)
                    || (action.action_kind == PlayActionKindV2::OffballCut
                        && !(1..=5).contains(&action.cut_kind))
                    || (action.action_kind != PlayActionKindV2::OffballCut && action.cut_kind != 0)
                {
                    return Err(DecodeError::InvalidFieldValue {
                        field: "CompiledActionV2.parameters",
                    });
                }
            }
            if node
                .fallback_node
                .is_some_and(|target| usize::from(target) >= 12)
            {
                return Err(DecodeError::InvalidFieldValue {
                    field: "CompiledPlayNodeV2.fallback_node",
                });
            }
        }
        if usize::from(self.initial_node) >= node_present.len()
            || !node_present[usize::from(self.initial_node)]
        {
            return Err(DecodeError::InvalidFieldValue {
                field: "CompiledPlaybookGraphV2.initial_node",
            });
        }

        let mut adjacency = [[false; 12]; 12];
        let mut priorities = [[false; 256]; 12];
        for edge in &self.edges {
            let from = usize::from(edge.from_node);
            let to = usize::from(edge.to_node);
            if from >= 12
                || to >= 12
                || !node_present[from]
                || !node_present[to]
                || from == to
                || priorities[from][usize::from(edge.priority)]
            {
                return Err(DecodeError::InvalidFieldValue {
                    field: "CompiledPlayEdgeV2.endpoints_or_priority",
                });
            }
            priorities[from][usize::from(edge.priority)] = true;
            adjacency[from][to] = true;
            match edge.condition {
                PlayEdgeConditionV2::AfterDs { ds: 0 } => {
                    return Err(DecodeError::InvalidFieldValue {
                        field: "PlayEdgeConditionV2.after_ds",
                    });
                }
                PlayEdgeConditionV2::PassCompletedToRole { role } if role > 4 => {
                    return Err(DecodeError::InvalidFieldValue {
                        field: "PlayEdgeConditionV2.role",
                    });
                }
                PlayEdgeConditionV2::TargetAdvantage {
                    role,
                    min_separation_m,
                } if role > 4 || !min_separation_m.is_finite() || min_separation_m < 0.0 => {
                    return Err(DecodeError::InvalidFieldValue {
                        field: "PlayEdgeConditionV2.target_advantage",
                    });
                }
                PlayEdgeConditionV2::DefenderOverplaysScreen {
                    side_tag,
                    min_cosine,
                } if side_tag > 2
                    || !min_cosine.is_finite()
                    || !(-1.0..=1.0).contains(&min_cosine) =>
                {
                    return Err(DecodeError::InvalidFieldValue {
                        field: "PlayEdgeConditionV2.overplay",
                    });
                }
                _ => {}
            }
        }
        for node in &self.nodes {
            if let Some(target) = node.fallback_node {
                let from = usize::from(node.node_id);
                let target = usize::from(target);
                if target >= node_present.len() || !node_present[target] || target == from {
                    return Err(DecodeError::InvalidFieldValue {
                        field: "CompiledPlayNodeV2.fallback_target",
                    });
                }
                adjacency[from][target] = true;
            }
        }

        // The graph is a DAG and every node is reachable from the declared entry.
        let mut indegree = [0u8; 12];
        let mut reachable = [false; 12];
        for from in 0..12 {
            for to in 0..12 {
                if adjacency[from][to] {
                    indegree[to] = indegree[to].saturating_add(1);
                }
            }
        }
        let mut queue = [0u8; 12];
        let mut head = 0usize;
        let mut tail = 0usize;
        for (id, present) in node_present.iter().enumerate() {
            if *present && indegree[id] == 0 {
                queue[tail] = id as u8;
                tail += 1;
            }
        }
        let mut topo_count = 0usize;
        while head < tail {
            let from = usize::from(queue[head]);
            head += 1;
            topo_count += 1;
            for to in 0..12 {
                if adjacency[from][to] {
                    indegree[to] -= 1;
                    if indegree[to] == 0 {
                        queue[tail] = to as u8;
                        tail += 1;
                    }
                }
            }
        }
        if topo_count != self.nodes.len() {
            return Err(DecodeError::InvalidFieldValue {
                field: "CompiledPlaybookGraphV2.cycle",
            });
        }
        let mut queue = [self.initial_node; 12];
        let mut head = 0usize;
        let mut tail = 1usize;
        reachable[usize::from(self.initial_node)] = true;
        while head < tail {
            let from = usize::from(queue[head]);
            head += 1;
            for to in 0..12 {
                if adjacency[from][to] && !reachable[to] {
                    reachable[to] = true;
                    queue[tail] = to as u8;
                    tail += 1;
                }
            }
        }
        if node_present
            .iter()
            .enumerate()
            .any(|(id, present)| *present && !reachable[id])
        {
            return Err(DecodeError::InvalidFieldValue {
                field: "CompiledPlaybookGraphV2.unreachable_node",
            });
        }
        Ok(())
    }
}

#[repr(u8)]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum PredicateExpr {
    All(Vec<PredicateExpr>) = 0,
    Any(Vec<PredicateExpr>) = 1,
    Not(Box<PredicateExpr>) = 2,
    Cmp {
        subject: u8,
        metric_key: u16,
        op: u8,
        val: f64,
    } = 3,
}

pub type RoleDefExpr = PredicateExpr;

impl PredicateExpr {
    pub fn depth(&self) -> usize {
        match self {
            Self::All(v) | Self::Any(v) => 1 + v.iter().map(|c| c.depth()).max().unwrap_or(0),
            Self::Not(inner) => 1 + inner.depth(),
            Self::Cmp { .. } => 1,
        }
    }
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CompiledPnrRule {
    pub rule_id: PnrRuleId,
    pub predicates: Vec<PredicateExpr>,
    pub coverage: PnrCoverageKind,
    pub on_ball_action: u8,
    pub help_rule: u8,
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CompiledAdaptationTrigger {
    pub watch_coverage: PnrCoverageKind,
    pub min_possessions: u16,
    pub prior_weight: f64,
    pub prior_ppp: f64,
    pub escalate_ppp_threshold: f64,
    pub deescalate_ppp_threshold: f64,
    pub revert_if_escalated_ppp_exceeds: f64,
    pub revert_min_possessions: u16,
    pub deescalate_min_possessions: u16,
    pub threat_absent_three_point_lt: u8,
    pub cooldown_possessions: u8,
    pub escalate_to_coverage: PnrCoverageKind,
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CompiledDefenseGameplan {
    pub gameplan_id: GameplanId,
    pub base_scheme: u8,
    pub switch_max_height_diff_cm: f64,
    pub help_shrink_level: u8,
    pub role_defs: Vec<(String, RoleDefExpr)>,
    pub protect_roles: Vec<String>,
    pub hide_on_weakest_shooter: bool,
    pub pre_switch_enabled: bool,
    pub pre_switch_trigger_radius_m: f64,
    pub scram_switch_enabled: bool,
    pub peel_switch_enabled: bool,
    pub pnr_rules: Vec<CompiledPnrRule>,
    pub adaptation_triggers: Vec<CompiledAdaptationTrigger>,
}

/// 返回 HPS1 防守规则字典中某个比赛计划的首项编号。
pub fn pnr_rule_dict_offset(plans: &[CompiledDefenseGameplan], plan_index: usize) -> usize {
    plans[..plan_index]
        .iter()
        .map(|plan| plan.pnr_rules.len())
        .sum()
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BadgeDef {
    pub badge_id: String,
    pub hook: u8,
    pub op: u8,
    pub value: f64,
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PhysicalProfile {
    pub height_cm: f64,
    pub wingspan_cm: f64,
    pub standing_reach_cm: f64,
    pub weight_kg: f64,
    pub age: u8,
    pub dominant_hand: u8,
    pub display_position: u8,
}

impl PhysicalProfile {
    pub fn collision_radius_m(&self) -> f64 {
        (0.24 + (self.weight_kg - 75.0) * 0.0014).clamp(0.22, 0.42)
    }

    pub fn screen_half_width_m(&self) -> f64 {
        self.collision_radius_m()
            .max((0.10 + 0.0016 * self.weight_kg).clamp(0.24, 0.42))
    }

    pub fn shot_release_base_z_m(&self) -> f64 {
        (self.standing_reach_cm * 0.01 - 0.12).max(self.height_cm * 0.01)
    }

    pub fn reach_radius_m(&self) -> f64 {
        (self.wingspan_cm * 0.5 / 100.0).clamp(0.85, 1.35)
    }

    pub fn max_reach_z_m(&self) -> f64 {
        (self.standing_reach_cm / 100.0 + 0.72).clamp(2.6, 3.85)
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PlayerTendencies {
    pub zone_weights: [f64; 5],
    pub drive_vs_pullup: f64,
    pub pass_vs_shoot: f64,
    pub pnr_roll_vs_pop: f64,
    pub crash_orb: f64,
    pub gamble_steal: f64,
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PlayerFunctionalProfile {
    pub scores: [f64; 9],
    pub guard_tiers: [bool; 5],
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

macro_rules! define_attributes {
    ($($variant:ident = $index:literal => $name:literal),+ $(,)?) => {
        /// 球员属性在 V1 字节数组中的固定顺序。
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        #[repr(u8)]
        pub enum AttrIdx {
            $($variant = $index),+
        }

        impl AttrIdx {
            pub const ALL: [Self; 38] = [$(Self::$variant),+];
            pub const FIRST_METRIC_KEY: u16 = 7;
            pub const LAST_METRIC_KEY: u16 = Self::FIRST_METRIC_KEY + Self::ALL.len() as u16 - 1;

            pub const fn name(self) -> &'static str {
                match self { $(Self::$variant => $name),+ }
            }

            pub fn from_name(name: &str) -> Option<Self> {
                match name { $($name => Some(Self::$variant),)+ _ => None }
            }

            pub const fn metric_key(self) -> u16 {
                Self::FIRST_METRIC_KEY + self as u16
            }

            pub fn from_metric_key(key: u16) -> Option<Self> {
                let index = key.checked_sub(Self::FIRST_METRIC_KEY)?;
                Self::ALL.get(index as usize).copied()
            }
        }
    };
}

define_attributes! {
    Layup = 0 => "layup",
    Dunk = 1 => "dunk",
    CloseTouch = 2 => "close_touch",
    PostControl = 3 => "post_control",
    DrawFoul = 4 => "draw_foul",
    HandsCatch = 5 => "hands_catch",
    MidRange = 6 => "mid_range",
    ThreePoint = 7 => "three_point",
    FreeThrow = 8 => "free_throw",
    CatchAndShoot = 9 => "catch_and_shoot",
    OffDribbleShot = 10 => "off_dribble_shot",
    ContestedShot = 11 => "contested_shot",
    ShotRange = 12 => "shot_range",
    ShotSelectionIq = 13 => "shot_selection_iq",
    BallHandle = 14 => "ball_handle",
    PassAccuracy = 15 => "pass_accuracy",
    PassVision = 16 => "pass_vision",
    OffBallMovement = 17 => "off_ball_movement",
    ScreenSetting = 18 => "screen_setting",
    PerimeterDefense = 19 => "perimeter_defense",
    InteriorDefense = 20 => "interior_defense",
    Block = 21 => "block",
    Steal = 22 => "steal",
    HelpDefenseIq = 23 => "help_defense_iq",
    DefCloseout = 24 => "def_closeout",
    ScreenNavigation = 25 => "screen_navigation",
    OffensiveRebound = 26 => "offensive_rebound",
    DefensiveRebound = 27 => "defensive_rebound",
    BoxOut = 28 => "box_out",
    TopSpeed = 29 => "top_speed",
    Acceleration = 30 => "acceleration",
    LateralAgility = 31 => "lateral_agility",
    Strength = 32 => "strength",
    Vertical = 33 => "vertical",
    StaminaRating = 34 => "stamina_rating",
    Durability = 35 => "durability",
    Hustle = 36 => "hustle",
    ComposureClutch = 37 => "composure_clutch",
}

/// 38 attributes fixed order wrapper (`[u8; 38]` exceeds standard Serde 32-element derive).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct PlayerAttributes38(pub [u8; 38]);

impl core::ops::Index<AttrIdx> for PlayerAttributes38 {
    type Output = u8;

    fn index(&self, attr: AttrIdx) -> &Self::Output {
        &self.0[attr as usize]
    }
}

impl core::ops::IndexMut<AttrIdx> for PlayerAttributes38 {
    fn index_mut(&mut self, attr: AttrIdx) -> &mut Self::Output {
        &mut self.0[attr as usize]
    }
}

impl Default for PlayerAttributes38 {
    fn default() -> Self {
        Self([70; 38])
    }
}

impl serde::Serialize for PlayerAttributes38 {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeTuple;
        let mut tup = serializer.serialize_tuple(38)?;
        for &v in &self.0 {
            tup.serialize_element(&v)?;
        }
        tup.end()
    }
}

impl<'de> serde::Deserialize<'de> for PlayerAttributes38 {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ArrVisitor;
        impl<'de> serde::de::Visitor<'de> for ArrVisitor {
            type Value = PlayerAttributes38;
            fn expecting(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
                write!(f, "38-byte player attribute array")
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                let mut arr = [0u8; 38];
                for (i, slot) in arr.iter_mut().enumerate() {
                    *slot = seq
                        .next_element::<u8>()?
                        .ok_or_else(|| serde::de::Error::invalid_length(i, &self))?;
                }
                Ok(PlayerAttributes38(arr))
            }
        }
        deserializer.deserialize_tuple(38, ArrVisitor)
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CompiledPlayerSnapshot {
    pub player_id: String,
    pub display_name: String,
    pub jersey_number_code: u8,
    pub physical: PhysicalProfile,
    pub attributes: PlayerAttributes38,
    pub tendencies: PlayerTendencies,
    pub functional: PlayerFunctionalProfile,
    pub badge_indices: Vec<u16>,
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CompiledRotationStint {
    pub quarter_mask: u8,
    pub start_game_clock_ds: u16,
    pub end_game_clock_ds: u16,
    pub target_lineup_ranks: [u8; 5],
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct CompiledRotationScript {
    pub stints: Vec<CompiledRotationStint>,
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TeamTacticsConfig {
    pub pace: u8,
    pub transition_push: u8,
    pub default_spacing: u8,
    pub primary_handlers: InlinePlayerList<5>,
    pub play_weights: Vec<(String, f64)>,
    pub orb_crash_count: u8,
    pub defensive_gameplan_id: GameplanId,
    pub sag_off_3pt_threshold: u8,
    pub foul_up_three_policy: FoulUpThreePolicy,
    pub matchup_overrides: Vec<(u8, u8)>,
    pub full_court_press_clutch: bool,
    pub rotation_script: CompiledRotationScript,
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CompiledTeamSnapshot {
    pub team_id: String,
    pub tactics: TeamTacticsConfig,
    pub players: Vec<CompiledPlayerSnapshot>,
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct ConfigHashes {
    pub ruleset_sha256: [u8; 32],
    pub tunables_sha256: [u8; 32],
    pub playbooks_sha256: [u8; 32],
    pub defenses_sha256: [u8; 32],
    pub badges_sha256: [u8; 32],
    pub rosters_sha256: [u8; 32],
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

/// Match initialization spec, revision 2 (current).
///
/// Revision 2 embeds revision 2 [`EngineTunables`], which carries the physics
/// parameter arrays. Reading accepts both revisions via
/// [`MatchInitSpecV2::decode_compat`]; writing always emits revision 2.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MatchInitSpecV2 {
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
    /// Optional V2-only PGB2 suffix. Empty preserves the historical V2 bytes.
    #[serde(default)]
    pub playbook_graphs: Vec<CompiledPlaybookGraphV2>,
    /// Optional V2-only DEF2 suffix carrying the defense strategy extension.
    /// Absent preserves the historical V2 bytes.
    #[serde(default)]
    pub defense_strategy: Option<CompiledDefenseStrategyV2>,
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
        })
    }
}

impl MatchInitSpecV2 {
    /// Decode an init spec of either revision.
    ///
    /// Revision 2 is tried first. A revision 1 payload carries revision 1
    /// tunables (no physics parameter arrays) and a revision 1 schema marker, so
    /// it fails the revision 2 read and falls back to the revision 1 layout. The
    /// result is always revision 2 in memory, with the missing physics arrays
    /// filled with their documented defaults.
    pub fn decode_compat(bytes: &[u8]) -> Result<Self, DecodeError> {
        {
            let mut reader = CanonicalReader::new(bytes);
            if let Ok(spec) = Self::read_canonical_le(&mut reader) {
                if reader.ensure_eof().is_ok() {
                    return Ok(spec);
                }
            }
        }
        let mut reader = CanonicalReader::new(bytes);
        let legacy = MatchInitSpecV1::read_canonical_le(&mut reader)?;
        reader.ensure_eof()?;
        Ok(Self::from_legacy(legacy))
    }

    /// Read an init spec of either revision from a stream.
    ///
    /// Revision 2 is tried first; on failure the cursor is rewound and the
    /// revision 1 layout is used. Used by containers that embed the spec, such
    /// as `ReplayManifest`.
    pub fn read_canonical_le_compat(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let start = reader.position();
        match Self::read_canonical_le(reader) {
            Ok(spec) => Ok(spec),
            Err(current_err) => {
                reader.seek(start);
                let legacy = MatchInitSpecV1::read_canonical_le(reader).map_err(|_| current_err)?;
                Ok(Self::from_legacy(legacy))
            }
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
        }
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
}
