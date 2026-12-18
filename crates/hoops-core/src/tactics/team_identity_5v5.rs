//! Phase 5: Pure, zero-allocation, deterministic 5v5 team identity & scheme modulation.
//!
//! Strictly driven by own-team structured L4 tactics (`pace`, `transition_push`,
//! `default_spacing`, `orb_crash_count`, `play_weights`, `CompiledDefenseGameplan`)
//! and public on-court player attributes. Zero team-name hardcoding; zero reads of
//! opponent private `defense_plans`, `matchups`, or `defense_intents`.

use crate::config_ir::{AttrIdx, CompiledPlayerSnapshot, TeamTacticsConfig};

/// Concise 5v5 offensive system identity label derived purely from structured L4
/// tactics and own on-court personnel attributes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum TeamIdentityProfile {
    FiveOut = 0,
    Motion = 1,
    PostHub = 2,
    GritPaint = 3,
    Balanced = 4,
}

impl TeamIdentityProfile {
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FiveOut => "five_out",
            Self::Motion => "motion",
            Self::PostHub => "post_hub",
            Self::GritPaint => "grit_paint",
            Self::Balanced => "balanced",
        }
    }
}

/// Off-ball L3 intent score modulations derived from own team's 5v5 offensive identity.
#[derive(Debug, Clone, Copy, Default)]
pub struct OffBallIdentityModulation {
    /// Bias added to `SpaceToCorner` / `SpaceToWing` for five-out / high-spacing teams.
    pub perimeter_space_delta: f64,
    /// Bias added to `SpaceToDunker` for paint/post teams (negative for five-out teams).
    pub dunker_space_delta: f64,
    /// Bias added to `CutToRim` / `BackdoorCut` for motion & high-post hub teams.
    pub cut_activity_delta: f64,
    /// Bias added to `CrashOffensiveGlass` (and inverted for `TransitionGetBack`).
    pub crash_orb_delta: f64,
}

/// Complete on-ball and off-ball offensive identity modulation derived purely from
/// own-team L4 tactics and public on-court lineup attributes.
#[derive(Debug, Clone, Copy)]
pub struct OffensiveIdentityModulation {
    pub profile: TeamIdentityProfile,
    pub five_out_affinity: f64,
    pub motion_affinity: f64,
    pub post_hub_affinity: f64,
    pub grit_paint_affinity: f64,
    /// Transition drive / advance-pass urgency delta (`[-0.14, 0.20]`).
    pub transition_push_bonus: f64,
    /// Half-court early-clock set-play patience delta (`[-0.14, 0.16]`).
    pub early_clock_patience_delta: f64,
    /// Clean open 3PT appetite delta (`[-0.10, 0.14]`).
    pub perimeter_three_bias: f64,
    /// Interior post-seal / paint-entry feed bonus (`[0.0, 0.24]`).
    pub post_feed_bias: f64,
    /// High-post playmaking hub entry & hub-to-cutter pass bonus (`[0.0, 0.22]`).
    pub hub_entry_bias: f64,
    /// Active off-ball cutter pass bonus (`[0.0, 0.20]`).
    pub motion_cut_pass_bias: f64,
    /// Off-ball L3 intent modulations.
    pub offball: OffBallIdentityModulation,
}

/// Clutch-window closer hierarchy derived purely from game state and own on-court
/// players' public attributes.
#[derive(Debug, Clone, Copy, Default)]
pub struct ClutchHierarchyRead {
    /// True during Q4/OT last 5 minutes (`game_clock_ds <= 3000`) when score margin <= 8.
    pub clutch_hierarchy_active: bool,
    /// Lineup slot (`0..5`) of the highest closer-rated player currently on court.
    pub primary_closer_slot: Option<u8>,
    /// Closer score (`0.0..=1.0`) of `primary_closer_slot`.
    pub primary_closer_score: f64,
    /// Gap between top closer and second-best on-court player.
    pub closer_margin: f64,
}

/// Defensive L3 intent score modulations derived purely from own team's L4
/// `CompiledDefenseGameplan` (`base_scheme`, `help_shrink_level`, `switch_max_height_diff_cm`).
#[derive(Debug, Clone, Copy, Default)]
pub struct DefensiveIdentityModulation {
    /// Added to `CallSwitch` on ball screens.
    pub switch_bias: f64,
    /// Added to `SagContain` / `GoUnderScreen`.
    pub drop_contain_bias: f64,
    /// Added to `BlitzTrap` / `HedgeAndRecover`.
    pub blitz_hedge_bias: f64,
    /// Added to `TightPressure` / `StayHome` / `DenyPass`.
    pub tight_perimeter_bias: f64,
    /// Added to `HelpRotate` / `StuntAndRecover`.
    pub help_rotate_bias: f64,
}

/// Computes a player's generic public clutch-closer score in `[0.0, 1.0]`.
#[inline]
pub fn compute_closer_score(player: &CompiledPlayerSnapshot) -> f64 {
    let attrs = &player.attributes.0;
    let clutch = f64::from(attrs[AttrIdx::ComposureClutch as usize]) / 99.0;
    let bh = f64::from(attrs[AttrIdx::BallHandle as usize]) / 99.0;
    let iq = f64::from(attrs[AttrIdx::ShotSelectionIq as usize]) / 99.0;
    let three = f64::from(attrs[AttrIdx::ThreePoint as usize]) / 99.0;
    let layup = f64::from(attrs[AttrIdx::Layup as usize]) / 99.0;
    let pv = f64::from(attrs[AttrIdx::PassVision as usize]) / 99.0;
    let post = f64::from(attrs[AttrIdx::PostControl as usize]) / 99.0;
    (0.30 * clutch + 0.22 * bh + 0.16 * iq + 0.14 * three.max(layup) + 0.10 * pv + 0.08 * post)
        .clamp(0.0, 1.0)
}

/// True when a player's public attributes identify them as a high-post playmaking hub big.
#[inline]
pub fn is_high_post_hub_player(player: &CompiledPlayerSnapshot) -> bool {
    player.physical.height_cm >= 205.0
        && player.attributes[AttrIdx::PassVision] >= 84
        && player.attributes[AttrIdx::PostControl] >= 74
}

/// True when a player's public attributes identify them as an interior post-scoring big.
#[inline]
pub fn is_interior_post_player(player: &CompiledPlayerSnapshot) -> bool {
    player.physical.height_cm >= 206.0
        && (player.attributes[AttrIdx::PostControl] >= 70
            || player.attributes[AttrIdx::CloseTouch] >= 80
            || player.attributes[AttrIdx::Dunk] >= 82)
}

/// Evaluates whether the clutch closing window is active and identifies the on-court
/// closer hierarchy strictly from game clocks/scores and own players' public attributes.
pub fn evaluate_clutch_hierarchy(
    quarter: u8,
    game_clock_ds: u16,
    own_score: u16,
    opp_score: u16,
    on_court_players: &[Option<&CompiledPlayerSnapshot>; 5],
) -> ClutchHierarchyRead {
    let score_margin = own_score.abs_diff(opp_score);
    let clutch_active = quarter >= 4 && game_clock_ds <= 3000 && score_margin <= 8;
    if !clutch_active {
        return ClutchHierarchyRead::default();
    }

    let mut best_slot: Option<u8> = None;
    let mut best_score = -1.0_f64;
    let mut second_score = 0.0_f64;

    for (slot, snap_opt) in on_court_players.iter().enumerate() {
        let Some(snap) = snap_opt else {
            continue;
        };
        let score = compute_closer_score(snap);
        if score > best_score {
            if best_score >= 0.0 {
                second_score = best_score;
            }
            best_score = score;
            best_slot = Some(slot as u8);
        } else if score > second_score {
            second_score = score;
        }
    }

    ClutchHierarchyRead {
        clutch_hierarchy_active: best_slot.is_some(),
        primary_closer_slot: best_slot,
        primary_closer_score: best_score.max(0.0),
        closer_margin: (best_score - second_score).max(0.0),
    }
}

/// Evaluates own team's 5v5 offensive identity and continuous L3 modulation factors
/// purely from own structured L4 tactics (`active_pace`, `tactics`) and own on-court
/// players' public attributes.
pub fn evaluate_offensive_identity(
    tactics: &TeamTacticsConfig,
    active_pace: u8,
    on_court_players: &[Option<&CompiledPlayerSnapshot>; 5],
) -> OffensiveIdentityModulation {
    let f_pace = ((f64::from(active_pace) - 50.0) / 50.0).clamp(-1.0, 1.0);
    let f_trans = ((f64::from(tactics.transition_push) - 50.0) / 50.0).clamp(-1.0, 1.0);
    let f_space = ((f64::from(tactics.default_spacing) - 75.0) / 15.0).clamp(-1.0, 1.0);
    let r_orb = ((f64::from(tactics.orb_crash_count) - 1.0) / 2.0).clamp(0.0, 1.0);

    // Aggregate generic structural play-family weights (zero team-name checks).
    let mut total_w = 0.0_f64;
    let mut w_five_out = 0.0_f64;
    let mut w_motion = 0.0_f64;
    let mut w_hub = 0.0_f64;
    let mut w_post = 0.0_f64;
    for (play_id, weight) in &tactics.play_weights {
        if *weight <= 0.0 {
            continue;
        }
        total_w += *weight;
        let id = play_id.as_str();
        if id.contains("five_out") || id.contains("spread") || id.contains("quick_three") {
            w_five_out += *weight;
        }
        if id.contains("split")
            || id.contains("horns")
            || id.contains("motion")
            || id.contains("flare")
        {
            w_motion += *weight;
        }
        if id.contains("hub") || id.contains("high_post") {
            w_hub += *weight;
        }
        if id.contains("post_iso") || (id.contains("post") && !id.contains("high_post")) {
            w_post += *weight;
        }
    }
    if total_w > 1.0e-6 {
        w_five_out /= total_w;
        w_motion /= total_w;
        w_hub /= total_w;
        w_post /= total_w;
    }

    // Public on-court lineup structural profile.
    let mut active_cnt = 0.0_f64;
    let mut spacer_cnt = 0.0_f64;
    let mut post_big_cnt = 0.0_f64;
    let mut hub_big_present = 0.0_f64;
    for snap in on_court_players.iter().flatten() {
        active_cnt += 1.0;
        if snap.attributes[AttrIdx::ThreePoint] >= 78 {
            spacer_cnt += 1.0;
        }
        if is_interior_post_player(snap) {
            post_big_cnt += 1.0;
        }
        if is_high_post_hub_player(snap) {
            hub_big_present = 1.0;
        }
    }
    let denom = active_cnt.max(1.0);
    let r_spacer = (spacer_cnt / denom).clamp(0.0, 1.0);
    let r_post_big = (post_big_cnt / 2.0).clamp(0.0, 1.0);

    let five_out_affinity = (0.45 * w_five_out + 0.30 * f_space.max(0.0) + 0.25 * r_spacer
        - 0.25 * w_post)
        .clamp(0.0, 1.0);
    let motion_affinity = (0.55 * w_motion
        + 0.20 * f_pace.max(0.0)
        + 0.15 * f_trans.max(0.0)
        + 0.10 * f_space.max(0.0))
    .clamp(0.0, 1.0);
    let post_hub_affinity = (0.60 * w_hub + 0.40 * hub_big_present).clamp(0.0, 1.0);
    let grit_paint_affinity =
        (0.45 * w_post + 0.25 * (-f_space).max(0.0) + 0.15 * r_orb + 0.15 * r_post_big)
            .clamp(0.0, 1.0);

    // Deterministic tie-broken profile classification.
    let candidates = [
        (TeamIdentityProfile::FiveOut, five_out_affinity),
        (TeamIdentityProfile::Motion, motion_affinity),
        (TeamIdentityProfile::PostHub, post_hub_affinity),
        (TeamIdentityProfile::GritPaint, grit_paint_affinity),
    ];
    let mut best_profile = TeamIdentityProfile::Balanced;
    let mut best_aff = 0.36_f64;
    for (prof, aff) in candidates {
        if aff > best_aff + 1.0e-6 {
            best_aff = aff;
            best_profile = prof;
        }
    }

    let transition_push_bonus = (0.12 * f_trans + 0.06 * f_pace).clamp(-0.14, 0.20);
    let early_clock_patience_delta = (-0.10 * f_pace - 0.04 * f_trans).clamp(-0.14, 0.16);
    let perimeter_three_bias = (0.12 * five_out_affinity + 0.04 * motion_affinity
        - 0.10 * grit_paint_affinity)
        .clamp(-0.10, 0.14);
    let post_feed_bias = (0.20 * grit_paint_affinity + 0.08 * post_hub_affinity).clamp(0.0, 0.24);
    let hub_entry_bias = (0.22 * post_hub_affinity).clamp(0.0, 0.22);
    let motion_cut_pass_bias = (0.16 * motion_affinity + 0.12 * post_hub_affinity).clamp(0.0, 0.20);

    let offball = OffBallIdentityModulation {
        perimeter_space_delta: (0.12 * five_out_affinity + 0.05 * motion_affinity
            - 0.08 * grit_paint_affinity)
            .clamp(-0.10, 0.14),
        dunker_space_delta: (0.16 * grit_paint_affinity - 0.12 * five_out_affinity)
            .clamp(-0.14, 0.18),
        cut_activity_delta: (0.16 * motion_affinity + 0.10 * post_hub_affinity
            - 0.05 * grit_paint_affinity)
            .clamp(-0.08, 0.18),
        crash_orb_delta: (0.12 * r_orb - 0.06 * f_trans.max(0.0)).clamp(-0.08, 0.14),
    };

    OffensiveIdentityModulation {
        profile: best_profile,
        five_out_affinity,
        motion_affinity,
        post_hub_affinity,
        grit_paint_affinity,
        transition_push_bonus,
        early_clock_patience_delta,
        perimeter_three_bias,
        post_feed_bias,
        hub_entry_bias,
        motion_cut_pass_bias,
        offball,
    }
}

/// Evaluates bounded L3 defensive intent modulations from own team's L4 defensive gameplan.
///
/// `base_scheme`: `0` = Drop/Base, `1` = Switch-All, `2` = Blitz-Heavy, `3` = Zone.
pub fn evaluate_defensive_identity_modulation(
    base_scheme: u8,
    help_shrink_level: u8,
    switch_max_height_diff_cm: f64,
) -> DefensiveIdentityModulation {
    let h_shrink = ((f64::from(help_shrink_level) - 50.0) / 50.0).clamp(-1.0, 1.0);
    let sw_tol = ((switch_max_height_diff_cm - 12.0) / 12.0).clamp(-0.5, 1.0);

    let (switch_bias, drop_contain_bias, blitz_hedge_bias, tight_base, help_scheme_offset): (
        f64,
        f64,
        f64,
        f64,
        f64,
    ) = match base_scheme {
        1 => (0.20 + 0.06 * sw_tol, -0.10, -0.04, 0.14, -0.06),
        2 => (-0.06, -0.12, 0.24, 0.04, 0.06),
        3 => (-0.10, 0.10, -0.08, -0.08, 0.10),
        _ => (-0.08, 0.16, -0.08, 0.0, 0.0),
    };

    DefensiveIdentityModulation {
        switch_bias: switch_bias.clamp(-0.14, 0.28),
        drop_contain_bias: drop_contain_bias.clamp(-0.16, 0.20),
        blitz_hedge_bias: blitz_hedge_bias.clamp(-0.14, 0.28),
        tight_perimeter_bias: (tight_base - 0.06 * h_shrink).clamp(-0.14, 0.22),
        help_rotate_bias: (0.20 * h_shrink + help_scheme_offset).clamp(-0.22, 0.24),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_common::make_player;

    fn sample_tactics() -> TeamTacticsConfig {
        TeamTacticsConfig {
            pace: 50,
            transition_push: 50,
            default_spacing: 75,
            primary_handlers: crate::InlinePlayerList::from_slice(&[0, 1, 2]).expect("handlers"),
            play_weights: Vec::new(),
            orb_crash_count: 1,
            defensive_gameplan_id: crate::GameplanId::default(),
            sag_off_3pt_threshold: 65,
            foul_up_three_policy: crate::FoulUpThreePolicy::Never,
            matchup_overrides: Vec::new(),
            full_court_press_clutch: false,
            rotation_script: crate::config_ir::CompiledRotationScript { stints: Vec::new() },
        }
    }

    #[test]
    fn offensive_identity_separates_five_out_from_grit_paint() {
        let mut five_out_tactics = sample_tactics();
        five_out_tactics.default_spacing = 85;
        five_out_tactics.orb_crash_count = 1;
        five_out_tactics.play_weights = vec![
            ("spread_pnr".to_owned(), 0.40),
            ("five_out_delay".to_owned(), 0.35),
            ("horns_flare".to_owned(), 0.25),
        ];

        let mut grit_tactics = sample_tactics();
        grit_tactics.default_spacing = 68;
        grit_tactics.orb_crash_count = 2;
        grit_tactics.play_weights = vec![
            ("post_iso".to_owned(), 0.45),
            ("spread_pnr".to_owned(), 0.30),
            ("horns_flare".to_owned(), 0.25),
        ];

        let shooter = make_player("s", 0, false, 85, 80);
        let mut big = make_player("b", 1, true, 55, 85);
        big.physical.height_cm = 216.0;
        big.attributes.0[AttrIdx::PostControl as usize] = 84;

        let five_out_lineup = [
            Some(&shooter),
            Some(&shooter),
            Some(&shooter),
            Some(&shooter),
            Some(&shooter),
        ];
        let grit_lineup = [
            Some(&shooter),
            Some(&shooter),
            Some(&shooter),
            Some(&big),
            Some(&big),
        ];

        let five_out = evaluate_offensive_identity(&five_out_tactics, 55, &five_out_lineup);
        let grit = evaluate_offensive_identity(&grit_tactics, 45, &grit_lineup);

        assert_eq!(five_out.profile, TeamIdentityProfile::FiveOut);
        assert_eq!(grit.profile, TeamIdentityProfile::GritPaint);
        assert!(five_out.perimeter_three_bias > grit.perimeter_three_bias);
        assert!(grit.post_feed_bias > five_out.post_feed_bias);
        assert!(five_out.offball.perimeter_space_delta > grit.offball.perimeter_space_delta);
        assert!(grit.offball.dunker_space_delta > five_out.offball.dunker_space_delta);
    }

    #[test]
    fn defensive_identity_separates_switch_drop_and_blitz() {
        let sw = evaluate_defensive_identity_modulation(1, 40, 20.0);
        let dr = evaluate_defensive_identity_modulation(0, 58, 12.0);
        let bl = evaluate_defensive_identity_modulation(2, 74, 10.0);

        assert!(sw.switch_bias > dr.switch_bias);
        assert!(sw.tight_perimeter_bias > dr.tight_perimeter_bias);
        assert!(dr.drop_contain_bias > sw.drop_contain_bias);
        assert!(bl.blitz_hedge_bias > dr.blitz_hedge_bias);
        assert!(bl.help_rotate_bias > sw.help_rotate_bias);
    }

    #[test]
    fn clutch_hierarchy_triggers_only_in_close_late_game() {
        let mut star = make_player("star", 0, false, 90, 88);
        star.attributes.0[AttrIdx::ComposureClutch as usize] = 95;
        star.attributes.0[AttrIdx::BallHandle as usize] = 90;
        let mut role = make_player("role", 1, false, 70, 72);
        role.attributes.0[AttrIdx::ComposureClutch as usize] = 65;
        role.attributes.0[AttrIdx::BallHandle as usize] = 65;

        let lineup = [
            Some(&role),
            Some(&star),
            Some(&role),
            Some(&role),
            Some(&role),
        ];
        let early = evaluate_clutch_hierarchy(1, 5000, 20, 20, &lineup);
        assert!(!early.clutch_hierarchy_active);

        let blowout = evaluate_clutch_hierarchy(4, 1500, 110, 90, &lineup);
        assert!(!blowout.clutch_hierarchy_active);

        let clutch = evaluate_clutch_hierarchy(4, 1800, 98, 100, &lineup);
        assert!(clutch.clutch_hierarchy_active);
        assert_eq!(clutch.primary_closer_slot, Some(1));
        assert!(clutch.closer_margin > 0.10);
    }
}
