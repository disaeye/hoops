//! Choose a physically reachable finish without changing shot or replay schemas.
use crate::enums::PlayerActionState;
use crate::model::{BALL_RADIUS_M, GRAVITY_M_S2, RIM_RADIUS_M};
use crate::physics::CourtGeometry;
use crate::resolve::{shot_form_in_context, ShotForm};
use crate::{CompiledPlayerSnapshot, PlayerRuntimeState};

const DUNK_REACH_M: f64 = 0.90;
const DUNK_FORWARD_HAND_M: f64 = 0.36;
const LAYUP_FORWARD_HAND_M: f64 = 0.30;
const LAYUP_MIN_RIM_CLEARANCE_M: f64 = RIM_RADIUS_M + BALL_RADIUS_M + 0.16;
const DUNK_CLEARANCE_M: f64 = 0.02;

fn release_height(shooter: &CompiledPlayerSnapshot, lift: f64, form: ShotForm) -> f64 {
    let upper_finish = match form {
        ShotForm::Dunk => 0.22,
        ShotForm::Layup => 0.20,
        ShotForm::Floater => 0.24,
        ShotForm::Jumper => 0.12,
    };
    shooter.physical.shot_release_base_z_m() + lift + upper_finish
}

pub(in crate::engine) fn shot_takeoff(shooter: &CompiledPlayerSnapshot, form: ShotForm) -> f64 {
    let vert_attr = shooter.attributes[crate::AttrIdx::Vertical];
    match form {
        ShotForm::Dunk => crate::world_physics::takeoff_vz_for_height_m(
            crate::world_physics::max_vert_m(vert_attr),
        ),
        _ => crate::world_physics::takeoff_vz_for_height_m(
            crate::world_physics::no_step_vert_m(vert_attr) * 0.65,
        ),
    }
}

pub(in crate::engine) fn shot_takeoff_for_action(
    shooter: &CompiledPlayerSnapshot,
    action: PlayerActionState,
) -> f64 {
    let form = if action == PlayerActionState::Dunk {
        ShotForm::Dunk
    } else {
        ShotForm::Jumper
    };
    shot_takeoff(shooter, form)
}

pub(in crate::engine) fn field_goal_form(
    shooter: &CompiledPlayerSnapshot,
    p: &PlayerRuntimeState,
    geom: &CourtGeometry,
    dir: f64,
    lift_m: f64,
    is_catch_and_shoot: bool,
) -> ShotForm {
    let rim = geom.rim_xy(dir);
    let (dx, dy) = (rim.0 - p.x_m, rim.1 - p.y_m);
    let distance = libm::hypot(dx, dy);
    let is_post_up = p.action_state == PlayerActionState::PostBackdown;
    let candidate = shot_form_in_context(shooter, distance, p.y_m, is_catch_and_shoot, is_post_up);
    if candidate != ShotForm::Dunk {
        return candidate;
    }
    let front = dx * dir;
    let toward = libm::cos(p.facing_rad) * dx + libm::sin(p.facing_rad) * dy;
    if !(0.10..=DUNK_REACH_M).contains(&front)
        || distance > DUNK_REACH_M
        || toward < distance * 0.55
        || release_height(shooter, lift_m, candidate)
            < geom.rim_height_m + BALL_RADIUS_M + DUNK_CLEARANCE_M
    {
        ShotForm::Layup
    } else {
        candidate
    }
}

#[allow(dead_code)]
pub(in crate::engine) fn planned_field_goal_form(
    shooter: &CompiledPlayerSnapshot,
    p: &PlayerRuntimeState,
    geom: &CourtGeometry,
    dir: f64,
    dunk_windup_ticks: f64,
    is_catch_and_shoot: bool,
) -> ShotForm {
    let t = 0.1 * dunk_windup_ticks;
    let lift = if p.z_m <= 0.02 && p.vz_m_s <= 0.0 {
        (shot_takeoff(shooter, ShotForm::Dunk) * t - 0.5 * GRAVITY_M_S2 * t * t).max(0.0)
    } else {
        p.z_m
    };
    field_goal_form(shooter, p, geom, dir, lift, is_catch_and_shoot)
}

pub(in crate::engine) fn field_goal_release(
    shooter: &CompiledPlayerSnapshot,
    p: &PlayerRuntimeState,
    rim: (f64, f64),
    form: ShotForm,
) -> [f64; 3] {
    let (dx, dy) = (rim.0 - p.x_m, rim.1 - p.y_m);
    let d = libm::hypot(dx, dy);
    let hand = match form {
        ShotForm::Dunk => DUNK_FORWARD_HAND_M.min(d * 0.68),
        ShotForm::Layup => LAYUP_FORWARD_HAND_M
            .min((d - LAYUP_MIN_RIM_CLEARANCE_M).max(0.0))
            .min(d * 0.60),
        _ => 0.0,
    };
    let f = hand / d.max(1.0e-6);
    [
        p.x_m + f * dx,
        p.y_m + f * dy,
        release_height(shooter, p.z_m, form),
    ]
}

#[cfg(test)]
mod layup_clearance_tests {
    use super::*;

    #[test]
    fn layup_release_stays_outside_rim_cylinder_while_extending_from_mid_drive() {
        let spec = crate::test_common::make_init_spec_with_ruleset(
            42,
            crate::config_ir::RuleSet::nba_default(),
            "home",
            "away",
            12,
        );
        let shooter = &spec.home_team.players[0];
        let rim = (12.7254, 0.0);

        // Close-in layup (0.65m from rim): clamped so ball stays at >= LAYUP_MIN_RIM_CLEARANCE_M.
        let p_close = PlayerRuntimeState {
            x_m: rim.0 - 0.65,
            y_m: 0.0,
            ..Default::default()
        };
        let rel_close = field_goal_release(shooter, &p_close, rim, ShotForm::Layup);
        let d_close = libm::hypot(rim.0 - rel_close[0], rim.1 - rel_close[1]);
        assert!(
            d_close >= LAYUP_MIN_RIM_CLEARANCE_M - 1e-6,
            "close layup release must remain outside rim cylinder (got {d_close:.3}m)"
        );

        // Driving layup (1.20m from rim): gets full 0.30m forward extension.
        let p_drive = PlayerRuntimeState {
            x_m: rim.0 - 1.20,
            y_m: 0.0,
            ..Default::default()
        };
        let rel_drive = field_goal_release(shooter, &p_drive, rim, ShotForm::Layup);
        let d_drive = libm::hypot(rim.0 - rel_drive[0], rim.1 - rel_drive[1]);
        assert!((d_drive - 0.90).abs() < 1e-6);
    }
}
