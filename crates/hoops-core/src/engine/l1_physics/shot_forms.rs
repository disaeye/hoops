//! Choose a physically reachable finish without changing shot or replay schemas.
use crate::enums::PlayerActionState;
use crate::model::{BALL_RADIUS_M, GRAVITY_M_S2};
use crate::physics::CourtGeometry;
use crate::resolve::{shot_form_in_context, ShotForm};
use crate::{CompiledPlayerSnapshot, PlayerRuntimeState};

const DUNK_REACH_M: f64 = 0.90;
const DUNK_FORWARD_HAND_M: f64 = 0.36;
const LAYUP_FORWARD_HAND_M: f64 = 0.30;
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
    let vertical = f64::from(shooter.attributes[crate::AttrIdx::Vertical]) / 99.0;
    match form {
        ShotForm::Dunk => 3.0 + 1.5 * vertical,
        _ => 2.2 + 1.35 * vertical,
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
        ShotForm::Layup => LAYUP_FORWARD_HAND_M.min(d * 0.60),
        _ => 0.0,
    };
    let f = hand / d.max(1.0e-6);
    [
        p.x_m + f * dx,
        p.y_m + f * dy,
        release_height(shooter, p.z_m, form),
    ]
}
