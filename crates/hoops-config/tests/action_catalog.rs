use std::path::Path;

use hoops_config::ConfigBundle;
use hoops_core::*;

#[test]
fn coach_commands_resolve_only_catalog_actions_and_update_the_live_context() {
    let mut spec = ConfigBundle::load_from_dir(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../configs")
            .as_path(),
    )
    .expect("load production configuration")
    .build_production_match_init_spec(
        "nba",
        "boston_five_out",
        "mile_high_hub",
        42,
        StateHashMode::Disabled,
    )
    .expect("build production fixture");
    let catalog = spec
        .tactical_catalog
        .as_mut()
        .expect("production action catalog");
    let zoom = catalog
        .actions
        .iter()
        .find(|action| action.name.as_str() == "zoom_dho")
        .expect("production zoom_dho action")
        .clone();
    let mut alternate = zoom.clone();
    alternate.action_id = catalog.actions.len() as u16;
    alternate.name = PlayId::new("alternate_action").expect("test action ID");
    catalog.actions.push(alternate.clone());
    let spec = MatchInitSpecV2::from_canonical_le_bytes(&spec.to_canonical_le_bytes())
        .expect("round-trip catalog before using it");
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).expect("init");
    let context = |engine: &SimulationEngine, team| {
        engine
            .tactical_context(team, GameSituation::RegularHalfcourt)
            .expect("regular halfcourt")
            .action_id
    };
    assert_eq!(context(&engine, 0), zoom.action_id);
    assert_eq!(context(&engine, 1), zoom.action_id);
    let command = |name| IngressCommand {
        client_request_id: 1,
        apply_at_tick: None,
        phase: CommandPhase::PreTick,
        side: CommandSide::Home,
        payload: CommandPayload::Player(PlayerCoachCommand::SetOffensivePlay {
            play_id: name,
            force_immediate: true,
        }),
    };
    assert_eq!(
        engine.enqueue_command(
            command(PlayId::new("spread_pnr").expect("legacy ID syntax")),
            &mut sink
        ),
        Err(CommandRejectReason::InvalidCodecOrPadding)
    );
    engine
        .enqueue_command(command(alternate.name), &mut sink)
        .expect("accept catalog action");
    step_with_batch_ai(&mut engine, &mut sink, &mut Vec::new());
    assert_eq!(context(&engine, 0), alternate.action_id);
    assert_eq!(context(&engine, 1), zoom.action_id);
}

#[test]
fn tactical_context_routes_profiles_and_binds_roles_by_compiled_predicates() {
    let spec = ConfigBundle::load_from_dir(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../configs")
            .as_path(),
    )
    .expect("load production configuration")
    .build_production_match_init_spec(
        "nba",
        "boston_five_out",
        "mile_high_hub",
        42,
        StateHashMode::Disabled,
    )
    .expect("build production fixture");
    let mut sink = VecSimSink::default();
    let engine = SimulationEngine::new(&spec, &mut sink).expect("init");
    let catalog = spec.tactical_catalog.as_ref().expect("catalog");
    let spacing_id =
        |ctx: ActiveTacticalContext| catalog.spacing(ctx.spacing_id).unwrap().topology_id;
    let action_name = |ctx: ActiveTacticalContext| {
        catalog
            .action(ctx.action_id)
            .unwrap()
            .name
            .as_str()
            .to_owned()
    };
    let regular = engine
        .tactical_context(0, GameSituation::RegularHalfcourt)
        .unwrap();
    assert_eq!(action_name(regular), "zoom_dho");
    assert_eq!(regular.situation, GameSituation::RegularHalfcourt);

    let vs_zone = engine.tactical_context(0, GameSituation::VsZone).unwrap();
    assert_ne!(spacing_id(vs_zone), spacing_id(regular));
    assert_eq!(action_name(vs_zone), "zone_overload");
    assert_ne!(vs_zone.read_rule_set_id, regular.read_rule_set_id);
    assert!(catalog.read_rule_set(vs_zone.read_rule_set_id).is_some());

    let ato = engine.tactical_context(0, GameSituation::Ato).unwrap();
    assert_ne!(spacing_id(ato), spacing_id(regular));
    assert_eq!(action_name(ato), "spain_pnr");

    let plan = catalog
        .team_gameplans
        .iter()
        .find(|plan| plan.team_id == 0)
        .unwrap();
    let role_id = |name: &str| {
        catalog
            .role_names
            .iter()
            .position(|role| role == name)
            .unwrap() as u16
    };
    let hub = role_id("hub_big");
    let shooter = role_id("movement_shooter");
    let hub_slot = regular
        .role_bindings
        .iter()
        .position(|&binding| binding == hub)
        .unwrap_or_else(|| {
            panic!(
                "hub_big role bound: bindings={:?} hub={}",
                regular.role_bindings, hub
            )
        });
    let shooter_slot = regular
        .role_bindings
        .iter()
        .position(|&binding| binding == shooter)
        .unwrap_or_else(|| {
            panic!(
                "movement_shooter role bound: bindings={:?} shooter={}",
                regular.role_bindings, shooter
            )
        });
    assert_ne!(hub_slot, shooter_slot);
    for (slot, expected_role) in [(hub_slot, hub), (shooter_slot, shooter)] {
        assert_eq!(regular.role_bindings[slot], expected_role);
        let roster = engine.state.team_states[0].active_lineup_slots[slot];
        let player = &engine.teams[0].players[usize::from(roster) % 15];
        let (_, expr) = plan
            .role_defs
            .iter()
            .find(|(id, _)| *id == expected_role)
            .unwrap();
        assert!(
            hoops_core::tactics::eval_player_role_expr(expr, player),
            "bound slot {slot} role {expected_role} roster {roster} bindings {:?} must satisfy predicate",
            regular.role_bindings
        );
    }

    let weights_regular = engine.compute_dynamic_action_weights(0, GameSituation::RegularHalfcourt);
    let weights_zone = engine.compute_dynamic_action_weights(0, GameSituation::VsZone);
    let zoom_id = catalog
        .action_by_name(PlayId::new("zoom_dho").unwrap())
        .unwrap()
        .action_id;
    let zone_id = catalog
        .action_by_name(PlayId::new("zone_overload").unwrap())
        .unwrap()
        .action_id;
    assert!(weights_regular[usize::from(zoom_id)] > 0.0);
    assert!(weights_zone[usize::from(zone_id)] > 0.0);
    assert_eq!(weights_regular[usize::from(zone_id)], 0.0);
}

#[test]
fn matchup_hunt_prefers_binding_screener_to_hunted_weak_defender() {
    let spec = ConfigBundle::load_from_dir(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../configs")
            .as_path(),
    )
    .expect("load production configuration")
    .build_production_match_init_spec(
        "nba",
        "mile_high_hub",
        "boston_five_out",
        42,
        StateHashMode::Disabled,
    )
    .expect("build production fixture");
    let mut sink = VecSimSink::default();
    let engine = SimulationEngine::new(&spec, &mut sink).expect("init");
    let catalog = spec.tactical_catalog.as_ref().expect("catalog");
    let team = catalog
        .team_gameplans
        .iter()
        .find(|plan| plan.team_id == 0)
        .unwrap();
    let clutch = team
        .situational_profiles
        .iter()
        .find(|profile| profile.situation == GameSituation::Clutch)
        .unwrap();
    let hunt = clutch.matchup_hunt.as_ref().expect("mile high clutch hunt");
    let context = engine
        .tactical_context(0, GameSituation::Clutch)
        .expect("clutch context");
    let hub_role = catalog
        .role_names
        .iter()
        .position(|name| name == "hub_big")
        .unwrap() as u16;
    let hub_slot = context
        .role_bindings
        .iter()
        .position(|&binding| binding == hub_role)
        .expect("hub role bound");
    let matchups = engine.state.defense_plans[1].matchups();
    let def_pos = matchups
        .iter()
        .position(|&off_pos| usize::from(off_pos) == hub_slot)
        .expect("defender matchup");
    let defender = engine.state.team_states[1].active_lineup_slots[def_pos];
    let snap = &engine.teams[1].players[usize::from(defender) % 15];
    assert!(
        hunt.target_opp_predicates
            .iter()
            .any(|expr| hoops_core::tactics::eval_player_role_expr(expr, snap)),
        "hunted screener slot {hub_slot} must face a weak defender"
    );
}
