use crate::{model::BALL_RADIUS_M, PassKind};

pub const CHEST: u8 = PassKind::Chest as u8;
pub const BOUNCE: u8 = PassKind::Bounce as u8;
pub const LOB: u8 = PassKind::Lob as u8;
pub const OUTLET: u8 = PassKind::Outlet as u8;
pub const HANDOFF: u8 = PassKind::Handoff as u8;
const BOUNCE_FRACTION: f64 = 0.66;

pub fn position(kind: u8, start: [f64; 3], target: [f64; 3], fraction: f64) -> [f64; 3] {
    let t = fraction.clamp(0.0, 1.0);
    let x = start[0] + (target[0] - start[0]) * t;
    let y = start[1] + (target[1] - start[1]) * t;
    let linear_z = start[2] + (target[2] - start[2]) * t;
    let arc = |apex: f64| {
        let rise = libm::sqrt((apex - start[2]).max(0.0));
        let fall = libm::sqrt((apex - target[2]).max(0.0));
        let delta = rise + fall;
        apex - (rise - delta * t) * (rise - delta * t)
    };
    let z = match kind {
        BOUNCE if t <= BOUNCE_FRACTION => {
            start[2] + (BALL_RADIUS_M - start[2]) * (t / BOUNCE_FRACTION)
        }
        BOUNCE => {
            BALL_RADIUS_M
                + (target[2] - BALL_RADIUS_M) * ((t - BOUNCE_FRACTION) / (1.0 - BOUNCE_FRACTION))
        }
        LOB => arc(
            (3.2 + 0.18 * libm::hypot(target[0] - start[0], target[1] - start[1]))
                .clamp(3.2, 5.0)
                .max(start[2])
                .max(target[2]),
        ),
        OUTLET => linear_z + 2.8 * t * (1.0 - t),
        HANDOFF => linear_z,
        _ => linear_z + 0.56 * t * (1.0 - t),
    };
    [x, y, z]
}

pub fn velocity(
    kind: u8,
    start: [f64; 3],
    target: [f64; 3],
    fraction: f64,
    duration_s: f64,
) -> [f64; 3] {
    assert!(duration_s > 0.0);
    let t = fraction.clamp(0.0, 1.0);
    let linear = target[2] - start[2];
    let (base, extra) = match kind {
        BOUNCE if t < BOUNCE_FRACTION => (0.0, (BALL_RADIUS_M - start[2]) / BOUNCE_FRACTION),
        BOUNCE => (0.0, (target[2] - BALL_RADIUS_M) / (1.0 - BOUNCE_FRACTION)),
        LOB => {
            let apex = (3.2 + 0.18 * libm::hypot(target[0] - start[0], target[1] - start[1]))
                .clamp(3.2, 5.0)
                .max(start[2])
                .max(target[2]);
            let rise = libm::sqrt((apex - start[2]).max(0.0));
            let fall = libm::sqrt((apex - target[2]).max(0.0));
            (0.0, 2.0 * (rise + fall) * (rise - (rise + fall) * t))
        }
        OUTLET => (linear, 2.8 * (1.0 - 2.0 * t)),
        HANDOFF => (linear, 0.0),
        _ => (linear, 0.56 * (1.0 - 2.0 * t)),
    };
    [
        (target[0] - start[0]) / duration_s,
        (target[1] - start[1]) / duration_s,
        (base + extra) / duration_s,
    ]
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

/// 传球飞行中的一段球路采样区间：球路种类、起终点与归一化区间
#[derive(Debug, Clone, Copy)]
pub struct PassSpan {
    pub kind: u8,
    pub start: [f64; 3],
    pub target: [f64; 3],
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
        let point = position(span.kind, span.start, span.target, fraction);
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

pub fn kick_sample(
    defender: (f64, f64),
    grounded: bool,
    span: PassSpan,
) -> Option<([f64; 3], f64)> {
    if !grounded {
        return None;
    }
    span.sample_fractions().find_map(|fraction| {
        let point = position(span.kind, span.start, span.target, fraction);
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
    (0.003
        + 0.055 * lack_of_control * lack_of_control
        + 0.16 * speed_stress * speed_stress
        + 0.18 * pressure * pressure
        + if bobbled {
            0.08 + 0.52 * lack_of_control
        } else {
            0.0
        })
    .clamp(0.0, 0.85)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pass_forms_follow_distinct_paths() {
        let start = [0.0, 0.0, 1.4];
        let target = [8.0, 0.0, 1.35];
        assert!(
            (position(BOUNCE, start, target, BOUNCE_FRACTION)[2] - BALL_RADIUS_M).abs() < 1.0e-12
        );
        assert!(position(LOB, start, target, 0.5)[2] > 4.5);
        assert!(position(HANDOFF, start, target, 0.5)[2] < position(CHEST, start, target, 0.5)[2]);
        for kind in [CHEST, BOUNCE, LOB, OUTLET, HANDOFF] {
            for (a, b) in position(kind, start, target, 1.0).into_iter().zip(target) {
                assert!((a - b).abs() < 1.0e-12);
            }
            for t in [0.37, 0.85] {
                let h = 1.0e-6;
                let before = position(kind, start, target, t - h);
                let after = position(kind, start, target, t + h);
                let analytical = velocity(kind, start, target, t, 1.0);
                for i in 0..3 {
                    assert!(((after[i] - before[i]) / (2.0 * h) - analytical[i]).abs() < 1.0e-6);
                }
            }
        }
        let (d, height, facing) =
            lane_sample((1.0, 1.0), -core::f64::consts::FRAC_PI_2, start, target);
        assert!((d - 1.0).abs() < 1.0e-12 && facing > 0.99);
        let pass_fraction = 0.125;
        let expected_height = start[2]
            + (target[2] - start[2]) * pass_fraction
            + 0.56 * pass_fraction * (1.0 - pass_fraction);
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
        assert!(lob_height > 4.5);
        assert!(facing_cos((1.0, 1.0), core::f64::consts::FRAC_PI_2, start) < 0.0);
    }

    #[test]
    fn interception_samples_require_view_cone_height_and_reach() {
        let start = [0.0, 0.0, 1.4];
        let target = [8.0, 0.0, 1.35];
        let span = |kind: u8| PassSpan {
            kind,
            start,
            target,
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
        assert!(interception_sample((4.0, 0.0), 0.0, 0.6, 2.3, 1.0, 0.4, span(LOB),).is_none());
        assert!(interception_sample((4.0, 0.0), 0.0, 0.6, 5.0, 1.0, 0.4, span(LOB),).is_some());
        assert!(kick_sample((5.0, 0.0), true, span(BOUNCE)).is_some());
        assert!(kick_sample((5.0, 0.0), false, span(BOUNCE)).is_none());
        assert!(kick_sample((4.0, 0.0), true, span(BOUNCE)).is_none());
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
}
