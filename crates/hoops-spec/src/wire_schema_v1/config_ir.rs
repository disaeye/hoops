//! Canonical wire codecs for compiled configuration types (`PSM`), plus pre-V2
//! Match initialization payload and tactical configuration codecs.
//! Domain configuration structs and methods live in `crate::config_ir`.

use crate::canonical_le_bytes::{
    validate_id_string, CanonicalLeBytes, CanonicalReader, DecodeError,
};
use crate::wire_schema_v1::commands::InlinePlayerList;
use crate::wire_schema_v1::commands::{GameplanId, PnrRuleId};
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
        read_predicate(reader, 1)
    }
}

fn read_predicate(
    reader: &mut CanonicalReader<'_>,
    depth: usize,
) -> Result<PredicateExpr, DecodeError> {
    use PredicateExpr::*;
    if depth > PredicateExpr::MAX_DEPTH {
        return Err(DecodeError::InvalidFieldValue {
            field: "PredicateExpr.depth",
        });
    }
    match reader.read_u8()? {
        tag @ (0 | 1) => {
            let len = u32::read_canonical_le(reader)? as usize;
            if len > reader.remaining() {
                return Err(DecodeError::UnexpectedEof {
                    offset: reader.position(),
                });
            }
            let mut items = Vec::with_capacity(len.min(4096));
            for _ in 0..len {
                items.push(read_predicate(reader, depth + 1)?);
            }
            Ok(if tag == 0 { All(items) } else { Any(items) })
        }
        2 => Ok(Not(Box::new(read_predicate(reader, depth + 1)?))),
        3 => {
            let subject = u8::read_canonical_le(reader)?;
            let metric_key = u16::read_canonical_le(reader)?;
            let op = u8::read_canonical_le(reader)?;
            let val = f64::read_canonical_le(reader)?;
            if subject > 4 || op > 3 {
                return Err(DecodeError::InvalidFieldValue {
                    field: "PredicateExpr.comparison",
                });
            }
            Ok(Cmp {
                subject,
                metric_key,
                op,
                val,
            })
        }
        v => Err(DecodeError::InvalidEnumValue {
            field: "PredicateExpr",
            value: v as u32,
        }),
    }
}

fn read_offball_screen_rules(
    reader: &mut CanonicalReader<'_>,
) -> Result<Vec<CompiledOffBallScreenRule>, DecodeError> {
    let len = u32::read_canonical_le(reader)? as usize;
    if len > CompiledDefenseGameplan::MAX_OFFBALL_SCREEN_RULES {
        return Err(DecodeError::InvalidFieldValue {
            field: "CompiledDefenseGameplan.offball_screen_rules",
        });
    }
    (0..len)
        .map(|_| CompiledOffBallScreenRule::read_canonical_le(reader))
        .collect()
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
        self.offball_screen_rules.write_canonical_le(out);
        self.adaptation_triggers.write_canonical_le(out);
        self.domino_rotation.write_canonical_le(out);
        self.opponent_adjustments.write_canonical_le(out);
        self.lineup_constraints.write_canonical_le(out);
        self.closing_lineup_ranks.write_canonical_le(out);
        self.stagger_groups.write_canonical_le(out);
        self.sideline_trap_enabled.write_canonical_le(out);
        self.possession_platoons.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let plan = Self {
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
            offball_screen_rules: read_offball_screen_rules(reader)?,
            adaptation_triggers: Vec::<CompiledAdaptationTrigger>::read_canonical_le(reader)?,
            domino_rotation: <[u8; 5]>::read_canonical_le(reader)?,
            opponent_adjustments: Vec::<CompiledOpponentAdjustmentV2>::read_canonical_le(reader)?,
            lineup_constraints: Option::<CompiledLineupConstraintsV2>::read_canonical_le(reader)?,
            closing_lineup_ranks: Option::<[u8; 5]>::read_canonical_le(reader)?,
            stagger_groups: Vec::<[u8; 2]>::read_canonical_le(reader)?,
            sideline_trap_enabled: bool::read_canonical_le(reader)?,
            possession_platoons: Vec::<[u8; 2]>::read_canonical_le(reader)?,
        };
        plan.validate()?;
        Ok(plan)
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
        self.orb_crash_count.write_canonical_le(out);
        self.sag_off_3pt_threshold.write_canonical_le(out);
        self.foul_up_three_policy.write_canonical_le(out);
        self.matchup_overrides.write_canonical_le(out);
        self.full_court_press_clutch.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            pace: u8::read_canonical_le(reader)?,
            transition_push: u8::read_canonical_le(reader)?,
            default_spacing: u8::read_canonical_le(reader)?,
            primary_handlers: InlinePlayerList::<5>::read_canonical_le(reader)?,
            orb_crash_count: u8::read_canonical_le(reader)?,
            sag_off_3pt_threshold: u8::read_canonical_le(reader)?,
            foul_up_three_policy: FoulUpThreePolicy::read_canonical_le(reader)?,
            matchup_overrides: Vec::<(u8, u8)>::read_canonical_le(reader)?,
            full_court_press_clutch: bool::read_canonical_le(reader)?,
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

const SHOT_KINEMATICS_EXTENSION_MAGIC: u32 = u32::from_le_bytes(*b"SKC1");
pub const SHOT_KINEMATICS_EXTENSION_VERSION: u16 = 1;

impl CanonicalLeBytes for ShotKinematicsConfigV1 {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.prep_brake_decel_m_s2.write_canonical_le(out);
        self.prep_yaw_rate_rad_s.write_canonical_le(out);
        self.balanced_speed_threshold_m_s.write_canonical_le(out);
        self.speed_imbalance_logit_slope.write_canonical_le(out);
        self.aligned_yaw_threshold_rad.write_canonical_le(out);
        self.yaw_imbalance_logit_slope.write_canonical_le(out);
        self.max_imbalance_logit_pen.write_canonical_le(out);
        self.catch_and_shoot_imbalance_scale.write_canonical_le(out);
        self.floater_imbalance_scale.write_canonical_le(out);
    }

    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            prep_brake_decel_m_s2: f64::read_canonical_le(reader)?,
            prep_yaw_rate_rad_s: f64::read_canonical_le(reader)?,
            balanced_speed_threshold_m_s: f64::read_canonical_le(reader)?,
            speed_imbalance_logit_slope: f64::read_canonical_le(reader)?,
            aligned_yaw_threshold_rad: f64::read_canonical_le(reader)?,
            yaw_imbalance_logit_slope: f64::read_canonical_le(reader)?,
            max_imbalance_logit_pen: f64::read_canonical_le(reader)?,
            catch_and_shoot_imbalance_scale: f64::read_canonical_le(reader)?,
            floater_imbalance_scale: f64::read_canonical_le(reader)?,
        })
    }
}

/// Canonical wire bytes for the optional `SKC1` suffix; empty when absent so
/// historical V2 init specs and config hashes keep zero drift.
pub fn shot_kinematics_extension_bytes(cfg: Option<&ShotKinematicsConfigV1>) -> Vec<u8> {
    let mut out = Vec::new();
    write_shot_kinematics_extension(&mut out, cfg);
    out
}

fn write_shot_kinematics_extension(out: &mut Vec<u8>, cfg: Option<&ShotKinematicsConfigV1>) {
    let Some(cfg) = cfg else {
        return;
    };
    SHOT_KINEMATICS_EXTENSION_MAGIC.write_canonical_le(out);
    SHOT_KINEMATICS_EXTENSION_VERSION.write_canonical_le(out);
    cfg.write_canonical_le(out);
}

fn read_shot_kinematics_extension(
    reader: &mut CanonicalReader<'_>,
) -> Result<Option<ShotKinematicsConfigV1>, DecodeError> {
    // E-1: MatchInitSpecV2 can be embedded inside ReplayManifest before
    // applied_commands and verification. Return Ok(None) when fewer than 4
    // bytes remain or the next 4 bytes are not SKC1; outer ensure_eof()
    // still rejects trailing garbage on standalone MatchInitSpecV2 streams.
    if reader.remaining() < 4 {
        return Ok(None);
    }
    let start = reader.position();
    let magic = u32::read_canonical_le(reader)?;
    if magic != SHOT_KINEMATICS_EXTENSION_MAGIC {
        reader.seek(start);
        return Ok(None);
    }
    let version = u16::read_canonical_le(reader)?;
    if version != SHOT_KINEMATICS_EXTENSION_VERSION {
        return Err(DecodeError::UnsupportedVersion { version });
    }
    let cfg = ShotKinematicsConfigV1::read_canonical_le(reader)?;
    cfg.validate()?;
    Ok(Some(cfg))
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
        self.defenses.write_canonical_le(out);
        self.badges.write_canonical_le(out);
        self.home_team.write_canonical_le(out);
        self.away_team.write_canonical_le(out);
        self.state_hash_mode.write_canonical_le(out);
        out.extend_from_slice(
            &crate::wire_schema_v1::tactical::tactical_catalog_extension_bytes(
                self.tactical_catalog.as_ref(),
            ),
        );
        write_shot_kinematics_extension(out, self.shot_kinematics.as_ref());
    }

    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let schema_version = u16::read_canonical_le(reader)?;
        if schema_version != MATCH_INIT_SCHEMA_VERSION {
            return Err(DecodeError::UnsupportedVersion {
                version: schema_version,
            });
        }
        let spec = Self {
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
            defenses: Vec::<CompiledDefenseGameplan>::read_canonical_le(reader)?,
            badges: Vec::<BadgeDef>::read_canonical_le(reader)?,
            home_team: CompiledTeamSnapshot::read_canonical_le(reader)?,
            away_team: CompiledTeamSnapshot::read_canonical_le(reader)?,
            state_hash_mode: StateHashMode::read_canonical_le(reader)?,
            tactical_catalog: crate::wire_schema_v1::tactical::read_tactical_catalog_extension(
                reader,
            )?,
            shot_kinematics: read_shot_kinematics_extension(reader)?,
        };
        if spec.tactical_catalog.as_ref().is_some_and(|catalog| {
            catalog.team_gameplans.iter().any(|plan| {
                usize::from(plan.defense_gameplan_id) >= spec.defenses.len()
                    || plan
                        .defense_situational_overrides
                        .iter()
                        .any(|o| usize::from(o.defense_gameplan_id) >= spec.defenses.len())
            })
        }) {
            return Err(DecodeError::InvalidFieldValue {
                field: "CompiledTeamGameplan.defense_gameplan_id",
            });
        }
        Ok(spec)
    }
}

#[cfg(test)]
mod shot_kinematics_extension_tests {
    use super::*;

    #[test]
    fn predicate_wire_depth_matches_the_compiler_limit() {
        // The list and unary cases both count towards the same nesting budget.
        let leaf = PredicateExpr::Cmp {
            subject: 4,
            metric_key: 55,
            op: 2,
            val: 80.0,
        };
        let valid = PredicateExpr::All(vec![PredicateExpr::Any(vec![PredicateExpr::Not(
            Box::new(leaf),
        )])]);
        assert_eq!(valid.depth(), PredicateExpr::MAX_DEPTH);
        assert_eq!(
            PredicateExpr::from_canonical_le_bytes(&valid.to_canonical_le_bytes()),
            Ok(valid.clone())
        );
        for invalid in [
            PredicateExpr::Not(Box::new(valid.clone())),
            PredicateExpr::All(vec![valid]),
        ] {
            assert_eq!(
                PredicateExpr::from_canonical_le_bytes(&invalid.to_canonical_le_bytes()),
                Err(DecodeError::InvalidFieldValue {
                    field: "PredicateExpr.depth"
                })
            );
        }
    }

    #[test]
    fn absent_shot_kinematics_emits_zero_bytes() {
        assert!(shot_kinematics_extension_bytes(None).is_empty());
        let mut reader = CanonicalReader::new(&[]);
        assert_eq!(read_shot_kinematics_extension(&mut reader), Ok(None));
    }

    #[test]
    fn skc1_round_trip_and_validation() {
        let cfg = ShotKinematicsConfigV1::default();
        let bytes = shot_kinematics_extension_bytes(Some(&cfg));
        assert_eq!(&bytes[..4], b"SKC1");
        let mut reader = CanonicalReader::new(&bytes);
        assert_eq!(read_shot_kinematics_extension(&mut reader), Ok(Some(cfg)));
        reader.ensure_eof().unwrap();

        // Unsupported version rejected
        let mut bad_ver = Vec::new();
        SHOT_KINEMATICS_EXTENSION_MAGIC.write_canonical_le(&mut bad_ver);
        2u16.write_canonical_le(&mut bad_ver);
        let mut reader = CanonicalReader::new(&bad_ver);
        assert_eq!(
            read_shot_kinematics_extension(&mut reader),
            Err(DecodeError::UnsupportedVersion { version: 2 })
        );

        // Out-of-range field rejected
        let bad_cfg = ShotKinematicsConfigV1 {
            prep_brake_decel_m_s2: 0.0,
            ..Default::default()
        };
        let bad_bytes = shot_kinematics_extension_bytes(Some(&bad_cfg));
        let mut reader = CanonicalReader::new(&bad_bytes);
        assert_eq!(
            read_shot_kinematics_extension(&mut reader),
            Err(DecodeError::InvalidFieldValue {
                field: "ShotKinematicsConfigV1.prep_brake_decel_m_s2",
            })
        );

        // E-1: non-SKC1 bytes (e.g. ReplayManifest applied_commands len) leave cursor untouched
        let following = [0u8, 0, 0, 0, 0];
        let mut reader = CanonicalReader::new(&following);
        assert_eq!(read_shot_kinematics_extension(&mut reader), Ok(None));
        assert_eq!(reader.position(), 0);
    }
}
