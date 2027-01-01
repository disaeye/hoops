//! Compiled configuration and match-specification domain types (`PIM`).
//!
//! Canonical wire codecs live in `wire_schema_v1::config_ir`.
use serde::{Deserialize, Serialize};

use crate::canonical_le_bytes::DecodeError;
use crate::commands::{GameplanId, InlinePlayerList, PnrRuleId};
use crate::enums::*;
use crate::tactical_ir::{CompiledTacticalCatalog, OffBallScreenStyle};
use crate::tunables::EngineTunables;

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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RosterRules {
    pub max_team_players: u8,
    pub fiba_sub_clock_run_reentry_rule: bool,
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChallengeRules {
    pub mode: u8,
    pub max_base: u8,
    pub bonus_on_first_success: bool,
    pub requires_and_charges_timeout: bool,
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
    pub const MAX_DEPTH: usize = 4;

    pub fn depth(&self) -> usize {
        match self {
            Self::All(v) | Self::Any(v) => 1 + v.iter().map(|c| c.depth()).max().unwrap_or(0),
            Self::Not(inner) => 1 + inner.depth(),
            Self::Cmp { .. } => 1,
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

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OffBallScreenCoverage {
    ChaseOver,
    GoUnder,
    TopLock,
    Switch,
}

/// Rules are ordered by priority. An absent style matches any screen;
/// an empty predicate list makes the rule an unconditional fallback.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CompiledOffBallScreenRule {
    pub style: Option<OffBallScreenStyle>,
    pub predicates: Vec<PredicateExpr>,
    pub coverage: OffBallScreenCoverage,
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
    pub offball_screen_rules: Vec<CompiledOffBallScreenRule>,
    pub adaptation_triggers: Vec<CompiledAdaptationTrigger>,
    pub domino_rotation: [u8; 5],
    pub opponent_adjustments: Vec<CompiledOpponentAdjustmentV2>,
    pub lineup_constraints: Option<CompiledLineupConstraintsV2>,
    pub closing_lineup_ranks: Option<[u8; 5]>,
    pub stagger_groups: Vec<[u8; 2]>,
    pub sideline_trap_enabled: bool,
    pub possession_platoons: Vec<[u8; 2]>,
}

impl CompiledDefenseGameplan {
    pub const MAX_OFFBALL_SCREEN_RULES: usize = 24;

    pub fn validate(&self) -> Result<(), DecodeError> {
        if self.offball_screen_rules.len() > Self::MAX_OFFBALL_SCREEN_RULES {
            return Err(DecodeError::InvalidFieldValue {
                field: "CompiledDefenseGameplan.offball_screen_rules",
            });
        }
        if self.offball_screen_rules.iter().any(|rule| {
            rule.predicates
                .iter()
                .any(|p| p.depth() > PredicateExpr::MAX_DEPTH)
        }) {
            return Err(DecodeError::InvalidFieldValue {
                field: "CompiledDefenseGameplan.offball_screen_rules",
            });
        }
        for slot in self.domino_rotation {
            if slot > 4 {
                return Err(DecodeError::InvalidFieldValue {
                    field: "CompiledDefenseGameplan.domino_rotation",
                });
            }
        }
        // The domino rotation must be a permutation of the defensive slots,
        // otherwise the matchup map would lose or duplicate an attacker.
        let mut seen = [false; 5];
        for slot in self.domino_rotation {
            if seen[usize::from(slot)] {
                return Err(DecodeError::InvalidFieldValue {
                    field: "CompiledDefenseGameplan.domino_rotation_permutation",
                });
            }
            seen[usize::from(slot)] = true;
        }
        if self.closing_lineup_ranks.is_some_and(|ranks| {
            ranks.iter().any(|&rank| rank >= 15)
                || (0..5).any(|i| (i + 1..5).any(|j| ranks[i] == ranks[j]))
        }) {
            return Err(DecodeError::InvalidFieldValue {
                field: "CompiledDefenseGameplan.closing_lineup_ranks",
            });
        }
        if self.stagger_groups.len() > 5
            || self
                .stagger_groups
                .iter()
                .any(|group| group[0] >= 15 || group[1] >= 15 || group[0] == group[1])
        {
            return Err(DecodeError::InvalidFieldValue {
                field: "CompiledDefenseGameplan.stagger_groups",
            });
        }
        self.validate_platoons()?;
        if self.opponent_adjustments.len() > 8 {
            return Err(DecodeError::InvalidFieldValue {
                field: "CompiledDefenseGameplan.opponent_adjustments",
            });
        }
        for adjustment in &self.opponent_adjustments {
            if !adjustment.strength.is_finite() || !(0.0..=1.0).contains(&adjustment.strength) {
                return Err(DecodeError::InvalidFieldValue {
                    field: "CompiledOpponentAdjustmentV2.strength",
                });
            }
        }
        if self.lineup_constraints.is_some_and(|constraints| {
            constraints.min_primary_creators > 5
                || constraints.min_spacers > 5
                || constraints.min_point_of_attack > 5
                || constraints.min_rim_protectors > 5
        }) {
            return Err(DecodeError::InvalidFieldValue {
                field: "CompiledLineupConstraintsV2.minimums",
            });
        }
        Ok(())
    }

    /// Platoon pairs: bounded, valid roster ranks, never self-paired, and a
    /// player may sit in at most one pair so two pairs cannot fight over him.
    fn validate_platoons(&self) -> Result<(), DecodeError> {
        const FIELD: &str = "CompiledDefenseGameplan.possession_platoons";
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

/// 返回 HPS1 防守规则字典中某个比赛计划的首项编号。
pub fn pnr_rule_dict_offset(plans: &[CompiledDefenseGameplan], plan_index: usize) -> usize {
    plans[..plan_index]
        .iter()
        .map(|plan| plan.pnr_rules.len())
        .sum()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BadgeDef {
    pub badge_id: String,
    pub hook: u8,
    pub op: u8,
    pub value: f64,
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
    /// Unified isotropic body radius (aligned with sagittal/coronal torso mean; PG ~0.205m, SF ~0.235m, C ~0.265m).
    pub fn collision_radius_m(&self) -> f64 {
        (0.205 + (self.weight_kg - 84.0) * 0.0011 + (self.height_cm - 188.0) * 0.0008)
            .clamp(0.190, 0.275)
    }

    /// Sagittal (chest-to-back athletic stance) half-thickness along the player's facing axis.
    pub fn torso_depth_half_m(&self) -> f64 {
        (0.145 + (self.weight_kg - 84.0) * 0.0009 + (self.height_cm - 188.0) * 0.0004)
            .clamp(0.135, 0.195)
    }

    /// Coronal (shoulder-to-shoulder) half-width perpendicular to the player's facing axis.
    pub fn shoulder_half_width_m(&self) -> f64 {
        (0.245
            + (self.height_cm - 188.0) * 0.0012
            + (self.wingspan_cm - 196.0) * 0.0007
            + (self.weight_kg - 84.0) * 0.0009)
            .clamp(0.225, 0.315)
    }

    /// Wide planted stance half-width (SetScreen / BoxOut) perpendicular to facing.
    pub fn screen_half_width_m(&self) -> f64 {
        (self.shoulder_half_width_m()
            + 0.055
            + ((self.weight_kg - 84.0) * 0.0007).clamp(0.0, 0.030))
        .clamp(0.285, 0.385)
    }

    pub fn shot_release_base_z_m(&self) -> f64 {
        (self.standing_reach_cm * 0.01 - 0.12).max(self.height_cm * 0.01)
    }

    pub fn reach_radius_m(&self) -> f64 {
        (self.wingspan_cm * 0.5 / 100.0).clamp(0.85, 1.35)
    }

    /// Maximum vertical reach (m) coupled to the player's `Vertical` attribute.
    pub fn max_reach_z_m_for_vertical(&self, vertical_attr: u8) -> f64 {
        (self.standing_reach_cm / 100.0 + crate::world_physics::max_vert_m(vertical_attr))
            .clamp(2.6, 3.95)
    }

    /// Fallback P50 vertical reach when only `PhysicalProfile` is available.
    pub fn max_reach_z_m(&self) -> f64 {
        self.max_reach_z_m_for_vertical(65)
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PlayerFunctionalProfile {
    pub scores: [f64; 9],
    pub guard_tiers: [bool; 5],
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

impl CompiledPlayerSnapshot {
    /// Maximum vertical reach (m) coupling standing reach with the player's `Vertical` rating.
    pub fn max_reach_z_m(&self) -> f64 {
        self.physical
            .max_reach_z_m_for_vertical(self.attributes[AttrIdx::Vertical])
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CompiledRotationStint {
    pub quarter_mask: u8,
    pub start_game_clock_ds: u16,
    pub end_game_clock_ds: u16,
    pub target_lineup_ranks: [u8; 5],
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct CompiledRotationScript {
    pub stints: Vec<CompiledRotationStint>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TeamTacticsConfig {
    pub pace: u8,
    pub transition_push: u8,
    pub default_spacing: u8,
    pub primary_handlers: InlinePlayerList<5>,
    pub orb_crash_count: u8,
    pub sag_off_3pt_threshold: u8,
    pub foul_up_three_policy: FoulUpThreePolicy,
    pub matchup_overrides: Vec<(u8, u8)>,
    pub full_court_press_clutch: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CompiledTeamSnapshot {
    pub team_id: String,
    pub tactics: TeamTacticsConfig,
    pub players: Vec<CompiledPlayerSnapshot>,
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShotKinematicsConfigError {
    NonFiniteField(&'static str),
    OutOfRange {
        field: &'static str,
        min: &'static str,
        max: &'static str,
    },
}

impl core::fmt::Display for ShotKinematicsConfigError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::NonFiniteField(field) => write!(f, "non-finite shot_kinematics field: {field}"),
            Self::OutOfRange { field, min, max } => {
                write!(
                    f,
                    "shot_kinematics field {field} out of range [{min}, {max}]"
                )
            }
        }
    }
}

impl std::error::Error for ShotKinematicsConfigError {}

impl From<ShotKinematicsConfigError> for DecodeError {
    fn from(err: ShotKinematicsConfigError) -> Self {
        match err {
            ShotKinematicsConfigError::NonFiniteField(_) => DecodeError::NonFiniteValue,
            ShotKinematicsConfigError::OutOfRange { field, .. } => {
                DecodeError::InvalidFieldValue { field }
            }
        }
    }
}

/// Optional V2-only `SKC1` shot-kinematics configuration.
///
/// Governs ground-prep braking/turning and takeoff-imbalance logit penalties
/// without altering frozen `EngineTunables` (117 fields) or `ConfigHashes` (6 slots).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ShotKinematicsConfigV1 {
    /// Base ground-prep horizontal braking deceleration (m/s^2).
    pub prep_brake_decel_m_s2: f64,
    /// Maximum yaw angular rate during ground-prep (rad/s).
    pub prep_yaw_rate_rad_s: f64,
    /// Residual horizontal speed threshold below which no speed penalty applies (m/s).
    pub balanced_speed_threshold_m_s: f64,
    /// Logit penalty slope per (m/s) of excess residual speed at takeoff.
    pub speed_imbalance_logit_slope: f64,
    /// Facing-error threshold below which no alignment penalty applies (rad).
    pub aligned_yaw_threshold_rad: f64,
    /// Logit penalty slope per radian of excess facing error at takeoff.
    pub yaw_imbalance_logit_slope: f64,
    /// Maximum total imbalance logit penalty magnitude (non-negative).
    pub max_imbalance_logit_pen: f64,
    /// Scale factor applied to imbalance penalty on catch-and-shoot attempts.
    pub catch_and_shoot_imbalance_scale: f64,
    /// Scale factor applied to imbalance penalty on floater/runner attempts.
    pub floater_imbalance_scale: f64,
}

impl Default for ShotKinematicsConfigV1 {
    fn default() -> Self {
        Self {
            prep_brake_decel_m_s2: 10.5,
            prep_yaw_rate_rad_s: 8.5,
            balanced_speed_threshold_m_s: 1.75,
            speed_imbalance_logit_slope: 0.16,
            aligned_yaw_threshold_rad: 0.34,
            yaw_imbalance_logit_slope: 0.22,
            max_imbalance_logit_pen: 0.62,
            catch_and_shoot_imbalance_scale: 0.33,
            floater_imbalance_scale: 0.22,
        }
    }
}

impl ShotKinematicsConfigV1 {
    pub fn validate(&self) -> Result<(), ShotKinematicsConfigError> {
        fn check(
            val: f64,
            field: &'static str,
            min: f64,
            max: f64,
            min_s: &'static str,
            max_s: &'static str,
        ) -> Result<(), ShotKinematicsConfigError> {
            if !val.is_finite() {
                return Err(ShotKinematicsConfigError::NonFiniteField(field));
            }
            if val < min || val > max {
                return Err(ShotKinematicsConfigError::OutOfRange {
                    field,
                    min: min_s,
                    max: max_s,
                });
            }
            Ok(())
        }
        check(
            self.prep_brake_decel_m_s2,
            "ShotKinematicsConfigV1.prep_brake_decel_m_s2",
            0.5,
            40.0,
            "0.5",
            "40.0",
        )?;
        check(
            self.prep_yaw_rate_rad_s,
            "ShotKinematicsConfigV1.prep_yaw_rate_rad_s",
            0.5,
            30.0,
            "0.5",
            "30.0",
        )?;
        check(
            self.balanced_speed_threshold_m_s,
            "ShotKinematicsConfigV1.balanced_speed_threshold_m_s",
            0.0,
            10.0,
            "0.0",
            "10.0",
        )?;
        check(
            self.speed_imbalance_logit_slope,
            "ShotKinematicsConfigV1.speed_imbalance_logit_slope",
            0.0,
            5.0,
            "0.0",
            "5.0",
        )?;
        check(
            self.aligned_yaw_threshold_rad,
            "ShotKinematicsConfigV1.aligned_yaw_threshold_rad",
            0.0,
            core::f64::consts::PI,
            "0.0",
            "PI",
        )?;
        check(
            self.yaw_imbalance_logit_slope,
            "ShotKinematicsConfigV1.yaw_imbalance_logit_slope",
            0.0,
            5.0,
            "0.0",
            "5.0",
        )?;
        check(
            self.max_imbalance_logit_pen,
            "ShotKinematicsConfigV1.max_imbalance_logit_pen",
            0.0,
            6.0,
            "0.0",
            "6.0",
        )?;
        check(
            self.catch_and_shoot_imbalance_scale,
            "ShotKinematicsConfigV1.catch_and_shoot_imbalance_scale",
            0.0,
            2.0,
            "0.0",
            "2.0",
        )?;
        check(
            self.floater_imbalance_scale,
            "ShotKinematicsConfigV1.floater_imbalance_scale",
            0.0,
            2.0,
            "0.0",
            "2.0",
        )?;
        Ok(())
    }
}

/// Current match initialization schema. Defense options are embedded directly
/// in each gameplan; initialization schemas 1 and 2 are no longer accepted.
pub const MATCH_INIT_SCHEMA_VERSION: u16 = 3;

/// Canonical match initialization payload.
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
    pub defenses: Vec<CompiledDefenseGameplan>,
    pub badges: Vec<BadgeDef>,
    pub home_team: CompiledTeamSnapshot,
    pub away_team: CompiledTeamSnapshot,
    pub state_hash_mode: StateHashMode,
    /// Compiled per-team gameplans, indexed 0=home and 1=away.
    #[serde(default)]
    pub tactical_catalog: Option<CompiledTacticalCatalog>,
    /// Optional V2-only SKC1 suffix carrying shot-kinematics configuration.
    /// Absent preserves the historical V2 bytes and config hashes.
    #[serde(default)]
    pub shot_kinematics: Option<ShotKinematicsConfigV1>,
}

impl MatchInitSpecV2 {
    /// Resolve the defensive gameplan for a side from the declared team gameplan.
    /// Legacy low-level fixtures without a catalog fall back to their embedded
    /// defense list by side, then to the first plan.
    pub fn team_defense_gameplan_id(&self, side: usize) -> GameplanId {
        self.tactical_catalog
            .as_ref()
            .and_then(|catalog| catalog.team_gameplans.get(side))
            .and_then(|plan| self.defenses.get(usize::from(plan.defense_gameplan_id)))
            .or_else(|| self.defenses.get(side))
            .or_else(|| self.defenses.first())
            .map(|plan| plan.gameplan_id)
            .unwrap_or_default()
    }
}
