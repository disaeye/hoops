use crate::{
    model::{BALL_RADIUS_M, GRAVITY_M_S2},
    PassKind,
};

pub const CHEST: u8 = PassKind::Chest as u8;
pub const BOUNCE: u8 = PassKind::Bounce as u8;
pub const LOB: u8 = PassKind::Lob as u8;
pub const OUTLET: u8 = PassKind::Outlet as u8;
pub const HANDOFF: u8 = PassKind::Handoff as u8;

/// 击地传球触地时刻占总飞行时间的比例（搭配水平摩擦保留 0.86 后，触地点落在约 60% 水平距离处）。
pub const BOUNCE_TIME_FRACTION: f64 = 0.56;
/// 击地传球触地后的水平速度保留系数（地板摩擦减速约 14%）。
pub const BOUNCE_HORIZ_RETENTION: f64 = crate::world_physics::BALL_GROUND_TANGENTIAL_KEEP;

/// 高吊传球在真实重力下的飞行拍数（0.1s/拍）：由越过防守头顶的目标弧顶反解自由落体时间。
pub fn lob_flight_ticks(start: [f64; 3], target: [f64; 3]) -> u16 {
    let dist = libm::hypot(target[0] - start[0], target[1] - start[1]);
    let apex = (2.95 + 0.09 * dist)
        .clamp(2.95, 3.95)
        .max(start[2] + 0.45)
        .max(target[2] + 0.45);
    let rise_s = libm::sqrt(2.0 * (apex - start[2]).max(0.0) / GRAVITY_M_S2);
    let fall_s = libm::sqrt(2.0 * (apex - target[2]).max(0.0) / GRAVITY_M_S2);
    ((rise_s + fall_s) * 10.0).round().clamp(8.0, 20.0) as u16
}

/// 空气阻力与越过防线的抛物线仰角约束：超 9m 长传平均水平速率随距离自然衰减，形成更高弧线而非平直激光炮。
pub fn long_pass_drag_factor(dist_m: f64) -> f64 {
    (1.0 - ((dist_m - 9.0).max(0.0) / 18.0) * 0.24).clamp(0.74, 1.0)
}

/// 依据传球类型、距离、传球人能力、通道压迫度与紧迫度解算物理可变传球速率（m/s）。
pub fn dynamic_pass_speed_mps(
    kind: u8,
    dist_m: f64,
    pass_skill: f64,
    lane_risk: f64,
    urgency: f64,
    speed_min_max: [f64; 2],
) -> f64 {
    let min_v = speed_min_max[0].max(6.0);
    let max_v = speed_min_max[1].max(min_v + 1.0);
    let skill = pass_skill.clamp(0.0, 1.0);
    let risk = lane_risk.clamp(0.0, 1.0);
    let urg = urgency.clamp(0.0, 1.0);
    // 短距离轻传更柔和，中远距离及紧迫/高传球能力传球显著提速
    let dist_u = ((dist_m - 2.2) / 11.0).clamp(0.0, 1.0);
    let base_u = (0.18 + 0.44 * dist_u + 0.22 * skill + 0.10 * risk + 0.10 * urg).clamp(0.0, 1.0);
    let long_drag = long_pass_drag_factor(dist_m);
    let chest_v = (min_v + (max_v - min_v) * base_u) * long_drag;
    match kind {
        HANDOFF => (chest_v * 0.58).clamp(5.5, 9.5),
        LOB => (chest_v * 0.64).clamp(6.5, (max_v * 0.68).max(6.5)),
        BOUNCE => (chest_v * 0.80).clamp(8.0, (max_v * 0.85).max(8.0)),
        OUTLET => {
            let [outlet_min, outlet_max] = crate::world_physics::PASS_OUTLET_SPEED_MIN_MAX;
            let outlet_v = (outlet_min + (outlet_max - outlet_min) * base_u) * long_drag;
            outlet_v.clamp(outlet_min, outlet_max)
        }
        _ => chest_v,
    }
}

/// 依据动态速率推导物理一致的飞行秒数（与 `dynamic_pass_speed_mps` 严格一致）。
pub fn dynamic_duration_s(
    kind: u8,
    start: [f64; 3],
    target: [f64; 3],
    pass_skill: f64,
    lane_risk: f64,
    urgency: f64,
    speed_min_max: [f64; 2],
) -> f64 {
    let dist = libm::hypot(target[0] - start[0], target[1] - start[1]);
    match kind {
        HANDOFF => (dist
            / dynamic_pass_speed_mps(HANDOFF, dist, pass_skill, lane_risk, urgency, speed_min_max))
        .clamp(0.15, 0.30),
        LOB => {
            let base = f64::from(lob_flight_ticks(start, target)) * 0.1;
            let skill_scale =
                1.06 - 0.12 * pass_skill.clamp(0.0, 1.0) - 0.04 * urgency.clamp(0.0, 1.0);
            (base * skill_scale).clamp(0.7, 2.0)
        }
        BOUNCE => {
            let v =
                dynamic_pass_speed_mps(BOUNCE, dist, pass_skill, lane_risk, urgency, speed_min_max);
            (dist / v).clamp(0.25, 1.5)
        }
        OUTLET => {
            let v =
                dynamic_pass_speed_mps(OUTLET, dist, pass_skill, lane_risk, urgency, speed_min_max);
            (dist / v).clamp(0.35, 2.2)
        }
        _ => {
            let v =
                dynamic_pass_speed_mps(CHEST, dist, pass_skill, lane_risk, urgency, speed_min_max);
            (dist / v).clamp(0.20, 1.8)
        }
    }
}

/// 在未显式传入飞行时长时，依据传球类型与距离推导物理一致的默认飞行秒数。
pub fn default_duration_s(kind: u8, start: [f64; 3], target: [f64; 3]) -> f64 {
    dynamic_duration_s(kind, start, target, 0.65, 0.25, 0.20, [11.0, 18.5])
}

/// 真实重力约束下的传球三维位置：
/// - 空中直传/长传/高吊/手递手：恒定重力加速度 z'' = -g 的精确弹道；
/// - 击地传球：前后两段均满足 z'' = -g，并在触地瞬间发生地板摩擦导致的水平减速。
pub fn position_at(
    kind: u8,
    start: [f64; 3],
    target: [f64; 3],
    fraction: f64,
    duration_s: f64,
) -> [f64; 3] {
    let t = fraction.clamp(0.0, 1.0);
    let dur = duration_s.max(0.05);
    if kind == BOUNCE {
        let denom = BOUNCE_TIME_FRACTION + BOUNCE_HORIZ_RETENTION * (1.0 - BOUNCE_TIME_FRACTION);
        if t <= BOUNCE_TIME_FRACTION {
            let s = t / denom;
            let u = t / BOUNCE_TIME_FRACTION;
            let t1 = BOUNCE_TIME_FRACTION * dur;
            let z = start[2]
                + (BALL_RADIUS_M - start[2]) * u
                + 0.5 * GRAVITY_M_S2 * t1 * t1 * u * (1.0 - u);
            [
                start[0] + (target[0] - start[0]) * s,
                start[1] + (target[1] - start[1]) * s,
                z.max(BALL_RADIUS_M),
            ]
        } else {
            let s = (BOUNCE_TIME_FRACTION + BOUNCE_HORIZ_RETENTION * (t - BOUNCE_TIME_FRACTION))
                / denom;
            let u = (t - BOUNCE_TIME_FRACTION) / (1.0 - BOUNCE_TIME_FRACTION);
            let t2 = (1.0 - BOUNCE_TIME_FRACTION) * dur;
            let z = BALL_RADIUS_M
                + (target[2] - BALL_RADIUS_M) * u
                + 0.5 * GRAVITY_M_S2 * t2 * t2 * u * (1.0 - u);
            [
                start[0] + (target[0] - start[0]) * s,
                start[1] + (target[1] - start[1]) * s,
                z.max(BALL_RADIUS_M),
            ]
        }
    } else {
        let x = start[0] + (target[0] - start[0]) * t;
        let y = start[1] + (target[1] - start[1]) * t;
        let z =
            start[2] + (target[2] - start[2]) * t + 0.5 * GRAVITY_M_S2 * dur * dur * t * (1.0 - t);
        [x, y, z.max(BALL_RADIUS_M)]
    }
}

pub fn position(kind: u8, start: [f64; 3], target: [f64; 3], fraction: f64) -> [f64; 3] {
    position_at(
        kind,
        start,
        target,
        fraction,
        default_duration_s(kind, start, target),
    )
}

/// 与 `position_at` 严格一致的解析三维速度向量（m/s）。
pub fn velocity(
    kind: u8,
    start: [f64; 3],
    target: [f64; 3],
    fraction: f64,
    duration_s: f64,
) -> [f64; 3] {
    assert!(duration_s > 0.0);
    let t = fraction.clamp(0.0, 1.0);
    let dur = duration_s.max(0.05);
    if kind == BOUNCE {
        let denom = BOUNCE_TIME_FRACTION + BOUNCE_HORIZ_RETENTION * (1.0 - BOUNCE_TIME_FRACTION);
        if t < BOUNCE_TIME_FRACTION {
            let u = t / BOUNCE_TIME_FRACTION;
            let t1 = BOUNCE_TIME_FRACTION * dur;
            let vx = (target[0] - start[0]) / (denom * dur);
            let vy = (target[1] - start[1]) / (denom * dur);
            let vz = (BALL_RADIUS_M - start[2]) / t1 + 0.5 * GRAVITY_M_S2 * t1 * (1.0 - 2.0 * u);
            [vx, vy, vz]
        } else {
            let u = (t - BOUNCE_TIME_FRACTION) / (1.0 - BOUNCE_TIME_FRACTION);
            let t2 = (1.0 - BOUNCE_TIME_FRACTION) * dur;
            let vx = BOUNCE_HORIZ_RETENTION * (target[0] - start[0]) / (denom * dur);
            let vy = BOUNCE_HORIZ_RETENTION * (target[1] - start[1]) / (denom * dur);
            let vz = (target[2] - BALL_RADIUS_M) / t2 + 0.5 * GRAVITY_M_S2 * t2 * (1.0 - 2.0 * u);
            [vx, vy, vz]
        }
    } else {
        let vx = (target[0] - start[0]) / dur;
        let vy = (target[1] - start[1]) / dur;
        let vz = (target[2] - start[2]) / dur + 0.5 * GRAVITY_M_S2 * dur * (1.0 - 2.0 * t);
        [vx, vy, vz]
    }
}

/// 返回防守人最接近球路时的水平距离、球高和朝向余弦。
pub fn lane_sample(
    defender: (f64, f64),
    facing: f64,
    start: [f64; 3],
    end: [f64; 3],
) -> (f64, f64, f64) {
    lane_sample_trajectory(defender, facing, start, end, CHEST, 0.0, 1.0)
}

pub fn lane_sample_trajectory(
    defender: (f64, f64),
    facing: f64,
    start: [f64; 3],
    end: [f64; 3],
    kind: u8,
    fraction_start: f64,
    fraction_end: f64,
) -> (f64, f64, f64) {
    let (dx, dy) = (end[0] - start[0], end[1] - start[1]);
    let len_sq = dx * dx + dy * dy;
    let t = if len_sq > 1.0e-9 {
        (((defender.0 - start[0]) * dx + (defender.1 - start[1]) * dy) / len_sq).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let fraction = fraction_start + (fraction_end - fraction_start) * t;
    let point = position(kind, start, end, fraction);
    (
        libm::hypot(point[0] - defender.0, point[1] - defender.1),
        point[2],
        facing_cos(defender, facing, point),
    )
}

pub fn facing_cos(player: (f64, f64), facing: f64, ball: [f64; 3]) -> f64 {
    let (x, y) = (ball[0] - player.0, ball[1] - player.1);
    let distance = libm::hypot(x, y);
    if distance > 1.0e-6 {
        (x * libm::cos(facing) + y * libm::sin(facing)) / distance
    } else {
        1.0
    }
}

/// 传球飞行中的一段球路采样区间：球路种类、起终点、真实总时长与归一化区间
#[derive(Debug, Clone, Copy)]
pub struct PassSpan {
    pub kind: u8,
    pub start: [f64; 3],
    pub target: [f64; 3],
    pub duration_s: f64,
    pub fraction_start: f64,
    pub fraction_end: f64,
}

impl PassSpan {
    fn sample_fractions(self) -> impl Iterator<Item = f64> {
        (0..4).map(move |index| {
            self.fraction_start
                + (self.fraction_end - self.fraction_start) * (f64::from(index) + 0.5) / 4.0
        })
    }
}

pub fn interception_sample(
    defender: (f64, f64),
    facing: f64,
    base_z: f64,
    max_z: f64,
    reach_m: f64,
    cone_cos: f64,
    span: PassSpan,
) -> Option<(f64, [f64; 3], f64)> {
    let mut best = None;
    for fraction in span.sample_fractions() {
        let point = position_at(
            span.kind,
            span.start,
            span.target,
            fraction,
            span.duration_s,
        );
        let distance = libm::hypot(point[0] - defender.0, point[1] - defender.1);
        if distance > reach_m
            || !(base_z..=max_z).contains(&point[2])
            || facing_cos(defender, facing, point) < cone_cos
        {
            continue;
        }
        if best.is_none_or(|(best_distance, _, _)| distance < best_distance) {
            best = Some((distance, point, fraction));
        }
    }
    best
}

/// 接球人主动迎球并在飞行路径中提前截住来球的采样判定。
pub fn receiver_early_catch_sample(
    receiver: (f64, f64),
    min_z: f64,
    max_z: f64,
    reach_m: f64,
    min_fraction: f64,
    span: PassSpan,
) -> Option<([f64; 3], f64)> {
    let mut best: Option<(f64, [f64; 3], f64)> = None;
    for fraction in span.sample_fractions() {
        if fraction < min_fraction {
            continue;
        }
        let point = position_at(
            span.kind,
            span.start,
            span.target,
            fraction,
            span.duration_s,
        );
        let distance = libm::hypot(point[0] - receiver.0, point[1] - receiver.1);
        if distance > reach_m || !(min_z..=max_z).contains(&point[2]) {
            continue;
        }
        if best.is_none_or(|(best_distance, _, _)| distance < best_distance) {
            best = Some((distance, point, fraction));
        }
    }
    best.map(|(_, point, fraction)| (point, fraction))
}

pub fn kick_sample(
    defender: (f64, f64),
    grounded: bool,
    span: PassSpan,
) -> Option<([f64; 3], f64)> {
    if !grounded {
        return None;
    }
    span.sample_fractions().find_map(|fraction| {
        let point = position_at(
            span.kind,
            span.start,
            span.target,
            fraction,
            span.duration_s,
        );
        (point[2] <= 0.65 && libm::hypot(point[0] - defender.0, point[1] - defender.1) <= 0.38)
            .then_some((point, fraction))
    })
}

pub fn deflect_velocity(
    ball_velocity: [f64; 3],
    defender_velocity: [f64; 3],
    normal: [f64; 3],
) -> [f64; 3] {
    let mut length = libm::sqrt(normal.iter().map(|v| v * v).sum::<f64>());
    let mut unit = normal;
    if length <= 1.0e-9 {
        unit = core::array::from_fn(|i| defender_velocity[i] - ball_velocity[i]);
        length = libm::sqrt(unit.iter().map(|v| v * v).sum::<f64>());
        if length <= 1.0e-9 {
            unit = [0.0, 1.0, 0.0];
            length = 1.0;
        }
    }
    let unit = unit.map(|v| v / length);
    let relative = core::array::from_fn::<_, 3, _>(|i| ball_velocity[i] - defender_velocity[i]);
    let normal_speed = relative.iter().zip(unit).map(|(v, n)| v * n).sum::<f64>();
    if normal_speed >= 0.0 {
        return ball_velocity;
    }
    let normal_component = core::array::from_fn::<_, 3, _>(|i| unit[i] * normal_speed);
    core::array::from_fn(|i| {
        defender_velocity[i]
            + normal_component[i] * -0.42
            + (relative[i] - normal_component[i]) * 0.72
    })
}

pub fn catch_loss_probability(
    hands: u8,
    pass_speed_m_s: f64,
    nearest_defender_distance_m: f64,
    bobbled: bool,
) -> f64 {
    let lack_of_control = 1.0 - f64::from(hands.min(99)) / 99.0;
    let speed_stress = ((pass_speed_m_s - 8.0).max(0.0) / 18.0).clamp(0.0, 1.0);
    let pressure = ((1.5 - nearest_defender_distance_m).max(0.0) / 1.5).clamp(0.0, 1.0);
    (0.002
        + 0.045 * lack_of_control * lack_of_control
        + 0.08 * speed_stress * speed_stress
        + 0.055 * pressure * pressure
        + if bobbled {
            bobble_catch_loss_delta(hands)
        } else {
            0.0
        })
    .clamp(0.0, 0.85)
}

/// Physical extra catch-loss / bobble probability for long, high-arc, or moving-target passes.
/// Shared single source of truth between L2 execution (`pass_flight.rs`) and L3 evaluation (`on_ball.rs`).
pub fn long_pass_catch_loss_extra(
    pass_dist_m: f64,
    passer_accuracy: u8,
    receiver_hands: u8,
    receiver_speed_m_s: f64,
    is_lob: bool,
) -> f64 {
    let dist_excess = ((pass_dist_m - 6.5).max(0.0) / 14.0).clamp(0.0, 1.5);
    let passer_err = 1.0 - f64::from(passer_accuracy.min(99)) / 120.0;
    let recv_err = 1.0 - f64::from(receiver_hands.min(99)) / 120.0;
    let disp_loss = dist_excess * (0.045 + 0.14 * passer_err + 0.16 * recv_err);
    let move_stress = ((receiver_speed_m_s - 2.0).max(0.0) / 5.0).clamp(0.0, 1.0);
    let move_loss = if pass_dist_m > 6.5 {
        move_stress * dist_excess.min(1.0) * (0.03 + 0.06 * recv_err)
    } else {
        0.0
    };
    let lob_loss = if is_lob {
        0.035 + 0.04 * dist_excess.min(1.0)
    } else {
        0.0
    };
    (disp_loss + move_loss + lob_loss).clamp(0.0, 0.40)
}

/// Physical extra catch-loss / bobble probability when a pass hits a teammate currently braced in a
/// `SetScreen` posture (arms locked across torso absorbing screen contact, not catch-ready).
/// Shared SSOT between L2 catch settlement (`pass_flight.rs`) and L3 pass evaluation (`on_ball.rs`).
#[inline]
pub fn screen_bracing_catch_loss(is_bracing_screen: bool) -> f64 {
    if is_bracing_screen {
        0.30
    } else {
        0.0
    }
}

/// Extra catch-loss probability contributed by a bobbled pass (`will_bobble = true`).
/// Shared SSOT between L2 release pressure sampling (`motor.rs`) and catch settlement (`catch_loss_probability`).
#[inline]
pub fn bobble_catch_loss_delta(hands: u8) -> f64 {
    let lack_of_control = 1.0 - f64::from(hands.min(99)) / 99.0;
    0.08 + 0.52 * lack_of_control
}

/// Defender reach/width bonus (m) relative to a standard perimeter frame (1.03m reach, 0.25m shoulder half-width).
/// Shared SSOT between L2 pass release (`motor.rs`) and L3 rim-corridor scan (`on_ball.rs`).
#[inline]
pub fn defender_reach_bonus_m(reach_radius_m: f64, shoulder_half_width_m: f64) -> f64 {
    ((reach_radius_m - 1.03) * 0.55 + (shoulder_half_width_m - 0.25) * 0.80).clamp(-0.12, 0.24)
}

/// Close-defender pressure radius (m) incorporating defender wingspan and shoulder width.
/// Shared SSOT between L2 pass release (`motor.rs`) and L3 rim-corridor scan (`shared.rs`).
#[inline]
pub fn close_defender_radius_m(reach_bonus_m: f64) -> f64 {
    1.85 + reach_bonus_m * 0.65
}

/// Physical extra catch-loss / deflection-bobble probability caused by on-ball defensive pressure
/// at the passer's release point (tight closeout/chest pressure or double-team crowding narrows
/// the release window and degrades pass accuracy).
/// Shared SSOT between L2 pass release (`motor.rs`) and L3 pass evaluation (`on_ball.rs`).
pub fn passer_pressure_loss_extra(
    passer_accuracy: u8,
    passer_vision: u8,
    nearest_onball_def_m: f64,
    close_def_count: u8,
) -> f64 {
    let proximity = ((1.10 - nearest_onball_def_m) / 0.65).clamp(0.0, 1.0);
    let crowd = f64::from(close_def_count.saturating_sub(1)).min(2.0) * 0.45;
    let raw_pressure = (proximity + crowd).clamp(0.0, 1.6);
    if raw_pressure <= 0.0 {
        return 0.0;
    }
    let skill = (0.55 * f64::from(passer_accuracy.min(99))
        + 0.45 * f64::from(passer_vision.min(99)))
        / 99.0;
    let skill_damp = 1.15 - 0.55 * skill;
    (raw_pressure * 0.085 * skill_damp).clamp(0.0, 0.22)
}

/// Shared SSOT coupling between L2 release-time `will_bobble` probability (`motor.rs`) and L3
/// expected catch-loss (`on_ball.rs`). Returns `(bobble_prob, expected_catch_loss)` such that
/// `expected_catch_loss == bobble_prob * bobble_catch_loss_delta(target_hands)` identically
/// across all `target_hands` values (including elite `HandsCatch = 99`).
#[inline]
pub fn passer_pressure_bobble_prob_and_loss(
    passer_accuracy: u8,
    passer_vision: u8,
    target_hands: u8,
    nearest_onball_def_m: f64,
    close_def_count: u8,
) -> (f64, f64) {
    let raw_loss = passer_pressure_loss_extra(
        passer_accuracy,
        passer_vision,
        nearest_onball_def_m,
        close_def_count,
    );
    if raw_loss <= 0.0 {
        return (0.0, 0.0);
    }
    let bobble_delta = bobble_catch_loss_delta(target_hands);
    let bobble_prob = (raw_loss / bobble_delta).clamp(0.0, 1.0);
    (bobble_prob, bobble_prob * bobble_delta)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pass_forms_follow_newtonian_gravity_and_bounce_friction() {
        let start = [0.0, 0.0, 1.4];
        let target = [8.0, 0.0, 1.35];
        let bounce_dur = default_duration_s(BOUNCE, start, target);
        let bounce_pt = position_at(BOUNCE, start, target, BOUNCE_TIME_FRACTION, bounce_dur);
        assert!((bounce_pt[2] - BALL_RADIUS_M).abs() < 1.0e-12);
        // Bounce point occurs beyond midpoint horizontally because post-bounce speed drops by friction
        assert!(bounce_pt[0] > 4.6 && bounce_pt[0] < 5.0);

        // Verify exact vertical acceleration z'' = -GRAVITY_M_S2 on all airborne passes
        let chest_dur = 0.6;
        let v_a = velocity(CHEST, start, target, 0.2, chest_dur);
        let v_b = velocity(CHEST, start, target, 0.7, chest_dur);
        let az = (v_b[2] - v_a[2]) / ((0.7 - 0.2) * chest_dur);
        assert!((az + GRAVITY_M_S2).abs() < 1.0e-9);

        // Verify bounce pass slows horizontally after floor impact and obeys gravity on both legs
        let vb_pre = velocity(BOUNCE, start, target, 0.25, bounce_dur);
        let vb_post = velocity(BOUNCE, start, target, 0.80, bounce_dur);
        assert!((vb_post[0] / vb_pre[0] - BOUNCE_HORIZ_RETENTION).abs() < 1.0e-9);

        // Verify lob clears defenders over 3.5m with gravity-consistent flight duration
        assert!(position(LOB, start, target, 0.5)[2] > 3.2);
        assert!(position(HANDOFF, start, target, 0.5)[2] < position(CHEST, start, target, 0.5)[2]);

        for kind in [CHEST, BOUNCE, LOB, OUTLET, HANDOFF] {
            let dur = default_duration_s(kind, start, target);
            for (a, b) in position_at(kind, start, target, 1.0, dur)
                .into_iter()
                .zip(target)
            {
                assert!((a - b).abs() < 1.0e-12);
            }
            for t in [0.30, 0.82] {
                let h = 1.0e-6;
                let before = position_at(kind, start, target, t - h, dur);
                let after = position_at(kind, start, target, t + h, dur);
                let analytical = velocity(kind, start, target, t, dur);
                for i in 0..3 {
                    let numeric = (after[i] - before[i]) / (2.0 * h * dur);
                    assert!((numeric - analytical[i]).abs() < 1.0e-5);
                }
            }
        }
        let (d, height, facing) =
            lane_sample((1.0, 1.0), -core::f64::consts::FRAC_PI_2, start, target);
        assert!((d - 1.0).abs() < 1.0e-12 && facing > 0.99);
        let chest_default_dur = default_duration_s(CHEST, start, target);
        let pass_fraction = 0.125;
        let expected_height = start[2]
            + (target[2] - start[2]) * pass_fraction
            + 0.5
                * GRAVITY_M_S2
                * chest_default_dur
                * chest_default_dur
                * pass_fraction
                * (1.0 - pass_fraction);
        assert!((height - expected_height).abs() < 1.0e-12);
        let (_, lob_height, _) = lane_sample_trajectory(
            (4.0, 0.0),
            -core::f64::consts::FRAC_PI_2,
            start,
            target,
            LOB,
            0.0,
            1.0,
        );
        assert!(lob_height > 3.2);
        assert!(facing_cos((1.0, 1.0), core::f64::consts::FRAC_PI_2, start) < 0.0);
    }

    #[test]
    fn interception_and_early_catch_require_geometry_constraints() {
        let start = [0.0, 0.0, 1.4];
        let target = [8.0, 0.0, 1.35];
        let span = |kind: u8| PassSpan {
            kind,
            start,
            target,
            duration_s: default_duration_s(kind, start, target),
            fraction_start: 0.0,
            fraction_end: 1.0,
        };
        let chest = |defender: (f64, f64), facing: f64, reach: f64| {
            interception_sample(defender, facing, 0.6, 2.3, reach, 0.4, span(CHEST))
        };
        assert!(chest((4.0, 0.8), core::f64::consts::FRAC_PI_2, 1.3).is_none());
        assert!(chest((4.0, 0.8), -core::f64::consts::FRAC_PI_2, 1.3).is_some());
        assert!(chest((4.0, 0.0), 0.0, 0.5).is_none());
        assert!(chest((4.0, 0.0), 0.0, 1.0).is_some());
        assert!(interception_sample((4.0, 0.0), 0.0, 0.6, 2.3, 1.0, 0.4, span(LOB)).is_none());
        assert!(interception_sample((4.0, 0.0), 0.0, 0.6, 5.0, 1.0, 0.4, span(LOB)).is_some());
        assert!(kick_sample((5.2, 0.0), true, span(BOUNCE)).is_some());
        assert!(kick_sample((5.2, 0.0), false, span(BOUNCE)).is_none());
        // Receiver stepping into the pass lane at x=6.0 can catch early
        assert!(
            receiver_early_catch_sample((5.2, 0.2), 0.45, 2.4, 1.0, 0.5, span(CHEST)).is_some()
        );
        assert!(
            receiver_early_catch_sample((2.0, 0.2), 0.45, 2.4, 1.0, 0.5, span(CHEST)).is_none()
        );
    }

    #[test]
    fn deflection_reflects_normal_and_scales_tangent() {
        let velocity = deflect_velocity([4.0, 2.0, 0.0], [1.0, 0.0, 0.0], [-1.0, 0.0, 0.0]);
        assert!((velocity[0] - (-0.26)).abs() < 1.0e-12);
        assert!((velocity[1] - 1.44).abs() < 1.0e-12);
        assert_eq!(
            deflect_velocity([-1.0, 2.0, 0.0], [0.0; 3], [-1.0, 0.0, 0.0]),
            [-1.0, 2.0, 0.0]
        );
        assert_eq!(deflect_velocity([0.0; 3], [0.0; 3], [0.0; 3]), [0.0; 3]);
    }

    #[test]
    fn catch_loss_depends_on_hands_speed_pressure_and_bobble() {
        let low_hands = catch_loss_probability(55, 10.0, 3.0, false);
        let high_hands = catch_loss_probability(90, 10.0, 3.0, false);
        assert!(low_hands > high_hands);
        assert!(
            catch_loss_probability(75, 18.0, 3.0, false)
                > catch_loss_probability(75, 10.0, 3.0, false)
        );
        assert!(
            catch_loss_probability(75, 10.0, 0.5, false)
                > catch_loss_probability(75, 10.0, 3.0, false)
        );
        assert!(
            catch_loss_probability(75, 10.0, 3.0, true)
                > catch_loss_probability(75, 10.0, 3.0, false)
        );
    }

    #[test]
    fn dynamic_pass_speed_varies_with_context_and_respects_bounds() {
        let bounds = [11.0, 18.5];
        let short_slow = dynamic_pass_speed_mps(CHEST, 3.0, 0.55, 0.0, 0.0, bounds);
        let long_urgent = dynamic_pass_speed_mps(OUTLET, 16.0, 0.92, 0.35, 0.90, bounds);
        let handoff = dynamic_pass_speed_mps(HANDOFF, 2.0, 0.80, 0.0, 0.0, bounds);
        let chest_same = dynamic_pass_speed_mps(CHEST, 9.0, 0.80, 0.2, 0.2, bounds);
        let lob = dynamic_pass_speed_mps(LOB, 9.0, 0.80, 0.2, 0.2, bounds);
        assert!(short_slow < long_urgent, "long urgent outlet ({long_urgent}) must be faster than short chest pass ({short_slow})");
        assert!(
            handoff < short_slow,
            "handoff ({handoff}) must be slower than chest pass ({short_slow})"
        );
        assert!(
            lob < chest_same,
            "lob ({lob}) must be slower than chest pass ({chest_same}) at identical inputs"
        );
        assert!(
            long_urgent <= bounds[1] + 1.0e-6,
            "speed must respect upper bound"
        );

        let d_short = dynamic_duration_s(
            CHEST,
            [0.0, 0.0, 1.4],
            [3.0, 0.0, 1.4],
            0.65,
            0.0,
            0.0,
            bounds,
        );
        let d_long = dynamic_duration_s(
            OUTLET,
            [0.0, 0.0, 1.4],
            [16.0, 0.0, 1.4],
            0.90,
            0.2,
            0.8,
            bounds,
        );
        assert!(
            d_short < d_long,
            "longer pass must take more flight time ({d_short} vs {d_long})"
        );
    }
    #[test]
    fn long_pass_catch_loss_scales_with_distance_accuracy_hands_speed_and_lob() {
        let short = long_pass_catch_loss_extra(5.0, 80, 80, 1.0, false);
        let mid_skip = long_pass_catch_loss_extra(10.0, 80, 80, 1.0, false);
        let long_lob = long_pass_catch_loss_extra(13.0, 70, 65, 4.5, true);
        let elite_catch = long_pass_catch_loss_extra(13.0, 95, 95, 1.0, false);
        assert_eq!(short, 0.0);
        assert!(mid_skip > short);
        assert!(long_lob > elite_catch);
        assert!(long_lob > mid_skip);
    }

    #[test]
    fn screen_bracing_catch_loss_applies_only_when_bracing() {
        assert_eq!(screen_bracing_catch_loss(false), 0.0);
        assert!(screen_bracing_catch_loss(true) >= 0.25);
        assert!(screen_bracing_catch_loss(true) <= 0.40);
    }

    #[test]
    fn passer_pressure_loss_scales_with_proximity_crowding_and_skill() {
        let open = passer_pressure_loss_extra(75, 75, 2.0, 1);
        let tight_single = passer_pressure_loss_extra(75, 75, 0.55, 1);
        let tight_double = passer_pressure_loss_extra(75, 75, 0.55, 2);
        let elite_tight = passer_pressure_loss_extra(95, 95, 0.55, 1);
        let weak_tight = passer_pressure_loss_extra(55, 55, 0.55, 1);
        assert_eq!(open, 0.0);
        assert!(tight_single > open);
        assert!(tight_double > tight_single);
        assert!(weak_tight > tight_single);
        assert!(tight_single > elite_tight);
        let (p_bob_99, exp_99) = passer_pressure_bobble_prob_and_loss(55, 55, 99, 0.45, 3);
        assert!((exp_99 - p_bob_99 * bobble_catch_loss_delta(99)).abs() < 1.0e-12);
        assert!(exp_99 <= bobble_catch_loss_delta(99) + 1.0e-12);
    }
}
