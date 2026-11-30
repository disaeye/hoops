// 球员与球共用常重力积分和解析触地时间。

/// 投篮球路终端区间的子步长度（秒）
pub const TERMINAL_SUBSTEP_S: f64 = 0.002;
/// 单拍最多算术子步数
pub const MAX_SUBSTEPS_PER_TICK: u32 = 50;

/// 解析着地时间：从高度 z 以竖直速度 vz 落到 floor_z 所需秒数；已贴地且不上升时为 0
pub fn time_to_land(z: f64, vz: f64, floor_z: f64, g: f64) -> f64 {
    let h = z - floor_z;
    if h <= 0.0 {
        return 2.0 * vz.max(0.0) / g;
    }
    let root = libm::sqrt(vz * vz + 2.0 * g * h);
    if vz < 0.0 {
        2.0 * h / (root - vz)
    } else {
        (vz + root) / g
    }
}

/// 常重力精确推进（速度-Verlet 在常加速度下与解析解一致）：
/// p ← p + v·dt + ½·a·dt²，v ← v + a·dt，a = (0, 0, −g)
#[inline]
pub fn advance_exact(pos: &mut [f64; 3], vel: &mut [f64; 3], dt: f64, g: f64) {
    pos[0] += vel[0] * dt;
    pos[1] += vel[1] * dt;
    pos[2] += vel[2] * dt - 0.5 * g * dt * dt;
    vel[2] -= g * dt;
}

/// 腾空球员的解析落地点：按滞空水平动量（速度-Verlet 下为匀速直线）与着地时间推算
pub fn landing_spot(pos: [f64; 3], vel: [f64; 3], g: f64) -> [f64; 2] {
    let t = time_to_land(pos[2], vel[2], 0.0, g);
    [pos[0] + vel[0] * t, pos[1] + vel[1] * t]
}

/// 着陆区侵犯：腾空球员落地前，防守人进入落地点圆柱体（两球员碰撞半径之和）即构成侵犯。
/// 返回侵入深度（米），未侵入返回 `None`。进攻球员主动跳向防守人既定位置不构成侵犯。
pub fn landing_zone_intrusion(
    landing_xy: [f64; 2],
    intruder_xy: [f64; 2],
    intruder_grounded: bool,
    combined_radius_m: f64,
    shooter_moving_into_defender: bool,
) -> Option<f64> {
    if !intruder_grounded || shooter_moving_into_defender {
        return None;
    }
    let distance = libm::hypot(
        landing_xy[0] - intruder_xy[0],
        landing_xy[1] - intruder_xy[1],
    );
    (distance < combined_radius_m).then_some(combined_radius_m - distance)
}

/// 单拍推进结果
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AdvanceOutcome {
    /// 本拍内首次触地时刻，单位为秒。
    pub land_time_s: Option<f64>,
    /// 本拍内着地次数
    pub landings: u8,
    /// 实际使用的算术子步数
    pub substeps: u32,
    /// 开始贴地滑行的时刻（相对拍首），未停在地面上为 `None`
    pub rest_time_s: Option<f64>,
}

fn advance_core(
    pos: &mut [f64; 3],
    vel: &mut [f64; 3],
    dt: f64,
    floor_z: f64,
    g: f64,
    mut on_land: impl FnMut(&mut [f64; 3]) -> bool,
) -> AdvanceOutcome {
    let mut out = AdvanceOutcome {
        land_time_s: None,
        landings: 0,
        substeps: 0,
        rest_time_s: None,
    };
    let mut elapsed = 0.0;
    pos[2] = pos[2].max(floor_z);
    loop {
        let remaining = dt - elapsed;
        if remaining <= 0.0 {
            return out;
        }
        let impact = time_to_land(pos[2], vel[2], floor_z, g);
        let flight = impact.min(remaining);
        if flight > 0.0 {
            assert!(out.substeps < MAX_SUBSTEPS_PER_TICK);
            advance_exact(pos, vel, flight, g);
            out.substeps += 1;
            elapsed += flight;
        }
        if impact > remaining {
            return out;
        }
        pos[2] = floor_z;
        out.land_time_s.get_or_insert(elapsed);
        out.landings += 1;
        if !on_land(vel) {
            out.rest_time_s = Some(elapsed);
            return out;
        }
    }
}

/// 球的地面参数：法向恢复系数、切向保留比例、地面滚动减速度（m/s²）
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BallGroundParams {
    pub restitution: f64,
    pub tangential_keep: f64,
    pub roll_decel_m_s2: f64,
}

/// 球停稳的竖直速度阈值（m/s）：低于该值不再弹起
const BALL_REST_VZ_M_S: f64 = 0.35;

/// 球员竖直运动：推进一拍，着地时 z 置 0、vz 置 0；返回本拍内着地时刻（相对拍首）
pub fn advance_player_airborne(z: &mut f64, vz: &mut f64, dt: f64, g: f64) -> Option<f64> {
    let mut pos = [0.0, 0.0, *z];
    let mut vel = [0.0, 0.0, *vz];
    let out = advance_core(&mut pos, &mut vel, dt, 0.0, g, |v| {
        v[2] = 0.0;
        false
    });
    *z = pos[2];
    *vz = vel[2];
    out.land_time_s
}

/// 球的三维推进：着地时按恢复系数反弹、切向按比例保留；停稳后剩余时间按水平速度滑行并按滚动减速度减速
pub fn advance_ball(
    pos: &mut [f64; 3],
    vel: &mut [f64; 3],
    dt: f64,
    floor_z: f64,
    g: f64,
    ground: BallGroundParams,
) -> AdvanceOutcome {
    let mut out = advance_core(pos, vel, dt, floor_z, g, |v| {
        let vz_before = v[2];
        v[2] = -v[2] * ground.restitution;
        // 仅在真实撞击时损失切向速度；贴地滚动只受滚动减速度影响
        if vz_before < -0.5 {
            v[0] *= ground.tangential_keep;
            v[1] *= ground.tangential_keep;
        }
        v[2] > BALL_REST_VZ_M_S
    });
    if let Some(t_rest) = out.rest_time_s {
        let speed = libm::hypot(vel[0], vel[1]);
        let remaining = dt - t_rest;
        if speed > 0.0 && remaining > 0.0 {
            let roll_time = if ground.roll_decel_m_s2 > 0.0 {
                remaining.min(speed / ground.roll_decel_m_s2)
            } else {
                remaining
            };
            let end_speed = (speed - ground.roll_decel_m_s2 * roll_time).max(0.0);
            let displacement_scale = (speed + end_speed) * 0.5 / speed * roll_time;
            pos[0] += vel[0] * displacement_scale;
            pos[1] += vel[1] * displacement_scale;
            vel[0] *= end_speed / speed;
            vel[1] *= end_speed / speed;
            assert!(out.substeps < MAX_SUBSTEPS_PER_TICK);
            out.substeps += 1;
        }
        vel[2] = 0.0;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const G: f64 = 9.80665;

    #[test]
    fn exact_update_matches_closed_form() {
        let mut pos = [1.0, 2.0, 3.0];
        let mut vel = [4.0, -1.0, 5.0];
        let mut pos_ref = pos;
        advance_exact(&mut pos, &mut vel, 0.1, G);
        // 解析解：x = x0 + vx·t，z = z0 + vz·t − ½gt²，vz = vz0 − gt
        pos_ref[0] += 4.0 * 0.1;
        pos_ref[1] += -0.1;
        pos_ref[2] += 5.0 * 0.1 - 0.5 * G * 0.01;
        assert!((pos[0] - pos_ref[0]).abs() < 1.0e-12);
        assert!((pos[1] - pos_ref[1]).abs() < 1.0e-12);
        assert!((pos[2] - pos_ref[2]).abs() < 1.0e-12);
        assert!((vel[2] - (5.0 - G * 0.1)).abs() < 1.0e-12);
    }

    #[test]
    fn landing_time_is_analytic() {
        // 从 1.0 m 以 3 m/s 起跳：t = (3 + sqrt(9 + 2·g·1)) / g
        let t = time_to_land(1.0, 3.0, 0.0, G);
        let expect = (3.0 + libm::sqrt(9.0 + 2.0 * G)) / G;
        assert!((t - expect).abs() < 1.0e-12);
        assert_eq!(time_to_land(0.0, 0.0, 0.0, G), 0.0);
        assert_eq!(time_to_land(-0.01, -1.0, 0.0, G), 0.0);
    }

    #[test]
    fn player_lands_at_analytic_time() {
        // z = 0.5 m、vz = 0 → 着地时间 sqrt(2·0.5/g) ≈ 0.319 s，不在本拍；推进后仍在空中
        let mut z = 0.5;
        let mut vz = 0.0;
        assert_eq!(advance_player_airborne(&mut z, &mut vz, 0.1, G), None);
        assert!((z - (0.5 - 0.5 * G * 0.01)).abs() < 1.0e-12);
        // 从 0.03 m 高处自由下落，本拍触地。
        let mut z = 0.03;
        let mut vz = 0.0;
        let land = advance_player_airborne(&mut z, &mut vz, 0.1, G).unwrap();
        assert!((land - libm::sqrt(0.06 / G)).abs() < 1.0e-12);
        assert_eq!(z, 0.0);
        assert_eq!(vz, 0.0);
    }

    #[test]
    fn landing_spot_and_zone_intrusion_follow_analytic_flight() {
        // 从 1.0 m 以 3 m/s 上升、水平 2 m/s：着地 t = (3 + sqrt(9 + 2g)) / g
        let spot = landing_spot([0.0, 0.0, 1.0], [2.0, 0.0, 3.0], G);
        let t = (3.0 + libm::sqrt(9.0 + 2.0 * G)) / G;
        assert!((spot[0] - 2.0 * t).abs() < 1.0e-12);
        assert!((spot[1]).abs() < 1.0e-12);
        // 贴地静止时着地时间为 0，落地点即当前位置
        assert_eq!(
            landing_spot([1.5, -2.0, 0.0], [4.0, 1.0, 0.0], G),
            [1.5, -2.0]
        );

        let radius = 0.9;
        let intrude = landing_zone_intrusion(spot, [spot[0] + 0.5, spot[1]], true, radius, false);
        assert!((intrude.unwrap() - 0.4).abs() < 1.0e-12);
        // 距离达到半径之和时不构成侵犯
        assert_eq!(
            landing_zone_intrusion(spot, [spot[0] + 2.0 * radius, spot[1]], true, radius, false),
            None
        );
        // 防守人同样腾空，或投篮人主动跳向防守人：均不构成侵犯
        assert_eq!(
            landing_zone_intrusion(spot, spot, false, radius, false),
            None
        );
        assert_eq!(landing_zone_intrusion(spot, spot, true, radius, true), None);
    }

    #[test]
    fn ball_bounces_then_rolls() {
        let ground = BallGroundParams {
            restitution: 0.6,
            tangential_keep: 0.8,
            roll_decel_m_s2: 4.0,
        };
        // 贴地且下落速度小：立即停稳并滑行减速 0.1 s：3 → 3 − 4·0.1 = 2.6
        let mut pos = [0.0, 0.0, 0.1213];
        let mut vel = [3.0, 0.0, -0.1];
        let out = advance_ball(&mut pos, &mut vel, 0.1, 0.1213, G, ground);
        assert_eq!(out.landings, 1);
        assert_eq!(out.rest_time_s, Some(0.0));
        assert!((pos[2] - 0.1213).abs() < 1.0e-12);
        assert!((vel[0] - 2.6).abs() < 1.0e-9);
        assert!((pos[0] - 0.5 * (3.0 + 2.6) * 0.1).abs() < 1.0e-9);
        assert_eq!(vel[2], 0.0);

        // 按解析触地时刻计算反弹后的剩余飞行时间。
        let mut pos = [0.0, 0.0, 0.1 + 0.1213];
        let mut vel = [1.0, 0.0, -1.0];
        let out = advance_ball(&mut pos, &mut vel, 0.1, 0.1213, G, ground);
        assert_eq!(out.landings, 1);
        assert_eq!(out.rest_time_s, None);
        let contact = (libm::sqrt(1.0 + 0.2 * G) - 1.0) / G;
        let remaining = 0.1 - contact;
        assert!((out.land_time_s.unwrap() - contact).abs() < 1.0e-12);
        let bounce_vz = (1.0 + G * contact) * 0.6;
        assert!((vel[2] - (bounce_vz - G * remaining)).abs() < 1.0e-12);
        assert!(
            (pos[2] - (0.1213 + bounce_vz * remaining - 0.5 * G * remaining * remaining)).abs()
                < 1.0e-12
        );
        assert!((vel[0] - 0.8).abs() < 1.0e-12);
        assert!((pos[0] - (contact + 0.8 * remaining)).abs() < 1.0e-12);

        let mut pos = [0.0, 0.0, 0.1213];
        let mut vel = [0.2, 0.0, 0.0];
        advance_ball(&mut pos, &mut vel, 0.1, 0.1213, G, ground);
        assert!((pos[0] - 0.005).abs() < 1.0e-12);
        assert_eq!(vel, [0.0; 3]);
    }
}
