//! L1 投篮飞行手部扫掠与封盖弹道反射几何。

use crate::model::GRAVITY_M_S2;
use crate::physics::shot::ShotSegment;

/// 投篮离手时刻记录的防守人手部起点：`(槽位, 大名单索引, 手部位置, 起跳高度, 竖直速度, 起始朝向, 是否腾空)`
pub(in crate::engine) type ShotHandStart = (u8, u8, [f64; 3], f64, f64, f64, bool);

#[derive(Clone, Copy)]
pub(in crate::engine) struct ShotHandTrack {
    pub(in crate::engine) slot: u8,
    pub(in crate::engine) roster: u8,
    pub(in crate::engine) start: [f64; 3],
    pub(in crate::engine) end: [f64; 3],
    pub(in crate::engine) player_z: f64,
    pub(in crate::engine) player_vz: f64,
    pub(in crate::engine) standing_reach_m: f64,
    pub(in crate::engine) facing_start_rad: f64,
    pub(in crate::engine) facing_end_rad: f64,
    pub(in crate::engine) airborne: bool,
}

pub(in crate::engine) fn shot_hand_state_at(
    track: ShotHandTrack,
    elapsed_s: f64,
) -> ([f64; 3], [f64; 3]) {
    let fraction = (elapsed_s / 0.1).clamp(0.0, 1.0);
    let hand_x = track.start[0] + (track.end[0] - track.start[0]) * fraction;
    let hand_y = track.start[1] + (track.end[1] - track.start[1]) * fraction;
    let hand_vx = (track.end[0] - track.start[0]) / 0.1;
    let hand_vy = (track.end[1] - track.start[1]) / 0.1;
    let land_time = crate::physics::projectile::time_to_land(
        track.player_z,
        track.player_vz,
        0.0,
        GRAVITY_M_S2,
    );
    let t = elapsed_s.min(land_time);
    let player_z = (track.player_z + track.player_vz * t - 0.5 * GRAVITY_M_S2 * t * t).max(0.0);
    let player_vz = if elapsed_s >= land_time {
        0.0
    } else {
        track.player_vz - GRAVITY_M_S2 * t
    };
    (
        [hand_x, hand_y, track.standing_reach_m + player_z],
        [hand_vx, hand_vy, player_vz],
    )
}

pub(in crate::engine) fn shot_hand_facing(track: ShotHandTrack, elapsed_s: f64) -> (f64, f64) {
    let delta = libm::atan2(
        libm::sin(track.facing_end_rad - track.facing_start_rad),
        libm::cos(track.facing_end_rad - track.facing_start_rad),
    );
    let angle = track.facing_start_rad + delta * (elapsed_s / 0.1).clamp(0.0, 1.0);
    (libm::cos(angle), libm::sin(angle))
}

pub(in crate::engine) fn reflect_ball_from_hand(
    ball_velocity: [f64; 3],
    hand_velocity: [f64; 3],
    normal: [f64; 3],
) -> [f64; 3] {
    let relative_velocity = core::array::from_fn(|i| ball_velocity[i] - hand_velocity[i]);
    let mut length = libm::sqrt(normal.iter().map(|v| v * v).sum::<f64>());
    let mut normal = normal;
    if length <= 1.0e-9 {
        normal = relative_velocity.map(|v| -v);
        length = libm::sqrt(normal.iter().map(|v| v * v).sum::<f64>());
        if length <= 1.0e-9 {
            normal = [0.0, 0.0, 1.0];
            length = 1.0;
        }
    }
    let normal = normal.map(|v| v / length);
    let relative_normal_speed = (0..3)
        .map(|i| relative_velocity[i] * normal[i])
        .sum::<f64>();
    if relative_normal_speed >= 0.0 {
        return ball_velocity;
    }
    core::array::from_fn(|i| ball_velocity[i] - 1.35 * relative_normal_speed * normal[i])
}

/// 出手人躯干几何遮挡信息：`([x_m, y_m], torso_radius_m, head_z_m)`，防止身后追防手穿背/穿胸封盖。
pub(in crate::engine) type ShooterTorsoOcclusion = ([f64; 2], f64, f64);

fn blocked_by_shooter_torso(
    blocker_body_xy: [f64; 2],
    ball_xy: [f64; 2],
    hand_z: f64,
    shooter_body: ShooterTorsoOcclusion,
) -> bool {
    let (sh_xy, torso_r, head_z) = shooter_body;
    // 封盖手明显高出出手人头顶 0.35m 以上（如高大护筐手高空罩帽）时不受躯干遮挡
    if hand_z >= head_z + 0.35 {
        return false;
    }
    let bx = ball_xy[0] - blocker_body_xy[0];
    let by = ball_xy[1] - blocker_body_xy[1];
    let len_sq = bx * bx + by * by;
    if len_sq <= 1.0e-6 {
        return false;
    }
    let sx = sh_xy[0] - blocker_body_xy[0];
    let sy = sh_xy[1] - blocker_body_xy[1];
    let t = (sx * bx + sy * by) / len_sq;
    // 只有出手人躯干严格位于封盖者与球之间（0 < t < 1）才构成穿人遮挡
    if t <= 0.05 || t >= 0.95 {
        return false;
    }
    let cx = blocker_body_xy[0] + t * bx;
    let cy = blocker_body_xy[1] + t * by;
    let perp_d = libm::hypot(sh_xy[0] - cx, sh_xy[1] - cy);
    perp_d < torso_r * 0.90
}

pub(in crate::engine) fn shot_hand_contacts(
    segment: ShotSegment,
    tracks: &[Option<ShotHandTrack>; 5],
    shooter_body: Option<ShooterTorsoOcclusion>,
) -> [Option<(f64, u8, u8)>; 5] {
    let mut contacts = [None; 5];
    for track in tracks.iter().flatten() {
        if !track.airborne {
            continue;
        }
        let land_time = crate::physics::projectile::time_to_land(
            track.player_z,
            track.player_vz,
            0.0,
            GRAVITY_M_S2,
        );
        if land_time <= segment.start_s {
            continue;
        }
        let contact_duration = segment.duration_s.min(land_time - segment.start_s);
        let (hand_start, hand_velocity) = shot_hand_state_at(*track, segment.start_s);
        let offset = core::array::from_fn(|i| segment.position[i] - hand_start[i]);
        let relative_velocity = core::array::from_fn(|i| segment.velocity[i] - hand_velocity[i]);
        let Some(mut time) =
            crate::physics::shot::hand_contact_time(offset, relative_velocity, contact_duration)
        else {
            continue;
        };
        let facing_at_start = shot_hand_facing(*track, segment.start_s);
        let front_offset = [
            offset[0] + 0.35 * facing_at_start.0,
            offset[1] + 0.35 * facing_at_start.1,
        ];
        let front_distance =
            front_offset[0] * facing_at_start.0 + front_offset[1] * facing_at_start.1;
        let front_speed =
            relative_velocity[0] * facing_at_start.0 + relative_velocity[1] * facing_at_start.1;
        if front_distance + front_speed * time < -0.12 {
            if front_speed <= 0.0 {
                continue;
            }
            time = ((-0.12 - front_distance) / front_speed).max(time);
            if time > contact_duration {
                continue;
            }
            let distance_sq = (0..3)
                .map(|i| (offset[i] + relative_velocity[i] * time).powi(2))
                .sum::<f64>();
            let contact_radius =
                crate::model::BALL_RADIUS_M + crate::physics::shot::HAND_CONTACT_EXTRA_RADIUS_M;
            if distance_sq > contact_radius * contact_radius {
                continue;
            }
        }
        let facing_at_contact = shot_hand_facing(*track, segment.start_s + time);
        let hand_center = [
            hand_start[0] + hand_velocity[0] * time - 0.35 * facing_at_contact.0,
            hand_start[1] + hand_velocity[1] * time - 0.35 * facing_at_contact.1,
        ];
        let ball_at_contact = [
            segment.position[0] + segment.velocity[0] * time,
            segment.position[1] + segment.velocity[1] * time,
        ];
        if (ball_at_contact[0] - hand_center[0]) * facing_at_contact.0
            + (ball_at_contact[1] - hand_center[1]) * facing_at_contact.1
            < -0.12
        {
            continue;
        }
        if let Some(sh_body) = shooter_body {
            let (hand_at_contact, _) = shot_hand_state_at(*track, segment.start_s + time);
            if blocked_by_shooter_torso(hand_center, ball_at_contact, hand_at_contact[2], sh_body) {
                continue;
            }
        }
        contacts[usize::from(track.slot % 5)] = Some((time, track.slot, track.roster));
    }
    contacts
}
