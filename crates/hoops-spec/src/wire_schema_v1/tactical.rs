//! Canonical codecs for the declarative tactical catalog TCT1 extension.
use crate::canonical_le_bytes::{CanonicalLeBytes, CanonicalReader, DecodeError};
use crate::config_ir::{
    CompiledOffBallScreenRule, CompiledRotationScript, OffBallScreenCoverage, PredicateExpr,
};
use crate::tactical_ir::*;

pub const TACTICAL_CATALOG_EXTENSION_MAGIC: u32 = u32::from_le_bytes(*b"TCT1");
pub const TACTICAL_CATALOG_EXTENSION_VERSION: u16 = 1;

fn enum_error(field: &'static str, value: u8) -> DecodeError {
    DecodeError::InvalidEnumValue {
        field,
        value: value as u32,
    }
}

macro_rules! enum_codec {
    ($ty:ty, $field:literal, { $($n:literal => $v:path),+ $(,)? }) => {
        impl CanonicalLeBytes for $ty {
            fn write_canonical_le(&self, out: &mut Vec<u8>) {
                let value: u8 = match self { $( $v => $n, )+ };
                value.write_canonical_le(out);
            }
            fn read_canonical_le(r: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
                match u8::read_canonical_le(r)? { $( $n => Ok($v), )+ value => Err(enum_error($field, value)) }
            }
        }
    };
}

enum_codec!(SidePolicy, "SidePolicy", { 0 => SidePolicy::Strong, 1 => SidePolicy::Weak, 2 => SidePolicy::Mirror, 3 => SidePolicy::Center });
enum_codec!(ScreenDirection, "ScreenDirection", { 0 => ScreenDirection::TowardMiddle, 1 => ScreenDirection::TowardBaseline, 2 => ScreenDirection::Rejectable });
enum_codec!(OffBallScreenStyle, "OffBallScreenStyle", { 0 => OffBallScreenStyle::PinDown, 1 => OffBallScreenStyle::Flare, 2 => OffBallScreenStyle::BackScreen, 3 => OffBallScreenStyle::CrossScreen });
enum_codec!(GameSituation, "GameSituation", { 0 => GameSituation::RegularHalfcourt, 1 => GameSituation::EarlyTransition, 2 => GameSituation::Ato, 3 => GameSituation::Blob, 4 => GameSituation::Slob, 5 => GameSituation::Clutch, 6 => GameSituation::VsZone, 7 => GameSituation::VsFullCourtPress });

enum_codec!(OffBallScreenCoverage, "OffBallScreenCoverage", {
    0 => OffBallScreenCoverage::ChaseOver,
    1 => OffBallScreenCoverage::GoUnder,
    2 => OffBallScreenCoverage::TopLock,
    3 => OffBallScreenCoverage::Switch,
});

impl CanonicalLeBytes for CompiledOffBallScreenRule {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.style.write_canonical_le(out);
        self.predicates.write_canonical_le(out);
        self.coverage.write_canonical_le(out);
    }

    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            style: Option::<OffBallScreenStyle>::read_canonical_le(reader)?,
            predicates: Vec::<PredicateExpr>::read_canonical_le(reader)?,
            coverage: OffBallScreenCoverage::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for OffensiveUtilityBias {
    fn write_canonical_le(&self, o: &mut Vec<u8>) {
        self.pullup_3_bias.write_canonical_le(o);
        self.downhill_drive_bias.write_canonical_le(o);
        self.short_roll_pass_bias.write_canonical_le(o);
        self.pop_out_bias.write_canonical_le(o);
        self.post_punish_bias.write_canonical_le(o);
        self.weakside_cut_bias.write_canonical_le(o);
        self.swing_reset_bias.write_canonical_le(o);
    }
    fn read_canonical_le(r: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            pullup_3_bias: f32::read_canonical_le(r)?,
            downhill_drive_bias: f32::read_canonical_le(r)?,
            short_roll_pass_bias: f32::read_canonical_le(r)?,
            pop_out_bias: f32::read_canonical_le(r)?,
            post_punish_bias: f32::read_canonical_le(r)?,
            weakside_cut_bias: f32::read_canonical_le(r)?,
            swing_reset_bias: f32::read_canonical_le(r)?,
        })
    }
}

impl CanonicalLeBytes for CompiledSpacingAnchor {
    fn write_canonical_le(&self, o: &mut Vec<u8>) {
        self.dist_rim_m.write_canonical_le(o);
        self.angle_rad.write_canonical_le(o);
        self.side_policy.write_canonical_le(o);
        self.float_radius_m.write_canonical_le(o);
        self.role_id.write_canonical_le(o);
    }
    fn read_canonical_le(r: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            dist_rim_m: f32::read_canonical_le(r)?,
            angle_rad: f32::read_canonical_le(r)?,
            side_policy: SidePolicy::read_canonical_le(r)?,
            float_radius_m: f32::read_canonical_le(r)?,
            role_id: u16::read_canonical_le(r)?,
        })
    }
}
impl CanonicalLeBytes for CompiledSpacingTopology {
    fn write_canonical_le(&self, o: &mut Vec<u8>) {
        self.topology_id.write_canonical_le(o);
        self.anchors.write_canonical_le(o);
        self.drift_gain.write_canonical_le(o);
        self.lift_gain.write_canonical_le(o);
        self.fill_behind_gain.write_canonical_le(o);
    }
    fn read_canonical_le(r: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            topology_id: u16::read_canonical_le(r)?,
            anchors: <[CompiledSpacingAnchor; 5]>::read_canonical_le(r)?,
            drift_gain: f32::read_canonical_le(r)?,
            lift_gain: f32::read_canonical_le(r)?,
            fill_behind_gain: f32::read_canonical_le(r)?,
        })
    }
}
impl CanonicalLeBytes for CompiledCoopPrimitive {
    fn write_canonical_le(&self, o: &mut Vec<u8>) {
        match self {
            Self::BallScreen {
                handler_role,
                screener_role,
                side,
                roll_bias,
                pop_bias,
                angle_bias_rad,
            } => {
                0u8.write_canonical_le(o);
                handler_role.write_canonical_le(o);
                screener_role.write_canonical_le(o);
                side.write_canonical_le(o);
                roll_bias.write_canonical_le(o);
                pop_bias.write_canonical_le(o);
                angle_bias_rad.write_canonical_le(o);
            }
            Self::Dho {
                handler_role,
                receiver_role,
                fake_keep,
            } => {
                1u8.write_canonical_le(o);
                handler_role.write_canonical_le(o);
                receiver_role.write_canonical_le(o);
                fake_keep.write_canonical_le(o);
            }
            Self::OffBallScreen {
                screener_role,
                beneficiary_role,
                style,
            } => {
                2u8.write_canonical_le(o);
                screener_role.write_canonical_le(o);
                beneficiary_role.write_canonical_le(o);
                style.write_canonical_le(o);
            }
            Self::GhostSlip {
                actor_role,
                beneficiary_role,
                pop_bias,
            } => {
                3u8.write_canonical_le(o);
                actor_role.write_canonical_le(o);
                beneficiary_role.write_canonical_le(o);
                pop_bias.write_canonical_le(o);
            }
            Self::PostSeal {
                actor_role,
                target_role,
            } => {
                4u8.write_canonical_le(o);
                actor_role.write_canonical_le(o);
                target_role.write_canonical_le(o);
            }
            Self::InboundClear {
                inbounder_role,
                primary_receiver_role,
                safety_receiver_role,
            } => {
                5u8.write_canonical_le(o);
                inbounder_role.write_canonical_le(o);
                primary_receiver_role.write_canonical_le(o);
                safety_receiver_role.write_canonical_le(o);
            }
        }
    }
    fn read_canonical_le(r: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        match u8::read_canonical_le(r)? {
            0 => Ok(Self::BallScreen {
                handler_role: u16::read_canonical_le(r)?,
                screener_role: u16::read_canonical_le(r)?,
                side: ScreenDirection::read_canonical_le(r)?,
                roll_bias: f32::read_canonical_le(r)?,
                pop_bias: f32::read_canonical_le(r)?,
                angle_bias_rad: f32::read_canonical_le(r)?,
            }),
            1 => Ok(Self::Dho {
                handler_role: u16::read_canonical_le(r)?,
                receiver_role: u16::read_canonical_le(r)?,
                fake_keep: bool::read_canonical_le(r)?,
            }),
            2 => Ok(Self::OffBallScreen {
                screener_role: u16::read_canonical_le(r)?,
                beneficiary_role: u16::read_canonical_le(r)?,
                style: OffBallScreenStyle::read_canonical_le(r)?,
            }),
            3 => Ok(Self::GhostSlip {
                actor_role: u16::read_canonical_le(r)?,
                beneficiary_role: u16::read_canonical_le(r)?,
                pop_bias: f32::read_canonical_le(r)?,
            }),
            4 => Ok(Self::PostSeal {
                actor_role: u16::read_canonical_le(r)?,
                target_role: u16::read_canonical_le(r)?,
            }),
            5 => Ok(Self::InboundClear {
                inbounder_role: u16::read_canonical_le(r)?,
                primary_receiver_role: u16::read_canonical_le(r)?,
                safety_receiver_role: u16::read_canonical_le(r)?,
            }),
            v => Err(enum_error("CompiledCoopPrimitive", v)),
        }
    }
}
impl CanonicalLeBytes for CompiledStepAdvanceCond {
    fn write_canonical_le(&self, o: &mut Vec<u8>) {
        match self {
            Self::ScreenPlanted { timeout_ds } => {
                0u8.write_canonical_le(o);
                timeout_ds.write_canonical_le(o);
            }
            Self::ScreenContact { timeout_ds } => {
                1u8.write_canonical_le(o);
                timeout_ds.write_canonical_le(o);
            }
            Self::PassCompleted {
                role_id,
                timeout_ds,
            } => {
                2u8.write_canonical_le(o);
                role_id.write_canonical_le(o);
                timeout_ds.write_canonical_le(o);
            }
            Self::DhoHandoff { timeout_ds } => {
                3u8.write_canonical_le(o);
                timeout_ds.write_canonical_le(o);
            }
            Self::TimeoutDs { ds } => {
                4u8.write_canonical_le(o);
                ds.write_canonical_le(o);
            }
            Self::AdvantageCreated { timeout_ds } => {
                5u8.write_canonical_le(o);
                timeout_ds.write_canonical_le(o);
            }
        }
    }
    fn read_canonical_le(r: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        match u8::read_canonical_le(r)? {
            0 => Ok(Self::ScreenPlanted {
                timeout_ds: u16::read_canonical_le(r)?,
            }),
            1 => Ok(Self::ScreenContact {
                timeout_ds: u16::read_canonical_le(r)?,
            }),
            2 => Ok(Self::PassCompleted {
                role_id: u16::read_canonical_le(r)?,
                timeout_ds: u16::read_canonical_le(r)?,
            }),
            3 => Ok(Self::DhoHandoff {
                timeout_ds: u16::read_canonical_le(r)?,
            }),
            4 => Ok(Self::TimeoutDs {
                ds: u16::read_canonical_le(r)?,
            }),
            5 => Ok(Self::AdvantageCreated {
                timeout_ds: u16::read_canonical_le(r)?,
            }),
            v => Err(enum_error("CompiledStepAdvanceCond", v)),
        }
    }
}

impl CanonicalLeBytes for BranchCondition {
    fn write_canonical_le(&self, o: &mut Vec<u8>) {
        let tag: u8 = match self {
            Self::DefenseSwitch => 0,
            Self::DefenseDrop => 1,
            Self::DefenseBlitz => 2,
            Self::DefenseZone => 3,
            Self::DeniedOrStall => 4,
        };
        tag.write_canonical_le(o);
    }
    fn read_canonical_le(r: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        match u8::read_canonical_le(r)? {
            0 => Ok(Self::DefenseSwitch),
            1 => Ok(Self::DefenseDrop),
            2 => Ok(Self::DefenseBlitz),
            3 => Ok(Self::DefenseZone),
            4 => Ok(Self::DeniedOrStall),
            v => Err(enum_error("BranchCondition", v)),
        }
    }
}
impl CanonicalLeBytes for CompiledActionBranch {
    fn write_canonical_le(&self, o: &mut Vec<u8>) {
        self.when.write_canonical_le(o);
        self.next_step.write_canonical_le(o);
    }
    fn read_canonical_le(r: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            when: BranchCondition::read_canonical_le(r)?,
            next_step: u8::read_canonical_le(r)?,
        })
    }
}
impl CanonicalLeBytes for CompiledActionStep {
    fn write_canonical_le(&self, o: &mut Vec<u8>) {
        self.primitive_count.write_canonical_le(o);
        self.primitives.write_canonical_le(o);
        self.advance_on.write_canonical_le(o);
        self.default_next.write_canonical_le(o);
        self.branch_count.write_canonical_le(o);
        self.branches.write_canonical_le(o);
    }
    fn read_canonical_le(r: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            primitive_count: u8::read_canonical_le(r)?,
            primitives: <[Option<CompiledCoopPrimitive>; MAX_STEP_PRIMITIVES]>::read_canonical_le(r)?,
            advance_on: CompiledStepAdvanceCond::read_canonical_le(r)?,
            default_next: u8::read_canonical_le(r)?,
            branch_count: u8::read_canonical_le(r)?,
            branches: <[Option<CompiledActionBranch>; MAX_STEP_BRANCHES]>::read_canonical_le(r)?,
        })
    }
}
impl CanonicalLeBytes for CompiledActionTrigger {
    fn write_canonical_le(&self, o: &mut Vec<u8>) {
        self.name.write_canonical_le(o);
        self.action_id.write_canonical_le(o);
        self.min_shot_clock_ds.write_canonical_le(o);
        self.step_count.write_canonical_le(o);
        self.steps.write_canonical_le(o);
    }
    fn read_canonical_le(r: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            name: crate::commands::PlayId::read_canonical_le(r)?,
            action_id: u16::read_canonical_le(r)?,
            min_shot_clock_ds: u16::read_canonical_le(r)?,
            step_count: u8::read_canonical_le(r)?,
            steps: <[Option<CompiledActionStep>; MAX_ACTION_STEPS]>::read_canonical_le(r)?,
        })
    }
}
impl CanonicalLeBytes for CompiledOffensiveReadRule {
    fn write_canonical_le(&self, o: &mut Vec<u8>) {
        self.predicates.write_canonical_le(o);
        self.utility_biases.write_canonical_le(o);
        self.chain_action.write_canonical_le(o);
    }
    fn read_canonical_le(r: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            predicates: Vec::<crate::config_ir::PredicateExpr>::read_canonical_le(r)?,
            utility_biases: OffensiveUtilityBias::read_canonical_le(r)?,
            chain_action: Option::<u16>::read_canonical_le(r)?,
        })
    }
}
impl CanonicalLeBytes for CompiledOffensiveReadRuleSet {
    fn write_canonical_le(&self, o: &mut Vec<u8>) {
        self.read_rule_set_id.write_canonical_le(o);
        self.rules.write_canonical_le(o);
    }
    fn read_canonical_le(r: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            read_rule_set_id: u16::read_canonical_le(r)?,
            rules: Vec::<CompiledOffensiveReadRule>::read_canonical_le(r)?,
        })
    }
}
impl CanonicalLeBytes for MatchupHuntSpec {
    fn write_canonical_le(&self, o: &mut Vec<u8>) {
        self.target_opp_predicates.write_canonical_le(o);
        self.prefer_ball_screen_with_hunted_matchup
            .write_canonical_le(o);
    }
    fn read_canonical_le(r: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            target_opp_predicates: Vec::<crate::config_ir::PredicateExpr>::read_canonical_le(r)?,
            prefer_ball_screen_with_hunted_matchup: bool::read_canonical_le(r)?,
        })
    }
}
impl CanonicalLeBytes for CompiledSituationalProfile {
    fn write_canonical_le(&self, o: &mut Vec<u8>) {
        self.situation.write_canonical_le(o);
        self.spacing_id.write_canonical_le(o);
        self.action_weights.write_canonical_le(o);
        self.read_rule_set_id.write_canonical_le(o);
        self.matchup_hunt.write_canonical_le(o);
        self.tempo_profile
            .early_offense_threshold_ds
            .write_canonical_le(o);
        self.tempo_profile
            .crash_offensive_rebounders
            .write_canonical_le(o);
    }
    fn read_canonical_le(r: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            situation: GameSituation::read_canonical_le(r)?,
            spacing_id: u16::read_canonical_le(r)?,
            action_weights: Vec::<(u16, f32)>::read_canonical_le(r)?,
            read_rule_set_id: u16::read_canonical_le(r)?,
            matchup_hunt: Option::<MatchupHuntSpec>::read_canonical_le(r)?,
            tempo_profile: TempoProfile {
                early_offense_threshold_ds: u16::read_canonical_le(r)?,
                crash_offensive_rebounders: u8::read_canonical_le(r)?,
            },
        })
    }
}
impl CanonicalLeBytes for CompiledDefenseSituationalOverride {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.situation.write_canonical_le(out);
        self.defense_gameplan_id.write_canonical_le(out);
        self.opponent_predicates.write_canonical_le(out);
    }

    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            situation: GameSituation::read_canonical_le(reader)?,
            defense_gameplan_id: u16::read_canonical_le(reader)?,
            opponent_predicates: Vec::<PredicateExpr>::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for CompiledTeamGameplan {
    fn write_canonical_le(&self, o: &mut Vec<u8>) {
        self.team_id.write_canonical_le(o);
        self.role_defs.write_canonical_le(o);
        self.situational_profiles.write_canonical_le(o);
        self.defense_gameplan_id.write_canonical_le(o);
        self.defense_situational_overrides.write_canonical_le(o);
        self.rotation_script.write_canonical_le(o);
    }
    fn read_canonical_le(r: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            team_id: u16::read_canonical_le(r)?,
            role_defs: Vec::<(u16, crate::config_ir::PredicateExpr)>::read_canonical_le(r)?,
            situational_profiles: Vec::<CompiledSituationalProfile>::read_canonical_le(r)?,
            defense_gameplan_id: u16::read_canonical_le(r)?,
            defense_situational_overrides:
                Vec::<CompiledDefenseSituationalOverride>::read_canonical_le(r)?,
            rotation_script: CompiledRotationScript::read_canonical_le(r)?,
        })
    }
}
impl CanonicalLeBytes for CompiledTacticalCatalog {
    fn write_canonical_le(&self, o: &mut Vec<u8>) {
        self.spacings.write_canonical_le(o);
        self.actions.write_canonical_le(o);
        self.read_rule_sets.write_canonical_le(o);
        self.team_gameplans.write_canonical_le(o);
        self.role_names.write_canonical_le(o);
    }
    fn read_canonical_le(r: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            spacings: Vec::<CompiledSpacingTopology>::read_canonical_le(r)?,
            actions: Vec::<CompiledActionTrigger>::read_canonical_le(r)?,
            read_rule_sets: Vec::<CompiledOffensiveReadRuleSet>::read_canonical_le(r)?,
            team_gameplans: Vec::<CompiledTeamGameplan>::read_canonical_le(r)?,
            role_names: Vec::<String>::read_canonical_le(r)?,
        })
    }
}

pub fn tactical_catalog_extension_bytes(catalog: Option<&CompiledTacticalCatalog>) -> Vec<u8> {
    let Some(catalog) = catalog else {
        return Vec::new();
    };
    let mut out = Vec::new();
    TACTICAL_CATALOG_EXTENSION_MAGIC.write_canonical_le(&mut out);
    TACTICAL_CATALOG_EXTENSION_VERSION.write_canonical_le(&mut out);
    catalog.write_canonical_le(&mut out);
    out
}

pub fn read_tactical_catalog_extension(
    reader: &mut CanonicalReader<'_>,
) -> Result<Option<CompiledTacticalCatalog>, DecodeError> {
    if reader.remaining() < 4 {
        return Ok(None);
    }
    let start = reader.position();
    if u32::read_canonical_le(reader)? != TACTICAL_CATALOG_EXTENSION_MAGIC {
        reader.seek(start);
        return Ok(None);
    }
    let version = u16::read_canonical_le(reader)?;
    if version != TACTICAL_CATALOG_EXTENSION_VERSION {
        return Err(DecodeError::UnsupportedVersion { version });
    }
    let catalog = CompiledTacticalCatalog::read_canonical_le(reader)?;
    catalog.validate()?;
    Ok(Some(catalog))
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spacing_anchor_round_trip_keeps_field_offsets() {
        let value = CompiledSpacingAnchor {
            dist_rim_m: 7.2,
            angle_rad: 0.0,
            side_policy: SidePolicy::Center,
            float_radius_m: 0.8,
            role_id: 3,
        };
        let bytes = value.to_canonical_le_bytes();
        assert_eq!(bytes.len(), 15, "anchor bytes: {bytes:?}");
        let mut reader = CanonicalReader::new(&bytes);
        let decoded = CompiledSpacingAnchor::read_canonical_le(&mut reader).unwrap();
        assert_eq!(reader.position(), 15, "reader position after anchor");
        assert_eq!(decoded, value);
    }
}
