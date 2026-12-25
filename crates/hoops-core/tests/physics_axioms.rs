//! Pure rigid-body physics axiom tests (zero AI, zero rules).
//!
//! Directly exercises the pure CCD / rigid-body kernel (`hoops_core::physics::run_swept_ccd_step`)
//! to lock down fundamental physical invariants before any solver refactor:
//! 1. Unequal-mass linear momentum conservation, non-increasing kinetic energy, team-blindness,
//!    and external wall-impulse accounting.
//! 2. Anisotropic swept grazing contact (no tunneling), 10-actor crowding full step time,
//!    center-of-mass continuity, and non-teleporting fallback behavior.
//! 3. Bitwise determinism on identical reruns vs. strict 180-degree rotational symmetry
//!    across open-court multi-body contact, wall/corner contact, and coincident degenerate starts.

use hoops_core::config_ir::RuleSet;
use hoops_core::enums::AuditWarning;
use hoops_core::model::AuditGroundTruthRecord;
mod common;

use hoops_core::enums::{CommandSide, GamePhase, PlayerActionState};
use hoops_core::model::GRAVITY_M_S2;
use hoops_core::physics::{
    run_swept_ccd_step, CcdActor, CcdDebugHooks, CourtGeometry, PlayableBounds,
};
use hoops_core::{NullSimSink, SimulationEngine};

fn default_bounds(radius: f64) -> PlayableBounds {
    let geom = CourtGeometry::from_rules(&RuleSet::nba_default().court);
    geom.playable_bounds(radius)
}

#[allow(clippy::too_many_arguments)]
fn make_actor(
    slot: usize,
    cid: u8,
    x: f64,
    y: f64,
    vx: f64,
    vy: f64,
    mass_kg: f64,
    radius: f64,
    facing_x: f64,
    facing_y: f64,
    front_half_m: f64,
    side_half_m: f64,
    bounds: PlayableBounds,
) -> CcdActor {
    CcdActor {
        slot,
        canonical_actor_id: cid,
        x,
        y,
        vx,
        vy,
        radius,
        facing_x,
        facing_y,
        front_half_m,
        side_half_m,
        inv_mass: 1.0 / mass_kg,
        bounds,
    }
}

#[allow(clippy::too_many_arguments)]
fn make_isotropic_actor(
    slot: usize,
    cid: u8,
    x: f64,
    y: f64,
    vx: f64,
    vy: f64,
    mass_kg: f64,
    radius: f64,
) -> CcdActor {
    make_actor(
        slot,
        cid,
        x,
        y,
        vx,
        vy,
        mass_kg,
        radius,
        1.0,
        0.0,
        radius,
        radius,
        default_bounds(radius),
    )
}

fn rotate_180(actors: &[CcdActor]) -> Vec<CcdActor> {
    actors
        .iter()
        .map(|a| CcdActor {
            x: -a.x,
            y: -a.y,
            vx: -a.vx,
            vy: -a.vy,
            facing_x: -a.facing_x,
            facing_y: -a.facing_y,
            bounds: PlayableBounds {
                min_x: -a.bounds.max_x,
                max_x: -a.bounds.min_x,
                min_y: -a.bounds.max_y,
                max_y: -a.bounds.min_y,
            },
            ..*a
        })
        .collect()
}

fn total_momentum(actors: &[CcdActor]) -> (f64, f64) {
    let mut px = 0.0;
    let mut py = 0.0;
    for a in actors {
        let m = 1.0 / a.inv_mass;
        px += m * a.vx;
        py += m * a.vy;
    }
    (px, py)
}

fn total_kinetic_energy(actors: &[CcdActor]) -> f64 {
    actors
        .iter()
        .map(|a| {
            let m = 1.0 / a.inv_mass;
            0.5 * m * (a.vx * a.vx + a.vy * a.vy)
        })
        .sum()
}

fn center_of_mass(actors: &[CcdActor]) -> (f64, f64) {
    let mut m_sum = 0.0;
    let mut mx = 0.0;
    let mut my = 0.0;
    for a in actors {
        let m = 1.0 / a.inv_mass;
        m_sum += m;
        mx += m * a.x;
        my += m * a.y;
    }
    (mx / m_sum, my / m_sum)
}

fn pair_gap_anisotropic(a: &CcdActor, b: &CcdActor) -> f64 {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let dist = libm::hypot(dx, dy);
    let (nx, ny) = if dist > 1.0e-12 {
        (dx / dist, dy / dist)
    } else {
        (1.0, 0.0)
    };
    dist - (a.effective_radius_along(nx, ny) + b.effective_radius_along(nx, ny))
}

fn assert_no_overlap_and_in_bounds(actors: &[CcdActor], tol_m: f64) {
    for a in actors {
        let wall_v = a.bounds.violation(a.x, a.y);
        assert!(
            wall_v <= tol_m,
            "slot {} violated bounds by {wall_v:.6e} m at ({:.4}, {:.4})",
            a.slot,
            a.x,
            a.y
        );
    }
    for i in 0..actors.len() {
        for j in (i + 1)..actors.len() {
            let gap = pair_gap_anisotropic(&actors[i], &actors[j]);
            assert!(
                gap >= -tol_m,
                "penetration between slots {} and {}: gap = {gap:.6e} m",
                actors[i].slot,
                actors[j].slot
            );
        }
    }
}

fn assert_sub_segments_cover_full_step(audit: &AuditGroundTruthRecord, dt_s: f64) {
    assert!(
        !audit.ccd_sub_segments.is_empty(),
        "expected captured CCD sub-segments"
    );
    let first = &audit.ccd_sub_segments[0];
    assert!(
        first.tau_start.abs() <= 1.0e-12,
        "first sub-segment must start at tau=0, got {}",
        first.tau_start
    );
    for w in audit.ccd_sub_segments.windows(2) {
        assert!(
            (w[1].tau_start - w[0].tau_end).abs() <= 1.0e-12,
            "sub-segment time gap: {} -> {}",
            w[0].tau_end,
            w[1].tau_start
        );
    }
    let last = audit.ccd_sub_segments.last().unwrap();
    assert!(
        (last.tau_end - dt_s).abs() <= 1.0e-9,
        "full step time dt={dt_s} not consumed: last tau_end={}",
        last.tau_end
    );
}

fn assert_bitwise_equal(a: &[CcdActor], b: &[CcdActor], label: &str) {
    assert_eq!(a.len(), b.len(), "{label}: length mismatch");
    for (i, (lhs, rhs)) in a.iter().zip(b.iter()).enumerate() {
        assert_eq!(
            lhs.canonical_actor_id, rhs.canonical_actor_id,
            "{label}[{i}]: canonical_actor_id mismatch"
        );
        assert_eq!(lhs.x.to_bits(), rhs.x.to_bits(), "{label}[{i}]: x bits");
        assert_eq!(lhs.y.to_bits(), rhs.y.to_bits(), "{label}[{i}]: y bits");
        assert_eq!(lhs.vx.to_bits(), rhs.vx.to_bits(), "{label}[{i}]: vx bits");
        assert_eq!(lhs.vy.to_bits(), rhs.vy.to_bits(), "{label}[{i}]: vy bits");
    }
}

fn assert_rotated_180_equal(orig: &[CcdActor], rot: &[CcdActor], tol: f64, label: &str) {
    assert_eq!(orig.len(), rot.len(), "{label}: length mismatch");
    for (i, (lhs, rhs)) in orig.iter().zip(rot.iter()).enumerate() {
        assert_eq!(
            lhs.canonical_actor_id, rhs.canonical_actor_id,
            "{label}[{i}]: canonical_actor_id mismatch"
        );
        let ex = (lhs.x + rhs.x).abs();
        let ey = (lhs.y + rhs.y).abs();
        let evx = (lhs.vx + rhs.vx).abs();
        let evy = (lhs.vy + rhs.vy).abs();
        assert!(
            ex <= tol && ey <= tol && evx <= tol && evy <= tol,
            "{label}[{i}] (cid={}): 180-deg symmetry broken: orig=({:.6},{:.6},{:.6},{:.6}) rot=({:.6},{:.6},{:.6},{:.6}) err=({ex:.3e},{ey:.3e},{evx:.3e},{evy:.3e})",
            lhs.canonical_actor_id,
            lhs.x, lhs.y, lhs.vx, lhs.vy,
            rhs.x, rhs.y, rhs.vx, rhs.vy
        );
    }
}

// ============================================================================
// Group 1: Unequal-Mass Momentum, Energy, Team-Blindness & External Wall Impulse
// ============================================================================

#[test]
fn axiom_unequal_mass_opposing_head_on_conserves_momentum_and_no_energy_gain() {
    let r = 0.28;
    let dt = 0.1;
    let mut actors = [
        make_isotropic_actor(0, 0, -0.40, 0.0, 4.5, 0.0, 75.0, r),
        make_isotropic_actor(5, 5, 0.40, 0.0, -3.0, 0.0, 125.0, r),
    ];
    let p_before = total_momentum(&actors);
    let ke_before = total_kinetic_energy(&actors);
    let cm_before = center_of_mass(&actors);
    let total_mass = 75.0 + 125.0;

    let mut audit = AuditGroundTruthRecord::default();
    let hooks = CcdDebugHooks {
        force_dykstra_early_exit: false,
        capture_sub_segments: true,
    };
    let pairs = run_swept_ccd_step(&mut actors, dt, 1, hooks, &mut audit, &mut [0.0; 10]);

    assert_eq!(
        pairs.len(),
        1,
        "head-on opposing collision must be reported"
    );
    assert_no_overlap_and_in_bounds(&actors, 1.0e-4);
    assert_sub_segments_cover_full_step(&audit, dt);

    let p_after = total_momentum(&actors);
    assert!(
        (p_after.0 - p_before.0).abs() <= 1.0e-9 && (p_after.1 - p_before.1).abs() <= 1.0e-9,
        "momentum not conserved: before={p_before:?}, after={p_after:?}"
    );
    let ke_after = total_kinetic_energy(&actors);
    assert!(
        ke_after <= ke_before + 1.0e-9,
        "kinetic energy increased: before={ke_before:.6}, after={ke_after:.6}"
    );
    let cm_after = center_of_mass(&actors);
    let expected_cm_x = cm_before.0 + (p_before.0 / total_mass) * dt;
    let expected_cm_y = cm_before.1 + (p_before.1 / total_mass) * dt;
    assert!(
        (cm_after.0 - expected_cm_x).abs() <= 1.0e-4
            && (cm_after.1 - expected_cm_y).abs() <= 1.0e-4,
        "open-court center-of-mass drifted: expected=({expected_cm_x:.6},{expected_cm_y:.6}), got={cm_after:?}"
    );
}

#[test]
fn axiom_unequal_mass_collision_physics_is_team_blind() {
    let r = 0.28;
    let dt = 0.1;
    let mut opposing = [
        make_isotropic_actor(0, 0, -0.40, 0.0, 4.5, 0.2, 75.0, r),
        make_isotropic_actor(5, 5, 0.40, 0.0, -3.0, -0.1, 125.0, r),
    ];
    let mut teammates = [
        make_isotropic_actor(0, 0, -0.40, 0.0, 4.5, 0.2, 75.0, r),
        make_isotropic_actor(1, 5, 0.40, 0.0, -3.0, -0.1, 125.0, r),
    ];

    let p_before = total_momentum(&teammates);
    let mut audit_opp = AuditGroundTruthRecord::default();
    let mut audit_tm = AuditGroundTruthRecord::default();
    run_swept_ccd_step(
        &mut opposing,
        dt,
        1,
        CcdDebugHooks::default(),
        &mut audit_opp,
        &mut [0.0; 10],
    );
    run_swept_ccd_step(
        &mut teammates,
        dt,
        1,
        CcdDebugHooks::default(),
        &mut audit_tm,
        &mut [0.0; 10],
    );

    let p_tm_after = total_momentum(&teammates);
    assert!(
        (p_tm_after.0 - p_before.0).abs() <= 1.0e-9 && (p_tm_after.1 - p_before.1).abs() <= 1.0e-9,
        "teammate collision did not conserve momentum: before={p_before:?}, after={p_tm_after:?}"
    );
    for i in 0..2 {
        let dx = (opposing[i].x - teammates[i].x).abs();
        let dy = (opposing[i].y - teammates[i].y).abs();
        let dvx = (opposing[i].vx - teammates[i].vx).abs();
        let dvy = (opposing[i].vy - teammates[i].vy).abs();
        assert!(
            dx <= 1.0e-9 && dy <= 1.0e-9 && dvx <= 1.0e-9 && dvy <= 1.0e-9,
            "rigid-body physics depends on team affiliation (slot/5): actor[{i}] opp=({:.6},{:.6},{:.6},{:.6}) tm=({:.6},{:.6},{:.6},{:.6})",
            opposing[i].x, opposing[i].y, opposing[i].vx, opposing[i].vy,
            teammates[i].x, teammates[i].y, teammates[i].vx, teammates[i].vy
        );
    }
}

#[test]
fn axiom_unequal_mass_three_body_oblique_chain_conserves_momentum() {
    let r = 0.28;
    let dt = 0.1;
    let mut actors = [
        make_isotropic_actor(0, 0, -0.62, 0.04, 5.2, -0.3, 70.0, r),
        make_isotropic_actor(5, 5, 0.0, 0.0, 0.2, 0.5, 100.0, r),
        make_isotropic_actor(6, 6, 0.62, -0.05, -4.0, 0.4, 130.0, r),
    ];
    let p_before = total_momentum(&actors);
    let ke_before = total_kinetic_energy(&actors);
    let mut audit = AuditGroundTruthRecord::default();
    let hooks = CcdDebugHooks {
        force_dykstra_early_exit: false,
        capture_sub_segments: true,
    };
    run_swept_ccd_step(&mut actors, dt, 1, hooks, &mut audit, &mut [0.0; 10]);

    assert_no_overlap_and_in_bounds(&actors, 1.0e-4);
    assert_sub_segments_cover_full_step(&audit, dt);
    let p_after = total_momentum(&actors);
    assert!(
        (p_after.0 - p_before.0).abs() <= 1.0e-9 && (p_after.1 - p_before.1).abs() <= 1.0e-9,
        "3-body chain momentum not conserved: before={p_before:?}, after={p_after:?}"
    );
    let ke_after = total_kinetic_energy(&actors);
    assert!(
        ke_after <= ke_before + 1.0e-9,
        "3-body chain kinetic energy increased: before={ke_before:.6}, after={ke_after:.6}"
    );
}

#[test]
fn axiom_wall_oblique_impact_momentum_delta_is_purely_wall_normal() {
    let r = 0.28;
    let dt = 0.1;
    let bounds = default_bounds(r);
    let mass = 95.0;
    let mut actors = [make_isotropic_actor(
        0,
        0,
        bounds.max_x - 0.10,
        0.0,
        5.0,
        3.0,
        mass,
        r,
    )];
    let p_before = total_momentum(&actors);
    let ke_before = total_kinetic_energy(&actors);

    let mut audit = AuditGroundTruthRecord::default();
    let hooks = CcdDebugHooks {
        force_dykstra_early_exit: false,
        capture_sub_segments: true,
    };
    run_swept_ccd_step(&mut actors, dt, 1, hooks, &mut audit, &mut [0.0; 10]);

    assert_no_overlap_and_in_bounds(&actors, 1.0e-6);
    assert_sub_segments_cover_full_step(&audit, dt);

    let p_after = total_momentum(&actors);
    let dpx = p_after.0 - p_before.0;
    let dpy = p_after.1 - p_before.1;
    assert!(
        dpx <= 1.0e-9,
        "right wall (+x) must apply inward (-x) impulse, got dpx={dpx:.6}"
    );
    assert!(
        dpy.abs() <= 1.0e-9,
        "frictionless +x wall must not apply spurious tangential impulse, got dpy={dpy:.6}"
    );
    let ke_after = total_kinetic_energy(&actors);
    assert!(
        ke_after <= ke_before + 1.0e-9,
        "wall impact gained kinetic energy: before={ke_before:.6}, after={ke_after:.6}"
    );
}

// ============================================================================
// Group 2: Anisotropic Grazing Sweep, 10-Actor Crowding Continuity & Fallback
// ============================================================================

#[test]
fn axiom_anisotropic_fast_grazing_contact_cannot_tunnel() {
    // Two angled anisotropic torsos (front_half=0.16, side_half=0.45, facing 80 deg).
    // Broad-phase r_max = 0.90. Actor 0 is stationary at (0, 0).
    // Actor 5 starts ~7.0 cm clear of Actor 0 at (-0.6775, 0.549) and moves at
    // vx = 12.0 m/s over dt = 0.1 s. Unperturbed straight-line motion genuinely
    // penetrates by ~6.05 mm (60x EPS_SEP_M), yet the brief overlap window falls
    // strictly between the 8 uniform sample points of pair_toi and tunnels cleanly.
    let dt = 0.1;
    let front_half = 0.16;
    let side_half = 0.45;
    let ang = 80.0_f64.to_radians();
    let (fx, fy) = (libm::cos(ang), libm::sin(ang));
    let bounds = default_bounds(side_half);
    let a0 = make_actor(
        0, 0, 0.0, 0.0, 0.0, 0.0, 100.0, side_half, fx, fy, front_half, side_half, bounds,
    );
    let a5 = make_actor(
        5, 5, -0.6775, 0.549, 12.0, 0.0, 90.0, side_half, fx, fy, front_half, side_half, bounds,
    );

    // Pre-check: well-separated legal initial state (> 5 cm), and unperturbed
    // straight-line motion genuinely penetrates by > 5 mm.
    assert!(
        pair_gap_anisotropic(&a0, &a5) > 0.05,
        "initial state must be strictly separated, got gap={:.6}",
        pair_gap_anisotropic(&a0, &a5)
    );
    let mut min_unperturbed_gap = f64::INFINITY;
    for k in 0..=1000 {
        let t = dt * (k as f64 / 1000.0);
        let mut b_t = a5;
        b_t.x += b_t.vx * t;
        b_t.y += b_t.vy * t;
        min_unperturbed_gap = min_unperturbed_gap.min(pair_gap_anisotropic(&a0, &b_t));
    }
    assert!(
        min_unperturbed_gap < -5.0e-3,
        "test setup must guarantee genuine straight-line penetration, got {min_unperturbed_gap:.6}"
    );

    let mut actors = [a0, a5];
    let mut audit = AuditGroundTruthRecord::default();
    let hooks = CcdDebugHooks {
        force_dykstra_early_exit: false,
        capture_sub_segments: true,
    };
    let pairs = run_swept_ccd_step(&mut actors, dt, 1, hooks, &mut audit, &mut [0.0; 10]);

    assert_sub_segments_cover_full_step(&audit, dt);
    // Verify no tunneling along any captured linear sub-segment.
    let mut min_swept_gap = f64::INFINITY;
    for seg in &audit.ccd_sub_segments {
        for k in 0..=512 {
            let s = k as f64 / 512.0;
            let mut s0 = a0;
            s0.x = seg.start_positions[0].0 + (seg.positions[0].0 - seg.start_positions[0].0) * s;
            s0.y = seg.start_positions[0].1 + (seg.positions[0].1 - seg.start_positions[0].1) * s;
            let mut s5 = a5;
            s5.x = seg.start_positions[5].0 + (seg.positions[5].0 - seg.start_positions[5].0) * s;
            s5.y = seg.start_positions[5].1 + (seg.positions[5].1 - seg.start_positions[5].1) * s;
            min_swept_gap = min_swept_gap.min(pair_gap_anisotropic(&s0, &s5));
        }
    }
    assert!(
        !pairs.is_empty() && min_swept_gap >= -1.0e-4,
        "anisotropic grazing contact tunneled! pairs_len={}, min_swept_gap={min_swept_gap:.6} m (unperturbed={min_unperturbed_gap:.6} m)",
        pairs.len()
    );
}

#[test]
fn axiom_ten_actor_crowding_preserves_full_step_time_continuity_and_momentum() {
    // 10 unequal-mass actors in a strictly legal, non-overlapping ring converging into
    // a single crowded cluster with a shared +x/+y drift velocity (open court, no walls).
    // Because there are no external forces:
    //  - total momentum must be conserved,
    //  - center of mass must advance by V_cm * dt over the FULL tick (catches dropped t_rem
    //    on locked components and velocity-slashing fallbacks),
    //  - every sub-segment must be continuous (no teleport jumps) and non-penetrating.
    let r = 0.28;
    let dt = 0.1;
    let ring_r = 0.92; // chord between adjacent actors = 2*0.92*sin(18 deg) = 0.5686 > 2*r = 0.56
    let drift_vx = 2.4;
    let drift_vy = -1.2;
    let mut actors = Vec::with_capacity(10);
    for slot in 0..10usize {
        let angle = 2.0 * core::f64::consts::PI * (slot as f64) / 10.0;
        let (sx, sy) = (libm::cos(angle), libm::sin(angle));
        let mass = 78.0 + (slot as f64) * 5.0;
        actors.push(make_isotropic_actor(
            slot,
            slot as u8,
            sx * ring_r,
            sy * ring_r,
            -sx * 3.2 + drift_vx,
            -sy * 3.2 + drift_vy,
            mass,
            r,
        ));
    }

    // Legal initial state check.
    assert_no_overlap_and_in_bounds(&actors, 0.0);

    let p_before = total_momentum(&actors);
    let cm_before = center_of_mass(&actors);
    let total_mass: f64 = actors.iter().map(|a| 1.0 / a.inv_mass).sum();
    let max_initial_speed = actors
        .iter()
        .map(|a| libm::hypot(a.vx, a.vy))
        .fold(0.0_f64, f64::max);

    let mut audit = AuditGroundTruthRecord::default();
    let hooks = CcdDebugHooks {
        force_dykstra_early_exit: false,
        capture_sub_segments: true,
    };
    run_swept_ccd_step(&mut actors, dt, 1, hooks, &mut audit, &mut [0.0; 10]);

    assert!(
        !audit
            .warnings
            .iter()
            .any(|w| matches!(w, AuditWarning::DepenetrationFallbackUsed { .. })),
        "legal 10-actor crowding must not trigger grid/radial fallback: {:?}",
        audit.warnings
    );
    assert_no_overlap_and_in_bounds(&actors, 1.0e-4);
    assert_sub_segments_cover_full_step(&audit, dt);

    // Continuity check across every captured sub-segment (no teleportation).
    let speed_bound = max_initial_speed * 2.5;
    for (seg_idx, seg) in audit.ccd_sub_segments.iter().enumerate() {
        let seg_dt = (seg.tau_end - seg.tau_start).max(0.0);
        for slot in 0..10 {
            let disp = libm::hypot(
                seg.positions[slot].0 - seg.start_positions[slot].0,
                seg.positions[slot].1 - seg.start_positions[slot].1,
            );
            assert!(
                disp <= speed_bound * seg_dt + 0.02,
                "discontinuous jump on seg[{seg_idx}] slot {slot}: disp={disp:.4}m over seg_dt={seg_dt:.6}s"
            );
        }
    }

    let p_after = total_momentum(&actors);
    assert!(
        (p_after.0 - p_before.0).abs() <= 1.0e-6 && (p_after.1 - p_before.1).abs() <= 1.0e-6,
        "10-actor open-court crowding broke momentum conservation: before={p_before:?}, after={p_after:?}"
    );

    let cm_after = center_of_mass(&actors);
    let expected_cm_x = cm_before.0 + (p_before.0 / total_mass) * dt;
    let expected_cm_y = cm_before.1 + (p_before.1 / total_mass) * dt;
    assert!(
        (cm_after.0 - expected_cm_x).abs() <= 2.0e-3
            && (cm_after.1 - expected_cm_y).abs() <= 2.0e-3,
        "10-actor crowding dropped remaining step time (locked component freeze): expected CM=({expected_cm_x:.5},{expected_cm_y:.5}), got=({:.5},{:.5})",
        cm_after.0,
        cm_after.1
    );
}

#[test]
fn axiom_forced_nonconvergence_must_not_teleport_or_destroy_momentum() {
    // Illegal overlapping start under forced early exit: fallback must be diagnosable
    // without silently slashing/zeroing momentum or teleporting onto a distant grid.
    let r = 0.28;
    let dt = 0.1;
    let mut actors = [
        make_isotropic_actor(0, 0, -0.20, 0.0, 3.0, 1.5, 80.0, r),
        make_isotropic_actor(5, 5, 0.20, 0.0, -1.0, 1.5, 120.0, r),
    ];
    let p_before = total_momentum(&actors);
    let start_pos = [(actors[0].x, actors[0].y), (actors[1].x, actors[1].y)];

    let mut audit = AuditGroundTruthRecord::default();
    let hooks = CcdDebugHooks {
        force_dykstra_early_exit: true,
        capture_sub_segments: true,
    };
    run_swept_ccd_step(&mut actors, dt, 7, hooks, &mut audit, &mut [0.0; 10]);

    assert_no_overlap_and_in_bounds(&actors, 1.0e-4);

    let p_after = total_momentum(&actors);
    assert!(
        (p_after.0 - p_before.0).abs() <= 1.0e-6 && (p_after.1 - p_before.1).abs() <= 1.0e-6,
        "forced fallback silently destroyed momentum: before={p_before:?}, after={p_after:?}"
    );
    for (i, a) in actors.iter().enumerate() {
        let disp = libm::hypot(a.x - start_pos[i].0, a.y - start_pos[i].1);
        assert!(
            disp <= 0.65,
            "forced fallback teleported actor[{i}] by {disp:.4} m (start={:?}, end=({:.4},{:.4}))",
            start_pos[i],
            a.x,
            a.y
        );
    }
}

// ============================================================================
// Group 3: Bitwise Determinism & Strict 180-Degree Rotational Symmetry
// ============================================================================

#[test]
fn axiom_determinism_and_180_symmetry_open_court_multi_contact() {
    let dt = 0.1;
    let bounds = default_bounds(0.32);
    let base = vec![
        make_actor(
            0, 0, 1.00, 0.20, 4.5, 0.8, 82.0, 0.28, 0.8, 0.6, 0.22, 0.32, bounds,
        ),
        make_actor(
            1, 1, 2.15, 0.85, -3.5, -2.0, 96.0, 0.28, -0.6, 0.8, 0.24, 0.30, bounds,
        ),
        make_actor(
            2, 2, 1.55, -0.65, 0.5, 5.2, 108.0, 0.29, 0.0, 1.0, 0.25, 0.31, bounds,
        ),
        make_actor(
            5, 5, 1.75, 0.25, -4.2, 0.5, 91.0, 0.28, -1.0, 0.0, 0.22, 0.32, bounds,
        ),
        make_actor(
            6, 6, 2.45, -0.15, -5.0, 2.2, 115.0, 0.30, -0.7, -0.7, 0.26, 0.32, bounds,
        ),
        make_actor(
            7, 7, 1.25, 1.05, 2.2, -4.8, 78.0, 0.27, 0.5, -0.8660254, 0.21, 0.29, bounds,
        ),
    ];
    assert_no_overlap_and_in_bounds(&base, 0.0);

    let mut run_a = base.clone();
    let mut run_b = base.clone();
    let mut run_rot = rotate_180(&base);

    let mut audit_a = AuditGroundTruthRecord::default();
    let mut audit_b = AuditGroundTruthRecord::default();
    let mut audit_rot = AuditGroundTruthRecord::default();
    run_swept_ccd_step(
        &mut run_a,
        dt,
        1,
        CcdDebugHooks::default(),
        &mut audit_a,
        &mut [0.0; 10],
    );
    run_swept_ccd_step(
        &mut run_b,
        dt,
        1,
        CcdDebugHooks::default(),
        &mut audit_b,
        &mut [0.0; 10],
    );
    run_swept_ccd_step(
        &mut run_rot,
        dt,
        1,
        CcdDebugHooks::default(),
        &mut audit_rot,
        &mut [0.0; 10],
    );

    assert_bitwise_equal(&run_a, &run_b, "open_court_rerun");
    assert_rotated_180_equal(&run_a, &run_rot, 1.0e-9, "open_court_180_symmetry");
}

#[test]
fn axiom_180_symmetry_wall_and_corner_contact() {
    let r = 0.28;
    let dt = 0.1;
    let b = default_bounds(r);
    let base = vec![
        make_isotropic_actor(0, 0, b.max_x - 0.10, b.max_y - 0.10, 4.0, 3.5, 85.0, r),
        make_isotropic_actor(1, 1, b.max_x - 0.72, b.max_y - 0.12, 4.5, 2.8, 102.0, r),
        make_isotropic_actor(5, 5, b.max_x - 0.12, b.max_y - 0.72, 3.2, 4.8, 118.0, r),
        make_isotropic_actor(6, 6, b.max_x - 0.75, b.max_y - 0.75, 4.2, 4.2, 92.0, r),
    ];
    assert_no_overlap_and_in_bounds(&base, 0.0);

    let mut run_a = base.clone();
    let mut run_b = base.clone();
    let mut run_rot = rotate_180(&base);

    let mut audit_a = AuditGroundTruthRecord::default();
    let mut audit_b = AuditGroundTruthRecord::default();
    let mut audit_rot = AuditGroundTruthRecord::default();
    run_swept_ccd_step(
        &mut run_a,
        dt,
        1,
        CcdDebugHooks::default(),
        &mut audit_a,
        &mut [0.0; 10],
    );
    run_swept_ccd_step(
        &mut run_b,
        dt,
        1,
        CcdDebugHooks::default(),
        &mut audit_b,
        &mut [0.0; 10],
    );
    run_swept_ccd_step(
        &mut run_rot,
        dt,
        1,
        CcdDebugHooks::default(),
        &mut audit_rot,
        &mut [0.0; 10],
    );

    assert_bitwise_equal(&run_a, &run_b, "wall_corner_rerun");
    assert_rotated_180_equal(&run_a, &run_rot, 1.0e-9, "wall_corner_180_symmetry");
}

#[test]
fn axiom_180_symmetry_coincident_degenerate_start() {
    // Two actors start at identical centers with opposite facings and velocities.
    // Under a 180-degree scene rotation, the separation direction must also rotate
    // by 180 degrees (derived from rotatable physical inputs, not world-fixed ID hash).
    let r = 0.28;
    let dt = 0.1;
    let b = default_bounds(r);
    let base = vec![
        make_actor(0, 0, 2.0, 1.5, 1.5, 0.5, 85.0, r, 1.0, 0.0, r, r, b),
        make_actor(5, 5, 2.0, 1.5, -1.5, -0.5, 110.0, r, -1.0, 0.0, r, r, b),
    ];

    let mut run_a = base.clone();
    let mut run_b = base.clone();
    let mut run_rot = rotate_180(&base);

    let mut audit_a = AuditGroundTruthRecord::default();
    let mut audit_b = AuditGroundTruthRecord::default();
    let mut audit_rot = AuditGroundTruthRecord::default();
    run_swept_ccd_step(
        &mut run_a,
        dt,
        1,
        CcdDebugHooks::default(),
        &mut audit_a,
        &mut [0.0; 10],
    );
    run_swept_ccd_step(
        &mut run_b,
        dt,
        1,
        CcdDebugHooks::default(),
        &mut audit_b,
        &mut [0.0; 10],
    );
    run_swept_ccd_step(
        &mut run_rot,
        dt,
        1,
        CcdDebugHooks::default(),
        &mut audit_rot,
        &mut [0.0; 10],
    );

    assert_bitwise_equal(&run_a, &run_b, "coincident_rerun");
    assert_rotated_180_equal(&run_a, &run_rot, 1.0e-9, "coincident_180_symmetry");
}

// ============================================================================
// Group 4: L1 Two-Ledger Body Contact (Real Mass + Bounded Ground-Reaction Accounting)
// ============================================================================

fn make_l1_test_engine(seed: u64) -> SimulationEngine {
    let spec = common::make_init_spec(seed);
    let mut sink = NullSimSink;
    let mut eng = SimulationEngine::new(&spec, &mut sink).expect("engine init");
    eng.state.game_phase = GamePhase::LiveBall;
    eng.state.possession_side = Some(CommandSide::Home);
    // Keep both teams' tested slots identical in attributes so 180-deg symmetry tests
    // isolate geometry/mechanics rather than roster differences.
    eng
}

#[test]
fn axiom_l1_contact_preserves_real_inv_mass_under_braced_stances() {
    let scenarios = [
        (PlayerActionState::SetScreen, PlayerActionState::NavScreen),
        (PlayerActionState::BoxOut, PlayerActionState::Sprint),
        (PlayerActionState::PostBackdown, PlayerActionState::DefSlide),
        (PlayerActionState::Drive, PlayerActionState::DefSlide),
    ];
    let r = 0.30;
    let bounds = default_bounds(r);

    for (idx, (act_h, act_a)) in scenarios.into_iter().enumerate() {
        let mut eng = make_l1_test_engine(900 + idx as u64);
        let rh = usize::from(eng.state.team_states[0].active_lineup_slots[0]);
        let ra = usize::from(eng.state.team_states[1].active_lineup_slots[0]);
        eng.state.players[rh].action_state = act_h;
        eng.state.players[rh].facing_rad = 0.0;
        eng.state.players[rh].z_m = 0.0;
        eng.state.players[rh].vz_m_s = 0.0;
        eng.state.players[ra].action_state = act_a;
        eng.state.players[ra].facing_rad = core::f64::consts::PI;
        eng.state.players[ra].lgp_established_tick = Some(0);
        eng.state.players[ra].z_m = 0.0;
        eng.state.players[ra].vz_m_s = 0.0;

        let inv_h: f64 = 1.0 / 82.0;
        let inv_a: f64 = 1.0 / 118.0;
        let mut actors = [
            make_actor(0, 0, 2.0, 0.0, 2.5, 0.4, 82.0, r, 1.0, 0.0, r, r, bounds),
            make_actor(
                5, 5, 2.62, 0.0, -1.8, -0.2, 118.0, r, -1.0, 0.0, r, r, bounds,
            ),
        ];
        let _ = eng.resolve_body_contact_mechanics(&mut actors);

        assert_eq!(
            actors[0].inv_mass.to_bits(),
            inv_h.to_bits(),
            "scenario {idx} ({act_h:?} vs {act_a:?}) mutated actor[0].inv_mass"
        );
        assert_eq!(
            actors[1].inv_mass.to_bits(),
            inv_a.to_bits(),
            "scenario {idx} ({act_h:?} vs {act_a:?}) mutated actor[1].inv_mass"
        );
    }
}

#[test]
fn axiom_l1_airborne_body_contact_conserves_total_momentum_with_zero_ground_impulse() {
    // When both contacting players are airborne, shoe-floor ground reaction MUST be zero
    // and internal contact impulses must strictly conserve total linear momentum.
    let r = 0.30;
    let bounds = default_bounds(r);
    let mut eng = make_l1_test_engine(910);
    let rh = usize::from(eng.state.team_states[0].active_lineup_slots[0]);
    let ra = usize::from(eng.state.team_states[1].active_lineup_slots[0]);
    eng.state.players[rh].action_state = PlayerActionState::Drive;
    eng.state.players[rh].facing_rad = 0.0;
    eng.state.players[rh].z_m = 0.35;
    eng.state.players[rh].vz_m_s = 1.2;
    eng.state.players[ra].action_state = PlayerActionState::DefSlide;
    eng.state.players[ra].facing_rad = core::f64::consts::PI;
    eng.state.players[ra].lgp_established_tick = Some(0);
    eng.state.players[ra].z_m = 0.25;
    eng.state.players[ra].vz_m_s = 0.8;

    let mut actors = [
        make_actor(0, 0, 1.0, 0.2, 4.2, 0.9, 78.0, r, 1.0, 0.0, r, r, bounds),
        make_actor(
            5, 5, 1.62, 0.25, -1.5, -0.4, 122.0, r, -1.0, 0.0, r, r, bounds,
        ),
    ];
    let p_before = total_momentum(&actors);
    let j_ground = eng.resolve_body_contact_mechanics(&mut actors);
    let p_after = total_momentum(&actors);

    for (i, &(gx, gy)) in j_ground.iter().take(2).enumerate() {
        assert!(
            gx.abs() <= 1.0e-12 && gy.abs() <= 1.0e-12,
            "airborne actor[{i}] must have zero ground impulse, got ({gx:.6e}, {gy:.6e})"
        );
    }
    assert!(
        (p_after.0 - p_before.0).abs() <= 1.0e-9 && (p_after.1 - p_before.1).abs() <= 1.0e-9,
        "airborne contact broke momentum conservation: before={p_before:?}, after={p_after:?}"
    );
}

#[test]
fn axiom_l1_grounded_contact_momentum_delta_equals_bounded_ground_impulse() {
    // Grounded contact across all four archetypes:
    // 1. Total momentum change MUST equal sum of reported external ground-reaction impulses.
    // 2. Every actor's ground-reaction impulse MUST stay inside the physical floor friction cone
    //    ||J_ground|| <= mu_max * m_i * g * dt (mu_max = 1.35, dt = 0.1 s).
    const DT_S: f64 = 0.1;
    const MU_MAX: f64 = 1.35;
    let r = 0.30;
    let bounds = default_bounds(r);
    let scenarios = [
        (
            PlayerActionState::SetScreen,
            PlayerActionState::NavScreen,
            0.2,
            -4.5,
        ),
        (
            PlayerActionState::BoxOut,
            PlayerActionState::Sprint,
            0.0,
            -4.0,
        ),
        (
            PlayerActionState::PostBackdown,
            PlayerActionState::DefSlide,
            1.8,
            0.0,
        ),
        (
            PlayerActionState::Drive,
            PlayerActionState::DefSlide,
            4.4,
            -0.5,
        ),
    ];

    for (idx, (act_h, act_a, vxh, vxa)) in scenarios.into_iter().enumerate() {
        let mut eng = make_l1_test_engine(920 + idx as u64);
        let rh = usize::from(eng.state.team_states[0].active_lineup_slots[0]);
        let ra = usize::from(eng.state.team_states[1].active_lineup_slots[0]);
        eng.state.players[rh].action_state = act_h;
        eng.state.players[rh].facing_rad = 0.0;
        eng.state.players[rh].z_m = 0.0;
        eng.state.players[rh].vz_m_s = 0.0;
        eng.state.players[ra].action_state = act_a;
        eng.state.players[ra].facing_rad = core::f64::consts::PI;
        eng.state.players[ra].lgp_established_tick = Some(0);
        eng.state.players[ra].z_m = 0.0;
        eng.state.players[ra].vz_m_s = 0.0;

        let masses = [84.0, 114.0];
        let mut actors = [
            make_actor(
                0, 0, 3.0, 0.5, vxh, 0.6, masses[0], r, 1.0, 0.0, r, r, bounds,
            ),
            make_actor(
                5, 5, 3.62, 0.5, vxa, -0.4, masses[1], r, -1.0, 0.0, r, r, bounds,
            ),
        ];
        let p_before = total_momentum(&actors);
        let j_ground = eng.resolve_body_contact_mechanics(&mut actors);
        let p_after = total_momentum(&actors);

        let sum_gx: f64 = j_ground[..2].iter().map(|g| g.0).sum();
        let sum_gy: f64 = j_ground[..2].iter().map(|g| g.1).sum();
        let dpx = p_after.0 - p_before.0;
        let dpy = p_after.1 - p_before.1;
        assert!(
            (dpx - sum_gx).abs() <= 1.0e-9 && (dpy - sum_gy).abs() <= 1.0e-9,
            "scenario {idx} ({act_h:?} vs {act_a:?}): momentum delta ({dpx:.6},{dpy:.6}) != sum ground impulse ({sum_gx:.6},{sum_gy:.6})"
        );
        for i in 0..2 {
            let jg_norm = libm::hypot(j_ground[i].0, j_ground[i].1);
            let cap = MU_MAX * masses[i] * GRAVITY_M_S2 * DT_S + 1.0e-9;
            assert!(
                jg_norm <= cap,
                "scenario {idx} actor[{i}]: ground impulse {jg_norm:.4} N*s exceeded floor friction cap {cap:.4} N*s"
            );
        }
    }
}

#[test]
fn axiom_l1_two_ledger_contact_is_180_symmetric_and_bitwise_deterministic() {
    let r = 0.30;
    let bounds = default_bounds(r);
    let run_case = |flip: f64| -> (Vec<CcdActor>, [(f64, f64); 10]) {
        let mut eng = make_l1_test_engine(930);
        // Mirror attributes identically between Home[0] and Away[0].
        eng.teams[1].players[0] = eng.teams[0].players[0].clone();
        let rh = usize::from(eng.state.team_states[0].active_lineup_slots[0]);
        let ra = usize::from(eng.state.team_states[1].active_lineup_slots[0]);
        eng.state.players[rh].action_state = PlayerActionState::Drive;
        eng.state.players[rh].facing_rad = if flip > 0.0 {
            0.0
        } else {
            core::f64::consts::PI
        };
        eng.state.players[rh].z_m = 0.0;
        eng.state.players[ra].action_state = PlayerActionState::BoxOut;
        eng.state.players[ra].facing_rad = if flip > 0.0 {
            core::f64::consts::PI
        } else {
            0.0
        };
        eng.state.players[ra].lgp_established_tick = Some(0);
        eng.state.players[ra].z_m = 0.0;

        let mut actors = vec![
            make_actor(
                0,
                0,
                2.0 * flip,
                0.8 * flip,
                3.8 * flip,
                -0.7 * flip,
                88.0,
                r,
                flip,
                0.0,
                r,
                r,
                bounds,
            ),
            make_actor(
                5,
                5,
                2.62 * flip,
                0.8 * flip,
                -1.2 * flip,
                0.5 * flip,
                108.0,
                r,
                -flip,
                0.0,
                r,
                r,
                bounds,
            ),
        ];
        let jg = eng.resolve_body_contact_mechanics(&mut actors);
        (actors, jg)
    };

    let (a1, g1) = run_case(1.0);
    let (a2, g2) = run_case(1.0);
    let (ar, gr) = run_case(-1.0);

    assert_bitwise_equal(&a1, &a2, "l1_contact_rerun");
    for i in 0..2 {
        assert_eq!(g1[i].0.to_bits(), g2[i].0.to_bits());
        assert_eq!(g1[i].1.to_bits(), g2[i].1.to_bits());
    }
    assert_rotated_180_equal(&a1, &ar, 1.0e-9, "l1_contact_180_symmetry");
    for i in 0..2 {
        assert!(
            (g1[i].0 + gr[i].0).abs() <= 1.0e-9 && (g1[i].1 + gr[i].1).abs() <= 1.0e-9,
            "l1 ground impulse 180-deg symmetry broken on actor[{i}]: orig={:?} rot={:?}",
            g1[i],
            gr[i]
        );
    }
}

// ============================================================================
// Group 5: Sideline as Rule Line (Not Wall), Ballistic Takeoff & Landing Tick
// ============================================================================

fn park_all_players_far(eng: &mut SimulationEngine) {
    for team_idx in 0..2 {
        for pos in 0..5 {
            let r = usize::from(eng.state.team_states[team_idx].active_lineup_slots[pos]);
            eng.state.players[r].x_m = if team_idx == 0 { -9.0 } else { 9.0 };
            eng.state.players[r].y_m = (pos as f64 - 2.0) * 2.2;
            eng.state.players[r].vx_m_s = 0.0;
            eng.state.players[r].vy_m_s = 0.0;
            eng.state.players[r].z_m = 0.0;
            eng.state.players[r].vz_m_s = 0.0;
            eng.state.players[r].action_state = PlayerActionState::Idle;
            eng.state.players[r].action_timer_ds = 0;
            eng.state.players[r].oob_reentry_pending = false;
        }
    }
}

#[test]
fn axiom_takeoff_near_sideline_and_landing_tick_preserve_horizontal_velocity() {
    // A player jumping near the sideline must keep horizontal velocity unchanged at takeoff,
    // throughout airborne flight, AND on the landing tick (no premature ground braking
    // before the tick's horizontal displacement finishes).
    let mut eng = make_l1_test_engine(950);
    park_all_players_far(&mut eng);
    // Give possession to Away slot 5 far away so Home slot 0 is an isolated off-ball jumper.
    eng.state.possession_side = Some(CommandSide::Away);
    eng.state.ball.owner_slot = Some(5);
    let r5 = usize::from(eng.state.team_states[1].active_lineup_slots[0]);
    eng.state.ball.position_m = [eng.state.players[r5].x_m, eng.state.players[r5].y_m, 1.0];

    let r0 = usize::from(eng.state.team_states[0].active_lineup_slots[0]);
    let half_w = eng.geom.half_width_m;
    eng.state.players[r0].x_m = 0.0;
    eng.state.players[r0].y_m = half_w - 0.35;
    eng.state.players[r0].vx_m_s = 1.0;
    eng.state.players[r0].vy_m_s = 3.5;
    eng.state.players[r0].z_m = 0.0;
    eng.state.players[r0].vz_m_s = 2.0; // flight_s = 2*2.0/9.81 ≈ 0.408s -> lands on tick 5

    let mut sink = NullSimSink;
    let mut landed_tick = None;
    for tick in 1..=6 {
        let was_airborne = eng.state.players[r0].z_m > 0.0 || eng.state.players[r0].vz_m_s > 0.0;
        let _ = eng.step(&mut sink);
        let p = &eng.state.players[r0];
        let now_grounded = p.z_m <= 0.0 && p.vz_m_s <= 0.0;
        if was_airborne {
            assert!(
                (p.vx_m_s - 1.0).abs() < 1.0e-9 && (p.vy_m_s - 3.5).abs() < 1.0e-9,
                "tick {tick} (now_grounded={now_grounded}): airborne/landing tick must preserve horizontal velocity (1.0, 3.5), got ({}, {})",
                p.vx_m_s,
                p.vy_m_s
            );
        }
        if was_airborne && now_grounded {
            landed_tick = Some(tick);
            assert!(
                p.y_m > half_w,
                "ballistic jump near sideline must naturally carry player across y={half_w}, got y={}",
                p.y_m
            );
            break;
        }
    }
    assert!(
        landed_tick.is_some(),
        "jumper must land within 6 ticks (0.6s)"
    );
}

#[test]
fn axiom_ball_handler_and_offball_cross_sideline_identically_and_l2_adjudicates_oob() {
    // Sideline is a rule line, not an invisible wall: a grounded ball-handler with outward
    // momentum crosses the sideline just like an off-ball player, and L2 rules call OOB.
    let run_crossing = |is_handler: bool| {
        let mut eng = make_l1_test_engine(960);
        park_all_players_far(&mut eng);
        let r0 = usize::from(eng.state.team_states[0].active_lineup_slots[0]);
        let half_w = eng.geom.half_width_m;
        eng.state.players[r0].x_m = 0.0;
        eng.state.players[r0].y_m = half_w - 0.12;
        eng.state.players[r0].vx_m_s = 0.0;
        eng.state.players[r0].vy_m_s = 6.0; // high outward momentum, crosses in 0.1s
        eng.state.players[r0].facing_rad = core::f64::consts::FRAC_PI_2;

        if is_handler {
            eng.state.possession_side = Some(CommandSide::Home);
            eng.state.ball.owner_slot = Some(0);
            eng.state.ball.position_m = [0.0, half_w - 0.12, 1.0];
        } else {
            eng.state.possession_side = Some(CommandSide::Away);
            eng.state.ball.owner_slot = Some(5);
            let r5 = usize::from(eng.state.team_states[1].active_lineup_slots[0]);
            eng.state.ball.position_m = [eng.state.players[r5].x_m, eng.state.players[r5].y_m, 1.0];
        }
        let mut sink = NullSimSink;
        let _ = eng.step(&mut sink);
        (
            eng.state.players[r0].y_m,
            half_w,
            eng.state.game_phase,
            eng.state.possession_side,
        )
    };

    let (y_offball, half_w, phase_offball, _) = run_crossing(false);
    let (y_handler, _, phase_handler, poss_handler) = run_crossing(true);

    assert!(
        y_offball > half_w,
        "off-ball player with outward momentum must cross sideline y={half_w}, got {y_offball}"
    );
    assert!(
        y_handler > half_w,
        "ball-handler must NOT hit an invisible sideline wall at y={half_w}, got {y_handler}"
    );
    assert_eq!(phase_offball, GamePhase::LiveBall);
    assert_ne!(
        phase_handler,
        GamePhase::LiveBall,
        "L2 rules must adjudicate Out-Of-Bounds when ball-handler crosses sideline (poss={poss_handler:?})"
    );
}

// ============================================================================
// Group 6: Full 5v5 Live Simulation Physical Integrity & Bitwise Determinism
// ============================================================================

#[test]
fn axiom_full_5v5_quarter_zero_nan_zero_fallback_bounded_oob_and_deterministic() {
    use hoops_core::{
        AuditWarning, GameRecordEventPayload, RuleCode, StepStatus, VecSimSink, ROSTER_IDX_NONE,
    };

    let run_quarter = |seed: u64| {
        let spec = common::make_init_spec(seed);
        let mut sink = VecSimSink::default();
        let mut eng = SimulationEngine::new(&spec, &mut sink).expect("engine init");
        let mut ticks = 0_u32;
        let mut fallback_warnings = 0_u32;
        let mut max_speed = 0.0_f64;

        let mut cmds = Vec::new();
        while eng.state.quarter == 1 && ticks < 12_000 {
            match hoops_core::step_with_batch_ai(&mut eng, &mut sink, &mut cmds) {
                StepStatus::TickCompleted { .. } | StepStatus::AwaitingPostWhistle { .. } => {}
                _ => break,
            }
            ticks += 1;
            if eng
                .pending_audit
                .warnings
                .iter()
                .any(|w| matches!(w, AuditWarning::DepenetrationFallbackUsed { .. }))
            {
                fallback_warnings += 1;
            }
            for team_idx in 0..2 {
                for &r in &eng.state.team_states[team_idx].active_lineup_slots {
                    if r == ROSTER_IDX_NONE {
                        continue;
                    }
                    let p = &eng.state.players[usize::from(r)];
                    assert!(
                        p.x_m.is_finite()
                            && p.y_m.is_finite()
                            && p.z_m.is_finite()
                            && p.vx_m_s.is_finite()
                            && p.vy_m_s.is_finite()
                            && p.vz_m_s.is_finite(),
                        "non-finite player state on seed {seed} tick {ticks}"
                    );
                    let spd = p.vx_m_s.hypot(p.vy_m_s);
                    if spd > max_speed {
                        max_speed = spd;
                    }
                }
            }
            let b = &eng.state.ball;
            assert!(
                b.position_m.iter().all(|v| v.is_finite())
                    && b.velocity_m_s.iter().all(|v| v.is_finite()),
                "non-finite ball state on seed {seed} tick {ticks}"
            );
        }

        let oob_count = sink
            .events
            .iter()
            .filter(|e| {
                matches!(
                    e.payload,
                    GameRecordEventPayload::ViolationTriggered { rule_code, .. }
                        if rule_code == RuleCode::VIO_OOB as u16
                )
            })
            .count();
        let score = (
            eng.state.team_states[0].score_on_court,
            eng.state.team_states[1].score_on_court,
        );
        let final_hash = eng.last_hashes.0;
        (
            ticks,
            score,
            oob_count,
            fallback_warnings,
            max_speed,
            final_hash,
        )
    };

    let (t1, s1, oob1, fb1, vmax1, h1) = run_quarter(2026);
    let (t2, s2, oob2, fb2, _vmax2, h2) = run_quarter(2026);

    assert_eq!(t1, t2, "bitwise deterministic tick count");
    assert_eq!(s1, s2, "bitwise deterministic score");
    assert_eq!(oob1, oob2, "bitwise deterministic OOB count");
    assert_eq!(h1, h2, "bitwise deterministic final state hash");
    assert_eq!(
        fb1, 0,
        "legal 5v5 quarter must not trigger DepenetrationFallbackUsed (got {fb1})"
    );
    assert_eq!(fb2, 0);
    assert!(
        s1.0 + s1.1 >= 25,
        "quarter must produce realistic live basketball scoring, got {s1:?} in {t1} ticks"
    );
    assert!(
        oob1 <= 15,
        "removing invisible sideline wall must not cause excessive OOB turnovers (got {oob1} in Q1)"
    );
    assert!(
        vmax1 < 14.0,
        "player horizontal speed must stay physically bounded (max={vmax1:.2} m/s)"
    );
}

// ============================================================================
// Group 6: Ground Locomotion Role-Blindness & Backcourt 1v1 Containment Axioms
// ============================================================================

fn equalize_slot_pair_attributes(
    eng: &mut SimulationEngine,
    slot_a: usize,
    slot_b: usize,
    val: u8,
) {
    use hoops_core::config_ir::AttrIdx;
    for slot in [slot_a, slot_b] {
        let team_idx = slot / 5;
        let r = usize::from(eng.state.team_states[team_idx].active_lineup_slots[slot % 5]);
        let rank = r - team_idx * 15;
        let snap = &mut eng.teams[team_idx].players[rank];
        snap.attributes[AttrIdx::TopSpeed] = val;
        snap.attributes[AttrIdx::Acceleration] = val;
        snap.attributes[AttrIdx::LateralAgility] = val;
        snap.attributes[AttrIdx::BallHandle] = val;
        snap.attributes[AttrIdx::PerimeterDefense] = val;
        snap.attributes[AttrIdx::HelpDefenseIq] = val;
        let p = &mut eng.state.players[r];
        p.burst_energy = 100.0;
        p.contact_recovery_ticks = 0;
    }
}

#[test]
fn axiom_l1_ground_locomotion_is_role_blind_and_handler_dribble_bounded() {
    // 1. Role-blind ground acceleration: equal-attribute off-ball defender, off-ball offensive
    //    player, and driving ball-handler must share the same physical ground acceleration ceiling
    //    (a dribbling handler must NOT receive a super-physical first-step burst above off-ball).
    let measure_1tick_accel = |role: &str| -> f64 {
        let mut eng = make_l1_test_engine(1101);
        park_all_players_far(&mut eng);
        equalize_slot_pair_attributes(&mut eng, 0, 5, 82);
        let r0 = usize::from(eng.state.team_states[0].active_lineup_slots[0]);
        let r5 = usize::from(eng.state.team_states[1].active_lineup_slots[0]);

        let (test_slot, test_r) = match role {
            "offball_def" => {
                eng.state.possession_side = Some(CommandSide::Home);
                eng.state.ball.owner_slot = Some(1);
                let r1 = usize::from(eng.state.team_states[0].active_lineup_slots[1]);
                eng.state.ball.position_m =
                    [eng.state.players[r1].x_m, eng.state.players[r1].y_m, 1.0];
                (5usize, r5)
            }
            "offball_off" => {
                eng.state.possession_side = Some(CommandSide::Home);
                eng.state.ball.owner_slot = Some(1);
                let r1 = usize::from(eng.state.team_states[0].active_lineup_slots[1]);
                eng.state.ball.position_m =
                    [eng.state.players[r1].x_m, eng.state.players[r1].y_m, 1.0];
                (0usize, r0)
            }
            "handler_drive" => {
                eng.state.possession_side = Some(CommandSide::Home);
                eng.state.ball.owner_slot = Some(0);
                eng.state.ball.ball_state = hoops_core::enums::BallState::Dribble;
                eng.state.ball.position_m = [-8.0, 0.0, 0.9];
                eng.state.players[r0].action_state = PlayerActionState::Drive;
                eng.state.players[r0].action_timer_ds = 6;
                (0usize, r0)
            }
            _ => unreachable!(),
        };

        eng.state.players[test_r].x_m = -8.0;
        eng.state.players[test_r].y_m = 0.0;
        eng.state.players[test_r].vx_m_s = 0.0;
        eng.state.players[test_r].vy_m_s = 0.0;
        eng.state.players[test_r].facing_rad = 0.0; // facing +x

        eng.player_harnesses[test_slot].motor.active = true;
        eng.player_harnesses[test_slot].motor.target_xy = [8.0, 0.0];
        eng.player_harnesses[test_slot].motor.facing_rad = 0.0;
        eng.player_harnesses[test_slot].motor.speed_mode =
            hoops_core::engine::l3_cognition::SpeedMode::Sprint;
        if role == "handler_drive" {
            eng.player_harnesses[test_slot].motor.action_override = Some(PlayerActionState::Drive);
        }

        eng.step_l1_kinematics_only();
        eng.state.players[test_r].vx_m_s
    };

    let dv_def = measure_1tick_accel("offball_def");
    let dv_off = measure_1tick_accel("offball_off");
    let dv_drive = measure_1tick_accel("handler_drive");

    assert!(
        (dv_def - dv_off).abs() < 1.0e-9,
        "L1 ground acceleration must be role-blind: offball_def={dv_def:.6} vs offball_off={dv_off:.6}"
    );
    assert!(
        dv_drive <= dv_def + 1.0e-9,
        "dribbling handler must not accelerate faster than equal-attribute off-ball player: drive={dv_drive:.6} vs offball={dv_def:.6}"
    );

    // 2. Backcourt dribbling handler speed must still obey dribble-cadence cap (cannot bypass
    //    dribble speed limit when action_state != Drive in backcourt).
    let mut eng = make_l1_test_engine(1102);
    park_all_players_far(&mut eng);
    equalize_slot_pair_attributes(&mut eng, 0, 5, 82);
    let r0 = usize::from(eng.state.team_states[0].active_lineup_slots[0]);
    eng.state.possession_side = Some(CommandSide::Home);
    eng.state.ball.owner_slot = Some(0);
    eng.state.ball.ball_state = hoops_core::enums::BallState::Dribble;
    eng.state.players[r0].x_m = -12.0;
    eng.state.players[r0].y_m = 0.0;
    eng.state.players[r0].facing_rad = 0.0;
    eng.state.players[r0].action_state = PlayerActionState::Sprint; // non-Drive in backcourt
    eng.state.ball.position_m = [-12.0, 0.0, 0.9];

    let max_offball = eng.tunables.physics.max_offball_speed_min_max_m_s[0]
        + (82.0 / 99.0)
            * (eng.tunables.physics.max_offball_speed_min_max_m_s[1]
                - eng.tunables.physics.max_offball_speed_min_max_m_s[0]);
    let expected_dribble_cap = max_offball * (0.74 + 0.06 * (82.0 / 99.0));

    for _ in 0..16 {
        eng.player_harnesses[0].motor.active = true;
        eng.player_harnesses[0].motor.target_xy = [10.0, 0.0];
        eng.player_harnesses[0].motor.facing_rad = 0.0;
        eng.player_harnesses[0].motor.speed_mode =
            hoops_core::engine::l3_cognition::SpeedMode::Sprint;
        eng.player_harnesses[0].motor.action_override = Some(PlayerActionState::Sprint);
        eng.step_l1_kinematics_only();
    }
    let final_v = eng.state.players[r0].vx_m_s;
    assert!(
        final_v <= expected_dribble_cap + 0.05,
        "backcourt dribbling handler bypassed dribble speed cap: final_v={final_v:.3} > cap={expected_dribble_cap:.3}"
    );
}

#[test]
fn axiom_defslide_no_double_anisotropy_discount() {
    // SpeedMode::DefSlide must not stack a 0.70 tempo discount on top of L1's anisotropy
    // envelope (lateral_cap / backward_cap).
    let run_slide = |start_xy: [f64; 2], target_xy: [f64; 2]| -> f64 {
        let mut eng = make_l1_test_engine(1103);
        park_all_players_far(&mut eng);
        equalize_slot_pair_attributes(&mut eng, 0, 5, 82);
        let r5 = usize::from(eng.state.team_states[1].active_lineup_slots[0]);
        eng.state.possession_side = Some(CommandSide::Home);
        eng.state.ball.owner_slot = Some(1);
        let r1 = usize::from(eng.state.team_states[0].active_lineup_slots[1]);
        eng.state.ball.position_m = [eng.state.players[r1].x_m, eng.state.players[r1].y_m, 1.0];

        eng.state.players[r5].x_m = start_xy[0];
        eng.state.players[r5].y_m = start_xy[1];
        eng.state.players[r5].vx_m_s = 0.0;
        eng.state.players[r5].vy_m_s = 0.0;
        eng.state.players[r5].facing_rad = core::f64::consts::PI; // facing -x

        let mut peak_v = 0.0_f64;
        for _ in 0..16 {
            eng.player_harnesses[5].motor.active = true;
            eng.player_harnesses[5].motor.target_xy = target_xy;
            eng.player_harnesses[5].motor.facing_rad = core::f64::consts::PI;
            eng.player_harnesses[5].motor.speed_mode =
                hoops_core::engine::l3_cognition::SpeedMode::DefSlide;
            eng.player_harnesses[5].motor.action_override = Some(PlayerActionState::DefSlide);
            eng.step_l1_kinematics_only();
            let v = eng.state.players[r5]
                .vx_m_s
                .hypot(eng.state.players[r5].vy_m_s);
            if v > peak_v {
                peak_v = v;
            }
        }
        peak_v
    };

    let eng_ref = make_l1_test_engine(1103);
    let max_spd = eng_ref.tunables.physics.max_offball_speed_min_max_m_s[0]
        + (82.0 / 99.0)
            * (eng_ref.tunables.physics.max_offball_speed_min_max_m_s[1]
                - eng_ref.tunables.physics.max_offball_speed_min_max_m_s[0]);
    let lat_cap = eng_ref.tunables.physics.locomotion_params[0];
    let back_cap = eng_ref.tunables.physics.locomotion_params[1];

    let v_lat = run_slide([0.0, -5.8], [0.0, 6.0]); // pure lateral (+y while facing -x)
    let v_back = run_slide([-5.0, 0.0], [10.0, 0.0]); // pure backpedal (+x while facing -x)

    assert!(
        v_lat >= max_spd * lat_cap * 0.90,
        "DefSlide lateral speed double-discounted: v_lat={v_lat:.3} < 0.90 * {:.3}",
        max_spd * lat_cap
    );
    assert!(
        v_back >= max_spd * back_cap * 0.90,
        "DefSlide backpedal speed double-discounted: v_back={v_back:.3} < 0.90 * {:.3}",
        max_spd * back_cap
    );
}

#[test]
fn axiom_equal_attribute_backcourt_1v1_defender_contains_and_turns_hip() {
    // Full-court press 1v1 with identical attributes (82 across the board):
    // A dribbling handler starting at x=-10.5m pushing toward +x must NOT casually blow past
    // an equal-attribute defender positioned 1.4m ahead at x=-9.1m facing the handler.
    let mut eng = make_l1_test_engine(1104);
    park_all_players_far(&mut eng);
    equalize_slot_pair_attributes(&mut eng, 0, 5, 82);
    // Park the other 8 players on the far opposite side/wing so this is a clean 1v1.
    for pos in 1..5 {
        let rh = usize::from(eng.state.team_states[0].active_lineup_slots[pos]);
        let ra = usize::from(eng.state.team_states[1].active_lineup_slots[pos]);
        eng.state.players[rh].x_m = 6.0 + pos as f64 * 1.2;
        eng.state.players[rh].y_m = 5.5;
        eng.state.players[ra].x_m = 6.5 + pos as f64 * 1.2;
        eng.state.players[ra].y_m = 5.0;
    }

    let r0 = usize::from(eng.state.team_states[0].active_lineup_slots[0]);
    let r5 = usize::from(eng.state.team_states[1].active_lineup_slots[0]);
    eng.state.possession_side = Some(CommandSide::Home);
    eng.state.ball.owner_slot = Some(0);
    eng.state.ball.ball_state = hoops_core::enums::BallState::Dribble;
    eng.state.ball.position_m = [-10.5, 0.0, 0.9];
    eng.state.full_court_press[1] = true;

    eng.state.players[r0].x_m = -10.5;
    eng.state.players[r0].y_m = 0.0;
    eng.state.players[r0].vx_m_s = 0.0;
    eng.state.players[r0].vy_m_s = 0.0;
    eng.state.players[r0].facing_rad = 0.0;

    eng.state.players[r5].x_m = -9.1;
    eng.state.players[r5].y_m = 0.0;
    eng.state.players[r5].vx_m_s = 0.0;
    eng.state.players[r5].vy_m_s = 0.0;
    eng.state.players[r5].facing_rad = core::f64::consts::PI;

    let mut sink = NullSimSink;
    let mut min_rim_margin = f64::INFINITY;
    let mut max_def_facing_cos = -1.0_f64;

    for _ in 0..25 {
        let _ = eng.step(&mut sink);
        if eng.state.ball.owner_slot != Some(0) {
            break;
        }
        let hx = eng.state.players[r0].x_m;
        let dx = eng.state.players[r5].x_m;
        let margin = dx - hx; // positive = defender stays between handler and +x rim
        if margin < min_rim_margin {
            min_rim_margin = margin;
        }
        let fcos = libm::cos(eng.state.players[r5].facing_rad);
        if fcos > max_def_facing_cos {
            max_def_facing_cos = fcos;
        }
    }

    assert!(
        min_rim_margin >= -0.35,
        "equal-attribute defender was blown past in backcourt 1v1: min (def_x - handler_x) = {min_rim_margin:.3}m"
    );
    assert!(
        max_def_facing_cos > -0.2,
        "defender stayed locked in pure backpedal instead of opening hips to stay ahead: max cos(facing)={max_def_facing_cos:.3}"
    );
}

// ============================================================================
// Group 7: L1 Rule-Blindness, No Duplicate Avoidance, No Discrete Tick Freeze
// ============================================================================

#[test]
fn axiom_l1_is_rule_blind_no_halfcourt_wall_or_paint_hijack() {
    // 1. Half-court line is a rule line (L2), NOT an L1 invisible wall.
    //    A frontcourt ball handler commanded toward backcourt must cross x = 0 freely.
    let mut eng = make_l1_test_engine(1201);
    park_all_players_far(&mut eng);
    equalize_slot_pair_attributes(&mut eng, 0, 5, 82);
    let r0 = usize::from(eng.state.team_states[0].active_lineup_slots[0]);
    eng.state.possession_side = Some(CommandSide::Home);
    eng.state.ball_in_frontcourt = true;
    eng.state.ball.owner_slot = Some(0);
    eng.state.ball.ball_state = hoops_core::enums::BallState::Dribble;
    eng.state.players[r0].x_m = 1.0;
    eng.state.players[r0].y_m = 0.0;
    eng.state.players[r0].vx_m_s = 0.0;
    eng.state.players[r0].vy_m_s = 0.0;
    eng.state.players[r0].facing_rad = core::f64::consts::PI; // facing -x
    eng.state.ball.position_m = [1.0, 0.0, 0.9];

    for _ in 0..8 {
        eng.player_harnesses[0].motor.active = true;
        eng.player_harnesses[0].motor.target_xy = [-4.0, 0.0];
        eng.player_harnesses[0].motor.facing_rad = core::f64::consts::PI;
        eng.player_harnesses[0].motor.speed_mode =
            hoops_core::engine::l3_cognition::SpeedMode::Sprint;
        eng.player_harnesses[0].motor.action_override = None;
        eng.step_l1_kinematics_only();
    }
    assert!(
        eng.state.players[r0].x_m < 0.0 && eng.state.players[r0].vx_m_s < -1.0,
        "L1 erected an invisible half-court wall: x_m={:.3}, vx={:.3}",
        eng.state.players[r0].x_m,
        eng.state.players[r0].vx_m_s
    );

    // 2. 3-second lane timers are L2 rules + L3 cognition, NEVER L1 target hijacks.
    let mut eng2 = make_l1_test_engine(1202);
    park_all_players_far(&mut eng2);
    equalize_slot_pair_attributes(&mut eng2, 1, 6, 82);
    eng2.state.possession_side = Some(CommandSide::Home);
    eng2.state.ball_in_frontcourt = true;
    eng2.state.ball.owner_slot = Some(0);
    eng2.ruleset.clocks.defensive_3sec_enabled = true;

    let r_off = usize::from(eng2.state.team_states[0].active_lineup_slots[1]);
    let r_def = usize::from(eng2.state.team_states[1].active_lineup_slots[1]);
    // Both inside the +x paint, commanded to stay/move deeper toward (+12.0, 0.0)
    eng2.state.players[r_off].x_m = 10.5;
    eng2.state.players[r_off].y_m = 0.0;
    eng2.state.players[r_off].facing_rad = 0.0;
    eng2.state.players[r_off].paint_timer_ds = 25;

    eng2.state.players[r_def].x_m = 10.5;
    eng2.state.players[r_def].y_m = 1.6;
    eng2.state.players[r_def].facing_rad = 0.0;
    eng2.state.players[r_def].paint_timer_ds = 25;

    eng2.player_harnesses[1].motor.active = true;
    eng2.player_harnesses[1].motor.target_xy = [12.0, 0.0];
    eng2.player_harnesses[1].motor.facing_rad = 0.0;
    eng2.player_harnesses[1].motor.speed_mode = hoops_core::engine::l3_cognition::SpeedMode::Sprint;

    eng2.player_harnesses[6].motor.active = true;
    eng2.player_harnesses[6].motor.target_xy = [12.0, 1.6];
    eng2.player_harnesses[6].motor.facing_rad = 0.0;
    eng2.player_harnesses[6].motor.speed_mode = hoops_core::engine::l3_cognition::SpeedMode::Sprint;

    eng2.step_l1_kinematics_only();

    assert!(
        eng2.state.players[r_off].vx_m_s > 0.3 && eng2.state.players[r_off].vy_m_s.abs() < 1.0e-6,
        "L1 hijacked offensive player's target due to paint_timer_ds: v=({:.3}, {:.3})",
        eng2.state.players[r_off].vx_m_s,
        eng2.state.players[r_off].vy_m_s
    );
    assert!(
        eng2.state.players[r_def].vx_m_s > 0.3 && eng2.state.players[r_def].vy_m_s.abs() < 1.0e-6,
        "L1 hijacked defensive player's target due to paint_timer_ds: v=({:.3}, {:.3})",
        eng2.state.players[r_def].vx_m_s,
        eng2.state.players[r_def].vy_m_s
    );
}

#[test]
fn axiom_l1_has_no_duplicate_teammate_repulsion() {
    // Teammate spacing belongs solely to L3 (apply_local_potential_field) and rigid-body CCD.
    // L1 must NOT inject phantom lateral repulsion between non-colliding teammates 1.2m apart.
    let mut eng = make_l1_test_engine(1203);
    park_all_players_far(&mut eng);
    equalize_slot_pair_attributes(&mut eng, 1, 2, 82);
    eng.state.possession_side = Some(CommandSide::Home);
    eng.state.ball_in_frontcourt = true;
    eng.state.ball.owner_slot = Some(0);

    let r1 = usize::from(eng.state.team_states[0].active_lineup_slots[1]);
    let r2 = usize::from(eng.state.team_states[0].active_lineup_slots[2]);
    eng.state.players[r1].x_m = 5.0;
    eng.state.players[r1].y_m = 0.0;
    eng.state.players[r1].facing_rad = 0.0;
    eng.state.players[r2].x_m = 5.0;
    eng.state.players[r2].y_m = 1.2;
    eng.state.players[r2].facing_rad = 0.0;

    eng.player_harnesses[1].motor.active = true;
    eng.player_harnesses[1].motor.target_xy = [10.0, 0.0];
    eng.player_harnesses[1].motor.facing_rad = 0.0;
    eng.player_harnesses[1].motor.speed_mode = hoops_core::engine::l3_cognition::SpeedMode::Sprint;

    eng.player_harnesses[2].motor.active = true;
    eng.player_harnesses[2].motor.target_xy = [5.0, 1.2];
    eng.player_harnesses[2].motor.facing_rad = 0.0;
    eng.player_harnesses[2].motor.speed_mode =
        hoops_core::engine::l3_cognition::SpeedMode::HoldGround;

    eng.step_l1_kinematics_only();

    assert!(
        eng.state.players[r1].vx_m_s > 0.3 && eng.state.players[r1].vy_m_s.abs() < 1.0e-6,
        "L1 injected duplicate teammate avoidance lateral velocity: v=({:.4}, {:.4})",
        eng.state.players[r1].vx_m_s,
        eng.state.players[r1].vy_m_s
    );
}

#[test]
fn axiom_l1_has_no_discrete_catch_freeze_or_tick_recovery_penalty() {
    // 1. No hardcoded catch freeze (hold_plant: pass_age <= 7 && p_timer + pass_age == 9).
    let mut eng = make_l1_test_engine(1204);
    park_all_players_far(&mut eng);
    equalize_slot_pair_attributes(&mut eng, 0, 5, 82);
    let r0 = usize::from(eng.state.team_states[0].active_lineup_slots[0]);
    let r1 = eng.state.team_states[0].active_lineup_slots[1];
    eng.state.sim_tick = 11;
    eng.state.possession_side = Some(CommandSide::Home);
    eng.state.ball_in_frontcourt = true;
    eng.state.ball.owner_slot = Some(0);
    eng.state.ball.last_pass_completed_tick = 10;
    eng.state.ball.last_passer_roster_idx = Some(r1);
    eng.state.players[r0].x_m = 6.0;
    eng.state.players[r0].y_m = 0.0;
    eng.state.players[r0].facing_rad = 0.0;
    eng.state.players[r0].action_state = PlayerActionState::Catch;
    eng.state.players[r0].action_timer_ds = 8; // pass_age(1) + p_timer(8) == 9
    eng.state.players[r0].footwork.gather_tick = Some(10);
    eng.state.players[r0].footwork.dribble_status =
        hoops_core::enums::DribbleStatus::LiveTripleThreat;

    eng.player_harnesses[0].motor.active = true;
    eng.player_harnesses[0].motor.target_xy = [11.0, 0.0];
    eng.player_harnesses[0].motor.facing_rad = 0.0;
    eng.player_harnesses[0].motor.speed_mode = hoops_core::engine::l3_cognition::SpeedMode::Sprint;
    eng.step_l1_kinematics_only();

    assert!(
        eng.state.players[r0].vx_m_s > 0.3,
        "L1 froze newly caught receiver with hardcoded hold_plant: vx={:.4}",
        eng.state.players[r0].vx_m_s
    );

    // 2. No discrete contact_recovery_ticks penalty on L1 ground acceleration or turn rate.
    let run_one = |rec_ticks: u8| -> (f64, f64, f64) {
        let mut e = make_l1_test_engine(1205);
        park_all_players_far(&mut e);
        equalize_slot_pair_attributes(&mut e, 1, 6, 82);
        let r = usize::from(e.state.team_states[1].active_lineup_slots[1]);
        e.state.possession_side = Some(CommandSide::Home);
        e.state.ball.owner_slot = Some(0);
        e.state.players[r].x_m = 4.0;
        e.state.players[r].y_m = 0.0;
        e.state.players[r].facing_rad = 0.0;
        e.state.players[r].contact_recovery_ticks = rec_ticks;

        e.player_harnesses[6].motor.active = true;
        e.player_harnesses[6].motor.target_xy = [9.0, 3.0];
        e.player_harnesses[6].motor.facing_rad = 1.2;
        e.player_harnesses[6].motor.speed_mode =
            hoops_core::engine::l3_cognition::SpeedMode::Sprint;
        e.step_l1_kinematics_only();
        (
            e.state.players[r].vx_m_s,
            e.state.players[r].vy_m_s,
            e.state.players[r].facing_rad,
        )
    };
    let (vx0, vy0, f0) = run_one(0);
    let (vx4, vy4, f4) = run_one(4);
    assert!(
        (vx0 - vx4).abs() < 1.0e-9 && (vy0 - vy4).abs() < 1.0e-9 && (f0 - f4).abs() < 1.0e-9,
        "L1 applied discrete contact_recovery_ticks penalty: rec=0 -> ({vx0:.4},{vy0:.4},f={f0:.4}) vs rec=4 -> ({vx4:.4},{vy4:.4},f={f4:.4})"
    );
}

#[test]
fn axiom_l3_closeout_has_no_artificial_tempo_discount() {
    assert!(
        (hoops_core::engine::l3_cognition::SpeedMode::Closeout.tempo_scale() - 1.0).abs() < 1.0e-12,
        "SpeedMode::Closeout must not cap sprint speed below 1.0; braking is governed by L1 arrival kinematics"
    );
}

#[test]
fn axiom_l1_respects_l3_motor_for_pass_receiver_and_screen_facing() {
    // 1. L1 must NOT override a pass receiver's L3 MotorCommand with authoritative pass_ctx.target_pos_m.
    let mut eng = make_l1_test_engine(1206);
    park_all_players_far(&mut eng);
    equalize_slot_pair_attributes(&mut eng, 1, 6, 82);
    eng.state.possession_side = Some(CommandSide::Home);
    eng.state.ball_in_frontcourt = true;
    eng.state.ball.owner_slot = None;
    let r1 = usize::from(eng.state.team_states[0].active_lineup_slots[1]);
    eng.state.players[r1].x_m = 6.0;
    eng.state.players[r1].y_m = 0.0;
    eng.state.players[r1].facing_rad = 0.0;
    eng.state.ball.pass_ctx = Some(hoops_core::state::PassFlightContext {
        passer_slot: hoops_core::state::CourtSlot::new_checked(0),
        target_slot: hoops_core::state::CourtSlot::new_checked(1),
        pass_kind: 0,
        is_extra_pass: false,
        ticks_elapsed: 2,
        total_flight_ticks: 10,
        start_pos_m: [2.0, 0.0, 1.4],
        target_pos_m: [6.0, 4.5, 1.4], // authoritative pass target is +y
        intercepted_by: None,
        will_bobble: false,
    });

    // L3 commands receiver to hold ground at (6.0, 0.0)
    eng.player_harnesses[1].motor.active = true;
    eng.player_harnesses[1].motor.target_xy = [6.0, 0.0];
    eng.player_harnesses[1].motor.facing_rad = 0.0;
    eng.player_harnesses[1].motor.speed_mode =
        hoops_core::engine::l3_cognition::SpeedMode::HoldGround;
    eng.step_l1_kinematics_only();

    assert!(
        eng.state.players[r1].vy_m_s.abs() < 1.0e-6,
        "L1 omnisciently overrode pass receiver target from pass_ctx: vy={:.4}",
        eng.state.players[r1].vy_m_s
    );

    // 2. L1 must NOT override SetScreen's L3 MotorCommand.facing_rad via global defender scan.
    let mut eng2 = make_l1_test_engine(1207);
    park_all_players_far(&mut eng2);
    eng2.state.possession_side = Some(CommandSide::Home);
    eng2.state.ball_in_frontcourt = true;
    eng2.state.ball.owner_slot = Some(0);
    let r_scr = usize::from(eng2.state.team_states[0].active_lineup_slots[4]);
    let r_h = usize::from(eng2.state.team_states[0].active_lineup_slots[0]);
    let r_def = usize::from(eng2.state.team_states[1].active_lineup_slots[0]);
    eng2.state.players[r_h].x_m = 5.0;
    eng2.state.players[r_h].y_m = 0.0;
    eng2.state.players[r_def].x_m = 6.0;
    eng2.state.players[r_def].y_m = 3.0; // defender in +y direction
    eng2.state.players[r_scr].x_m = 6.0;
    eng2.state.players[r_scr].y_m = 0.0;
    eng2.state.players[r_scr].facing_rad = 0.0;

    // L3 explicitly commands screener to face -y (-PI/2)
    eng2.player_harnesses[4].motor.active = true;
    eng2.player_harnesses[4].motor.target_xy = [6.0, 0.0];
    eng2.player_harnesses[4].motor.facing_rad = -core::f64::consts::FRAC_PI_2;
    eng2.player_harnesses[4].motor.speed_mode =
        hoops_core::engine::l3_cognition::SpeedMode::HoldGround;
    eng2.player_harnesses[4].motor.action_override = Some(PlayerActionState::SetScreen);
    eng2.step_l1_kinematics_only();

    assert!(
        eng2.state.players[r_scr].facing_rad < -0.1,
        "L1 overrode SetScreen motor.facing_rad via global defender scan: facing={:.4}",
        eng2.state.players[r_scr].facing_rad
    );
}

#[test]
fn axiom_l1_shot_rebound_kinematics_obeys_motor_plan_without_rule_or_matchup_overrides() {
    // Zero-AI L1 axiom: step_shot_or_rebound_kinematics must strictly follow the caller's
    // ShotReboundMotorPlan without reading defense_plans matchups, paint_timer_ds, or ball_pos.
    let mut eng = make_l1_test_engine(1208);
    park_all_players_far(&mut eng);
    eng.state.possession_side = Some(CommandSide::Home);
    eng.state.ball.position_m = [11.5, 0.0, 2.8]; // ball near +x rim

    let r_def = usize::from(eng.state.team_states[1].active_lineup_slots[0]);
    eng.state.players[r_def].x_m = 6.0;
    eng.state.players[r_def].y_m = 0.0;
    eng.state.players[r_def].vx_m_s = 0.0;
    eng.state.players[r_def].vy_m_s = 0.0;
    eng.state.players[r_def].facing_rad = 0.0;
    eng.state.players[r_def].paint_timer_ds = 25; // would trigger 3-sec override if L1 peeked

    let mut plans = [hoops_core::engine::ShotReboundMotorPlan::default(); 10];
    for team_idx in 0..2 {
        for p_pos in 0..5 {
            let slot = team_idx * 5 + p_pos;
            let r = usize::from(eng.state.team_states[team_idx].active_lineup_slots[p_pos]);
            plans[slot] = hoops_core::engine::ShotReboundMotorPlan {
                target_xy: [eng.state.players[r].x_m, eng.state.players[r].y_m],
                tempo: 0.9,
                facing_rad: eng.state.players[r].facing_rad,
                prefer_box_out_pose: false,
                rebound_jump_vz: None,
            };
        }
    }
    // Command defender (slot 5) to move purely in -y direction (away from rim & ball) and face -PI/2.
    plans[5].target_xy = [6.0, -4.0];
    plans[5].tempo = 1.0;
    plans[5].facing_rad = -core::f64::consts::FRAC_PI_2;

    eng.step_shot_or_rebound_kinematics(&plans).unwrap();

    assert!(
        eng.state.players[r_def].vy_m_s < -0.5,
        "L1 shot/rebound kinematics must obey plan.target_xy (-y), got vy={:.4}",
        eng.state.players[r_def].vy_m_s
    );
    assert!(
        eng.state.players[r_def].vx_m_s.abs() < 1.0e-3,
        "L1 shot/rebound kinematics must not inject rim/matchup x-bias, got vx={:.4}",
        eng.state.players[r_def].vx_m_s
    );
    assert!(
        eng.state.players[r_def].facing_rad < -0.1,
        "L1 shot/rebound kinematics must obey plan.facing_rad (-PI/2), got facing={:.4}",
        eng.state.players[r_def].facing_rad
    );
}
