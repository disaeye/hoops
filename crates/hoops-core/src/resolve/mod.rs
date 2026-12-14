use crate::rng::{sample_u53_checked, RngBudgetExceeded, RngPurpose};
use crate::{config_ir::*, enums::*, tunables::*};

/// Deterministic badge modifier evaluation: sorted by `badge_id` ascending,
/// accumulating all additions first, then multiplying all multipliers `(base + ΣΔ) * Πf` (§4.1).
pub fn apply_badges_for_hook(
    base: f64,
    hook: u8,
    badge_indices: &[u16],
    all_badges: &[BadgeDef],
) -> f64 {
    if badge_indices.is_empty() || all_badges.is_empty() {
        return base;
    }
    let mut matched: [Option<&BadgeDef>; 16] = [None; 16];
    let mut n = 0usize;
    for &idx in badge_indices {
        if let Some(b) = all_badges.get(idx as usize) {
            if b.hook == hook && n < 16 {
                matched[n] = Some(b);
                n += 1;
            }
        }
    }
    if n == 0 {
        return base;
    }
    if n > 1 {
        matched[..n].sort_by(|a, b| a.unwrap().badge_id.cmp(&b.unwrap().badge_id));
    }

    let mut sum_add = 0.0_f64;
    for b in matched[..n].iter().flatten() {
        if b.op == 0 {
            sum_add += b.value;
        }
    }
    let mut val = base + sum_add;
    for b in matched[..n].iter().flatten() {
        if b.op == 1 {
            val *= b.value;
        }
    }
    val
}

#[inline]
pub fn sigmoid(x: f64) -> f64 {
    1.0 / (1.0 + libm::exp(-x))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShotForm {
    Jumper,
    Layup,
    Dunk,
    Floater,
}

pub fn shot_form_at(shooter: &CompiledPlayerSnapshot, distance: f64) -> ShotForm {
    if distance <= 1.3 && shooter.attributes[AttrIdx::Dunk] >= 75 {
        ShotForm::Dunk
    } else if distance <= 2.3 {
        ShotForm::Layup
    } else if distance <= 4.0 && shooter.attributes[AttrIdx::CloseTouch] >= 70 {
        ShotForm::Floater
    } else {
        ShotForm::Jumper
    }
}

pub fn weak_hand_finish(dominant_hand: u8, y_m: f64, attack_dir: f64) -> bool {
    let right_hand_sign = if dominant_hand == 0 { 1.0 } else { -1.0 };
    y_m * attack_dir * right_hand_sign > 0.35
}

#[derive(Debug, Clone, Copy)]
pub struct ShotEvalInputs {
    pub form: ShotForm,
    pub weak_hand_finish: bool,
    pub clutch: bool,
    pub assist_quality: f64,
    pub zone: u8,
    pub is_three: bool,
    pub dist_to_rim_m: f64,
    pub is_catch_and_shoot: bool,
    pub c_geom: f64,
    pub backboard_angle_factor: f64,
    pub fatigue_penalty: f64,
    pub rhythm_score: f64,
    pub release_foul: bool,
    pub imbalance_logit_pen: f64,
}

/// Compute the deterministic takeoff-imbalance logit penalty from a captured or predicted
/// [`TakeoffKinematicsSnapshot`]. Returns `0.0` for rim finishes (`Dunk`/`Layup`) and applies
/// separate scaling for `Floater` (E-7) and catch-and-shoot attempts.
#[inline]
pub fn compute_imbalance_logit_pen(
    snapshot: crate::TakeoffKinematicsSnapshot,
    form: ShotForm,
    is_catch_and_shoot: bool,
    cfg: &crate::ShotKinematicsConfigV1,
) -> f64 {
    let scale = match form {
        ShotForm::Dunk | ShotForm::Layup => 0.0,
        ShotForm::Floater => cfg.floater_imbalance_scale,
        ShotForm::Jumper if is_catch_and_shoot => cfg.catch_and_shoot_imbalance_scale,
        ShotForm::Jumper => 1.0,
    };
    if scale <= 0.0 {
        return 0.0;
    }
    let excess_speed = (snapshot.horiz_speed_m_s - cfg.balanced_speed_threshold_m_s).max(0.0);
    let excess_yaw = (snapshot.facing_err_rad - cfg.aligned_yaw_threshold_rad).max(0.0);
    let raw = excess_speed * cfg.speed_imbalance_logit_slope
        + excess_yaw * cfg.yaw_imbalance_logit_slope;
    (raw * scale).clamp(0.0, cfg.max_imbalance_logit_pen)
}

/// Phase I: Defender kinematic state evaluated relative to the shooter.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DynamicContestAssessment {
    /// Multiplier applied to base geometric contest (`0.40..=1.15`).
    pub contest_scale: f64,
    /// Hard closeout / airborne fly-by vulnerability (`0.0..=1.0`), used by
    /// decision-side `Drive` and `PumpFake` to reward attacking closeout momentum.
    pub closeout_blowby: f64,
}

/// Evaluates defender kinematics (facing orientation, closing/retreating velocity
/// along the defender->shooter vector, and airborne/descending state) to distinguish
/// stationary contests, back-turned defenders, hard closeouts, retreating defenders,
/// and defenders who already bit on a fake.
#[inline]
pub fn assess_defender_contest_kinematics(
    def_pos_xy: (f64, f64),
    def_vel_xy: (f64, f64),
    def_facing_rad: f64,
    def_z_m: f64,
    def_vz_m_s: f64,
    shooter_pos_xy: (f64, f64),
) -> DynamicContestAssessment {
    let dsx = shooter_pos_xy.0 - def_pos_xy.0;
    let dsy = shooter_pos_xy.1 - def_pos_xy.1;
    let dist = libm::hypot(dsx, dsy);
    if dist < 1.0e-6 {
        return DynamicContestAssessment {
            contest_scale: 1.0,
            closeout_blowby: 0.0,
        };
    }
    let ux = dsx / dist;
    let uy = dsy / dist;
    let angle_to_shooter = libm::atan2(dsy, dsx);
    let facing_err = crate::physics::wrap_angle_pi(angle_to_shooter - def_facing_rad).abs();
    let facing_scale = if facing_err > 1.2 {
        let t = ((facing_err - 1.2) / (core::f64::consts::PI - 1.2)).clamp(0.0, 1.0);
        1.0 - 0.35 * t
    } else {
        1.0
    };

    let v_toward = def_vel_xy.0 * ux + def_vel_xy.1 * uy;
    let vel_scale = if v_toward < -1.2 {
        (1.0 + 0.12 * (v_toward + 1.2)).clamp(0.75, 1.0)
    } else if v_toward > 3.0 {
        (1.0 + 0.04 * (v_toward - 3.0)).clamp(1.0, 1.12)
    } else {
        1.0
    };

    let (air_scale, air_blowby) = if def_z_m > 0.25 && def_vz_m_s < -0.2 {
        (0.58, 0.55)
    } else if def_z_m > 0.35 && dist > 1.6 {
        (0.72, 0.45)
    } else {
        (1.0, 0.0)
    };

    let sprint_blowby = if dist <= 2.8 && v_toward > 2.8 {
        ((v_toward - 2.8) / 3.0).clamp(0.0, 0.75)
    } else {
        0.0
    };

    DynamicContestAssessment {
        contest_scale: (facing_scale * vel_scale * air_scale).clamp(0.40, 1.15),
        closeout_blowby: sprint_blowby.max(air_blowby).clamp(0.0, 1.0),
    }
}

pub fn imbalance_logit_penalty(
    snapshot: crate::state::TakeoffKinematicsSnapshot,
    config: &crate::config_ir::ShotKinematicsConfigV1,
    form: ShotForm,
) -> f64 {
    if !matches!(form, ShotForm::Jumper | ShotForm::Floater) {
        return 0.0;
    }
    if let Ok(()) = config.validate() {
        let config = config;
        let speed_excess = ((snapshot.speed_m_s - config.speed_free_threshold_m_s)
            / config.speed_penalty_span_m_s)
            .clamp(0.0, 1.0);
        let facing_excess = ((snapshot.facing_err_rad.abs() - config.facing_free_threshold_rad)
            / config.facing_penalty_span_rad)
            .clamp(0.0, 1.0);
        config.max_imbalance_logit_penalty
            * libm::sqrt(speed_excess * speed_excess + facing_excess * facing_excess)
                .clamp(0.0, 1.0)
    } else {
        0.0
    }
}

#[cfg(test)]
mod imbalance_tests {
    use super::*;

    #[test]
    fn imbalance_penalty_has_free_regions_ramps_and_form_exemptions() {
        let config = crate::config_ir::ShotKinematicsConfigV1 {
            ground_prep_brake_accel_m_s2: 4.0,
            ground_prep_turn_rate_rad_s: 6.0,
            speed_free_threshold_m_s: 1.0,
            speed_penalty_span_m_s: 3.0,
            facing_free_threshold_rad: 0.2,
            facing_penalty_span_rad: 1.0,
            max_imbalance_logit_penalty: 1.5,
        };
        let snapshot = |speed_m_s, facing_err_rad| crate::state::TakeoffKinematicsSnapshot {
            speed_m_s,
            facing_err_rad,
        };
        assert_eq!(
            imbalance_logit_penalty(snapshot(0.8, 0.1), &config, ShotForm::Jumper),
            0.0
        );
        let speed_only = imbalance_logit_penalty(snapshot(2.5, 0.1), &config, ShotForm::Jumper);
        let facing_only = imbalance_logit_penalty(snapshot(0.8, 0.6), &config, ShotForm::Jumper);
        assert!((speed_only - 0.75).abs() < 1.0e-12);
        assert!((facing_only - 0.6).abs() < 1.0e-12);
        assert_eq!(
            imbalance_logit_penalty(
                snapshot(9.0, core::f64::consts::PI),
                &config,
                ShotForm::Floater
            ),
            1.5
        );
        assert_eq!(
            imbalance_logit_penalty(
                snapshot(9.0, core::f64::consts::PI),
                &config,
                ShotForm::Layup
            ),
            0.0
        );
        assert_eq!(
            imbalance_logit_penalty(
                snapshot(9.0, core::f64::consts::PI),
                &config,
                ShotForm::Dunk
            ),
            0.0
        );
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ShotOutcomeProbs {
    pub p_blk_tov: f64,
    pub p_and1: f64,
    pub p_foul_miss: f64,
    pub p_clean_make: f64,
    pub p_clean_miss: f64,
    pub p_make_clean: f64,
    pub p_swish_given_nonbank_make: f64,
    pub p_airball_given_miss: f64,
}

pub fn compute_shot_probabilities(
    shooter: &CompiledPlayerSnapshot,
    tunables: &EngineTunables,
    all_badges: &[BadgeDef],
    inp: ShotEvalInputs,
    def_interior_attr: f64,
    def_block_attr: f64,
) -> ShotOutcomeProbs {
    compute_shot_probabilities_with_logit_penalty(
        shooter,
        tunables,
        all_badges,
        inp,
        def_interior_attr,
        def_block_attr,
        0.0,
    )
}

/// Evaluate the authoritative shot probabilities with an optional externally
/// derived physical imbalance penalty. The penalty is applied after player
/// skill/badge effects, so it cannot be erased or amplified by unrelated hooks.
pub fn compute_shot_probabilities_with_logit_penalty(
    shooter: &CompiledPlayerSnapshot,
    tunables: &EngineTunables,
    all_badges: &[BadgeDef],
    inp: ShotEvalInputs,
    def_interior_attr: f64,
    def_block_attr: f64,
    imbalance_logit_penalty: f64,
) -> ShotOutcomeProbs {
    let attrs = &shooter.attributes;
    let a_zone = f64::from(
        attrs[match inp.form {
            ShotForm::Layup => AttrIdx::Layup,
            ShotForm::Dunk => AttrIdx::Dunk,
            ShotForm::Floater => AttrIdx::CloseTouch,
            ShotForm::Jumper if inp.is_three => AttrIdx::ThreePoint,
            ShotForm::Jumper => AttrIdx::MidRange,
        }],
    );
    let hand_penalty = if inp.weak_hand_finish {
        match inp.form {
            ShotForm::Layup => 0.28,
            ShotForm::Floater => 0.15,
            ShotForm::Dunk | ShotForm::Jumper => 0.0,
        }
    } else {
        0.0
    };
    let a_style = f64::from(
        attrs[if inp.is_catch_and_shoot {
            AttrIdx::CatchAndShoot
        } else {
            AttrIdx::OffDribbleShot
        }],
    );
    let a_contested = f64::from(attrs[AttrIdx::ContestedShot]);
    let r_range = 6.5 + (f64::from(attrs[AttrIdx::ShotRange]) / 99.0) * 3.5;

    let bias_idx = match inp.zone {
        0 => 0,
        1 | 2 => 1,
        _ => 2,
    };
    let mut eta_clean = tunables.resolution.shot_zone_bias_3[bias_idx]
        + tunables.resolution.shot_alpha_zone * (a_zone - 75.0) / 25.0
        + tunables.resolution.shot_alpha_style * (a_style - 75.0) / 25.0
        - tunables.resolution.shot_alpha_range * (inp.dist_to_rim_m - r_range).max(0.0)
        - tunables.resolution.shot_alpha_contest
            * inp.c_geom
            * (1.0 - tunables.resolution.shot_contest_attr_relief * (a_contested / 99.0))
        - hand_penalty
        - tunables.resolution.shot_alpha_fatigue
            * inp.fatigue_penalty
            * if inp.is_three { 1.25 } else { 1.0 }
        + tunables.resolution.shot_alpha_rhythm
            * inp.rhythm_score.clamp(
                -tunables.resolution.rhythm_logit_cap,
                tunables.resolution.rhythm_logit_cap,
            );

    eta_clean += inp.assist_quality - inp.imbalance_logit_pen;
    for (hook, active) in [
        (0, inp.is_catch_and_shoot),
        (1, inp.zone == 3),
        (2, matches!(inp.form, ShotForm::Dunk | ShotForm::Layup)),
        (6, inp.clutch),
    ] {
        if active {
            eta_clean = apply_badges_for_hook(eta_clean, hook, &shooter.badge_indices, all_badges);
        }
    }

    eta_clean -= imbalance_logit_penalty.max(0.0);
    let p_make_clean = sigmoid(eta_clean).clamp(0.03, 0.94);

    // Immediate block/strip turnover probability
    let p_blk_tov = ((0.008 + 0.075 * inp.c_geom) * (def_block_attr / 99.0)).clamp(0.0, 0.22);

    // Foul given not blocked
    let draw_foul = f64::from(attrs[AttrIdx::DrawFoul]) / 99.0;
    let p_foul_given_noblk = if inp.release_foul {
        1.0
    } else {
        (tunables.referee.shooting_foul_contact_base
            * (0.4 + 0.8 * inp.c_geom)
            * (0.65 + 0.7 * draw_foul)
            * (1.0 - 0.15 * (def_interior_attr / 99.0)))
            .clamp(0.0, 0.45)
    };

    let p_make_foul = sigmoid(eta_clean - 0.85).clamp(0.02, 0.72);
    let rem = 1.0 - p_blk_tov;
    let p_foul = rem * p_foul_given_noblk;
    let p_and1 = p_foul * p_make_foul;
    let p_foul_miss = p_foul * (1.0 - p_make_foul);
    let p_clean = rem * (1.0 - p_foul_given_noblk);
    let p_clean_make = p_clean * p_make_clean;
    let p_clean_miss = p_clean * (1.0 - p_make_clean);

    let p_swish = (tunables.resolution.swish_base
        - tunables.resolution.swish_contest_slope * inp.c_geom
        + tunables.resolution.swish_zone_attr_coeff * (a_zone - 75.0) / 25.0)
        .clamp(
            tunables.resolution.swish_prob_min_max[0],
            tunables.resolution.swish_prob_min_max[1],
        );

    let p_airball = (tunables.resolution.airball_base
        + tunables.resolution.airball_contest_coeff * inp.c_geom * inp.c_geom
        + tunables.resolution.airball_range_coeff * (inp.dist_to_rim_m - r_range).max(0.0)
        - tunables.resolution.airball_attr_relief_coeff * (a_zone / 99.0))
        .clamp(
            tunables.resolution.airball_prob_min_max[0],
            tunables.resolution.airball_prob_min_max[1],
        );

    ShotOutcomeProbs {
        p_blk_tov,
        p_and1,
        p_foul_miss,
        p_clean_make,
        p_clean_miss,
        p_make_clean,
        p_swish_given_nonbank_make: p_swish,
        p_airball_given_miss: p_airball,
    }
}

#[derive(Debug)]
pub struct ShotRngContext<'a> {
    pub philox_key: [u32; 2],
    pub possession_id: u32,
    pub possession_tick: u16,
    pub counters: &'a mut [[u16; 9]; 33],
    pub canonical_actor_id: u8,
}

pub fn sample_intended_shot_outcome(
    rng: ShotRngContext<'_>,
    probs: ShotOutcomeProbs,
    tunables: &EngineTunables,
    inp: ShotEvalInputs,
) -> Result<(IntendedOutcomeClass, bool), RngBudgetExceeded> {
    let u1 = sample_u53_checked(
        rng.philox_key,
        rng.possession_id,
        rng.possession_tick,
        rng.counters,
        rng.canonical_actor_id,
        RngPurpose::ShotOutcome,
    )?;
    if !inp.release_foul && u1 < probs.p_blk_tov {
        return Ok((IntendedOutcomeClass::Blocked, false));
    }

    let u2 = sample_u53_checked(
        rng.philox_key,
        rng.possession_id,
        rng.possession_tick,
        rng.counters,
        rng.canonical_actor_id,
        RngPurpose::ShotOutcome,
    )?;

    let made = if inp.release_foul {
        u1 < probs.p_and1 / (probs.p_and1 + probs.p_foul_miss).max(1.0e-9)
    } else {
        u1 < probs.p_blk_tov + probs.p_and1 + probs.p_clean_make
    };

    if made {
        let q_bank = (inp.backboard_angle_factor * tunables.resolution.bank_make_max_prob)
            .clamp(0.0, tunables.resolution.bank_make_max_prob);
        if u2 < q_bank {
            Ok((IntendedOutcomeClass::BankMake, true))
        } else {
            let u_rem = (u2 - q_bank) / (1.0 - q_bank).max(1.0e-9);
            if u_rem < probs.p_swish_given_nonbank_make {
                Ok((IntendedOutcomeClass::Swish, true))
            } else {
                Ok((IntendedOutcomeClass::RimIn, true))
            }
        }
    } else {
        let p_ab = probs.p_airball_given_miss;
        let q_bb_only = (inp.backboard_angle_factor
            * tunables.resolution.backboard_only_miss_max_prob)
            .clamp(0.0, tunables.resolution.backboard_only_miss_max_prob);
        if u2 < p_ab {
            Ok((IntendedOutcomeClass::Airball, false))
        } else if u2 < p_ab + q_bb_only {
            Ok((IntendedOutcomeClass::BackboardOnlyMiss, false))
        } else {
            let rem = (1.0 - p_ab - q_bb_only).max(1.0e-9);
            let u_rem = (u2 - p_ab - q_bb_only) / rem;
            let q_bank_miss = (inp.backboard_angle_factor * tunables.resolution.bank_miss_max_prob)
                .clamp(0.0, tunables.resolution.bank_miss_max_prob);
            if u_rem < q_bank_miss {
                Ok((IntendedOutcomeClass::BankMiss, false))
            } else {
                Ok((IntendedOutcomeClass::RimOut, false))
            }
        }
    }
}

/// Rebound scramble candidate weighting with zero-attribute safety floor (`w0 > 0`) & underflow fallback (§7.3).
pub fn compute_rebound_weight(
    dist_to_land_m: f64,
    reb_attr: u8,
    vertical_attr: u8,
    hustle_attr: u8,
    boxout_disadvantaged: bool,
    fatigue_penalty: f64,
    tunables: &EngineTunables,
) -> f64 {
    let w = tunables.resolution.rebound_attr_weights;
    let spatial = libm::exp(-dist_to_land_m / tunables.resolution.rebound_sigma_m.max(0.25));
    let attr_term = w[0].max(1.0e-4)
        + w[1] * (reb_attr as f64 / 99.0)
        + w[2] * (vertical_attr as f64 / 99.0)
        + w[3] * (hustle_attr as f64 / 99.0) * tunables.resolution.hustle_loose_ball_scale;
    let box_mult = if boxout_disadvantaged {
        tunables.resolution.boxout_disadvantage_factor
    } else {
        1.0
    };
    let fat_mult =
        (1.0 - tunables.resolution.rebound_fatigue_penalty_coeff * fatigue_penalty).max(0.1);
    (spatial * attr_term * box_mult * fat_mult).max(0.0)
}

pub fn select_rebound_winner(
    candidates: &[(u8, u8, f64, f64)], // (slot, canonical_actor_id, weight, dist_3d)
    philox_key: [u32; 2],
    possession_id: u32,
    possession_tick: u16,
    counters: &mut [[u16; 9]; 33],
) -> Result<Option<(u8, u8)>, RngBudgetExceeded> {
    if candidates.is_empty() {
        return Ok(None);
    }
    let total_w: f64 = candidates.iter().map(|c| c.2).sum();
    if total_w < 1.0e-12 || !total_w.is_finite() {
        // Deterministic closest 3D distance, tie-break smallest canonical_actor_id
        let mut best = candidates[0];
        for &c in candidates.iter().skip(1) {
            if c.3 < best.3 || (c.3 == best.3 && c.1 < best.1) {
                best = c;
            }
        }
        return Ok(Some((best.0, best.1)));
    }
    let u = sample_u53_checked(
        philox_key,
        possession_id,
        possession_tick,
        counters,
        0xFF,
        RngPurpose::ReboundBounce,
    )?;
    let target = u * total_w;
    let mut acc = 0.0;
    for &(slot, cid, w, _) in candidates {
        acc += w;
        if target <= acc {
            return Ok(Some((slot, cid)));
        }
    }
    let last = candidates[candidates.len() - 1];
    Ok(Some((last.0, last.1)))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PassTickOutcome {
    InFlight,
    CleanSteal { stealer_slot: u8 },
    DeflectedLoose { stealer_slot: u8 },
    ArrivedClean,
    ArrivedBobbledLoose,
}

pub fn compute_pass_intercept_prob(
    passer: &CompiledPlayerSnapshot,
    defender: &CompiledPlayerSnapshot,
    dist_to_lane_m: f64,
    reach_m: f64,
    tunables: &EngineTunables,
) -> (f64, f64) {
    if dist_to_lane_m > reach_m {
        return (0.0, 0.0);
    }
    let prox = (1.0 - dist_to_lane_m / reach_m.max(0.2)).clamp(0.0, 1.0);
    let def_steal = f64::from(defender.attributes[AttrIdx::Steal]) / 99.0;
    let def_lat = f64::from(defender.attributes[AttrIdx::LateralAgility]) / 99.0;
    let pass_acc = f64::from(passer.attributes[AttrIdx::PassAccuracy]) / 99.0;
    let gamble = defender.tendencies.gamble_steal.clamp(0.0, 1.0);
    let base = tunables.resolution.steal_hazard_base
        * prox
        * (0.85 + 0.3 * gamble)
        * (0.6 + 0.8 * def_steal + 0.4 * def_lat - 0.5 * pass_acc);
    let p_clean = (base * 0.45).clamp(0.0, 0.18);
    let p_deflect = (base * 0.55).clamp(0.0, 0.22);
    (p_clean, p_deflect)
}
