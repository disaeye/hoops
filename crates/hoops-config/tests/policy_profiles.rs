use std::path::Path;

use hoops_config::{ConfigBundle, PolicyProfile};
use hoops_core::execution_hooks::{DecisionPointId, PolicyRegistry, TeamSide, BUILTIN_POLICY_ID};
use hoops_core::{MatchInitSpecV2, StateHashMode};

fn spec() -> MatchInitSpecV2 {
    let configs = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../configs");
    ConfigBundle::load_from_dir(&configs)
        .unwrap()
        .build_match_init_spec(
            "nba",
            "boston_five_out",
            "mile_high_hub",
            42,
            StateHashMode::Disabled,
        )
        .unwrap()
}

#[test]
fn profile_layers_resolve_by_side_point_slot_and_player_identity() {
    let spec = spec();
    let player = &spec.home_team.players[0].player_id;
    let mut profile = format!(
        r#"
global_default = "global_choice"
[home]
default = "team_choice"
[home.players.{player:?}]
OnBallAction = "heuristic_v1"
[home.slots."0"]
OnBallAction = "slot_choice"
"#
    );
    for (id, action) in [
        ("global_choice", "hold"),
        ("team_choice", "pass"),
        ("point_choice", "shoot"),
        ("slot_choice", "drive"),
    ] {
        profile += &format!(
            "\n[implementations.{id}]\nkind = \"scripted_on_ball\"\nprefer = [\"{action}\"]\n"
        );
    }
    // The test defaults are intentionally point-specific implementations. Use
    // explicit overrides on other points so no incompatible defaults leak in.
    for side in ["home", "away"] {
        profile += &format!("\n[{side}.points]\n");
        for &point in DecisionPointId::ALL {
            if point != DecisionPointId::OnBallAction {
                profile += &format!("{} = \"heuristic_v1\"\n", point.name());
            }
        }
        if side == "home" {
            profile += "OnBallAction = \"point_choice\"\n";
        }
    }
    let policies = PolicyProfile::from_toml(&profile)
        .unwrap()
        .compile(&spec, PolicyRegistry::default())
        .unwrap();
    let point = DecisionPointId::OnBallAction;
    assert_eq!(
        policies.binding_id(TeamSide::Home, point, None),
        "point_choice"
    );
    assert_eq!(
        policies.binding_id(TeamSide::Away, point, None),
        "global_choice"
    );
    assert_eq!(
        policies.binding_id(TeamSide::Home, point, Some((1, Some(0)))),
        "slot_choice"
    );
    assert_eq!(
        policies.binding_id(TeamSide::Home, point, Some((0, Some(0)))),
        BUILTIN_POLICY_ID
    );
    assert_eq!(
        policies.binding_id(TeamSide::Home, point, Some((0, Some(2)))),
        BUILTIN_POLICY_ID
    );
    let inherited = profile.replace("OnBallAction = \"point_choice\"\n", "");
    let policies = PolicyProfile::from_toml(&inherited)
        .unwrap()
        .compile(&spec, PolicyRegistry::default())
        .unwrap();
    assert_eq!(
        policies.binding_id(TeamSide::Home, point, None),
        "team_choice"
    );
}

#[test]
fn invalid_profile_is_rejected_instead_of_falling_back() {
    let spec = spec();
    for (label, profile) in [
        ("unknown policy ID", "[home.points]\nOnBallAction = 'unknown'"),
        ("decision point", "[home.points]\nNoSuchPoint = 'heuristic_v1'"),
        ("unique player", "[home.players.unknown]\nOnBallAction = 'heuristic_v1'"),
        ("0..=4", "[home.slots.'5']\nOnBallAction = 'heuristic_v1'"),
        ("personal point", "[home.slots.'0']\nInitialPlay = 'heuristic_v1'"),
        ("not registered for this call point", "[implementations.a]\nkind='scripted_on_ball'\nprefer=['hold']\n[home.points]\nStartPlay='a'"),
        ("1..=7 distinct", "[implementations.a]\nkind='scripted_on_ball'\nprefer=['hold','hold']"),
        ("unknown variant", "[implementations.a]\nkind='scripted_on_ball'\nprefer=['step_back']"),
    ] {
        let error = PolicyProfile::from_toml(profile).and_then(|p| p.compile(&spec, PolicyRegistry::default())).err().unwrap();
        assert!(error.to_string().contains(label), "{label}: {error}");
    }
}
