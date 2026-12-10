use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use hoops_core::HashTraceV1;

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let base = std::env::temp_dir();
        for n in 0..100 {
            let path = base.join(format!("hoops-cli-gates-{}-{n}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => panic!("create {}: {err}", path.display()),
            }
        }
        panic!("could not reserve a temporary directory");
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn cli(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_hoops-cli"))
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn trace_hashes_strict_mode_rejects_prefix_before_writing_artifacts() {
    let dir = Scratch::new();
    let trace = dir.0.join("native.htr");
    let spec = dir.0.join("spec.bin");
    let args = [
        "trace-hashes",
        "--ticks",
        "2",
        "--out-htr",
        trace.to_str().unwrap(),
        "--out-spec",
        spec.to_str().unwrap(),
    ];
    let strict = cli(&[args.as_slice(), &["--require-finished"]].concat());
    assert_eq!(strict.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&strict.stderr).contains("did not finish normally"));
    assert!(!trace.exists() && !spec.exists());

    let prefix = cli(&args);
    assert!(prefix.status.success(), "{prefix:?}");
    let htr = HashTraceV1::from_bytes(&fs::read(trace).unwrap()).unwrap();
    assert_eq!(htr.tick_count, 3);
    assert_eq!(
        htr.init_spec_sha256,
        hoops_core::sha256_bytes(&fs::read(spec).unwrap())
    );
}

#[test]
fn policy_profile_changes_native_play_but_does_not_write_legacy_archives() {
    let run = |profile: Option<&str>| {
        let mut args = vec!["run", "--max-ticks", "500", "--hash-chain"];
        if let Some(profile) = profile {
            args.extend(["--policy-profile", profile]);
        }
        let out = cli(&args);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap()
    };
    let default = run(None);
    assert_eq!(default, run(Some("configs/policies/legacy.toml")));
    let script = "configs/policies/scripted_on_ball.toml";
    let customized = run(Some(script));
    assert_ne!(
        default["final_rolling_hash"],
        customized["final_rolling_hash"]
    );
    assert_eq!(customized, run(Some(script)));
    let strict = "configs/policies/strict_local.toml";
    let local = run(Some(strict));
    assert_ne!(default["final_rolling_hash"], local["final_rolling_hash"]);
    assert_eq!(local, run(Some(strict)));

    let scratch = Scratch::new();
    let archive = scratch.0.join("archive");
    let rejected = cli(&[
        "run",
        "--policy-profile",
        script,
        "--out-dir",
        archive.to_str().unwrap(),
    ]);
    assert_eq!(rejected.status.code(), Some(2));
    assert!(!archive.exists());
}

#[test]
fn slice_tools_export_replay_compare_and_diagnose_a_bad_digest() {
    use hoops_output::slice_archive::SliceArchive;

    fn run(args: &[&str]) -> serde_json::Value {
        let output = cli(args);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }

    let dir = Scratch::new();
    let match_path = dir.0.join("batch.hpsx");
    let slice_path = dir.0.join("one.hslice");
    let all = match_path.to_str().unwrap();
    let one = slice_path.to_str().unwrap();
    let exported = run(&["slice-export", "--out", all, "--forfeit-at", "600"]);
    assert!(exported["slices"].as_u64().unwrap() >= 2);
    let chain = run(&["verify-chain", "--input", all]);
    assert_eq!(chain["continuous"], true);
    assert_eq!(chain["chained"], true);
    assert_eq!(chain["independent"], true);

    run(&[
        "slice-export",
        "--input",
        all,
        "--possession",
        "1",
        "--out",
        one,
    ]);
    let isolated = run(&["slice-replay", "--input", one]);
    let indexed = run(&["slice-replay", "--input", all, "--possession", "1"]);
    assert_eq!(isolated["archive_verified"], true);
    assert_eq!(isolated["result"], indexed["result"]);
    let isolated_chain = run(&["verify-chain", "--input", one]);
    assert_eq!(isolated_chain["independent"], true);
    assert_eq!(isolated_chain["continuous"], false);

    let diff = run(&[
        "slice-diff",
        "--input",
        one,
        "--policy",
        "configs/policies/scripted_on_ball.toml",
        "--right",
        "home:OnBallAction:heuristic_v1",
    ]);
    assert_eq!(diff["seed"], 42);
    assert_eq!(diff["same_output"], true);
    assert_eq!(
        diff["left"]["output_sha256"],
        isolated["result"]["output_sha256"]
    );
    assert_eq!(diff["left"]["first_tick"], diff["right"]["first_tick"]);
    assert_eq!(diff["start_checkpoint_sha256"].as_str().unwrap().len(), 64);

    // A counterfactual replay that triggers a whistle without a recorded PostWhistle
    // input cannot be compared. Scan recorded slices of the 600-tick match first
    // (falling back to a full natural match if needed) for both override divergence
    // and the PostWhistle unavailable-input diagnostic.
    let scan_diff = |path: &str, slice_count: usize| -> (bool, Option<String>) {
        let mut diverged = false;
        let mut found = None;
        for possession in 1..slice_count {
            let candidate = cli(&[
                "slice-diff",
                "--input",
                path,
                "--possession",
                &possession.to_string(),
                "--policy",
                "configs/policies/scripted_on_ball.toml",
                "--right",
                "home:OnBallAction:home_shoot_first",
            ]);
            if candidate.status.code() == Some(2) {
                let stderr = String::from_utf8_lossy(&candidate.stderr).into_owned();
                if found.is_none()
                    && stderr.contains("comparison unavailable")
                    && stderr.contains("PostWhistle")
                {
                    found = Some(stderr);
                }
            } else if candidate.status.success() {
                let json: serde_json::Value = serde_json::from_slice(&candidate.stdout).unwrap();
                if json["same_output"] == false {
                    diverged = true;
                }
            }
            if diverged && found.is_some() {
                break;
            }
        }
        (diverged, found)
    };
    let (mut observed_diverged, mut diagnosed) =
        scan_diff(all, exported["slices"].as_u64().unwrap() as usize);
    if diagnosed.is_none() {
        let pw_all_path = dir.0.join("pw_batch.hpsx");
        let pw_all = pw_all_path.to_str().unwrap();
        let pw_exported = run(&["slice-export", "--out", pw_all]);
        let (pw_div, pw_diag) = scan_diff(pw_all, pw_exported["slices"].as_u64().unwrap() as usize);
        observed_diverged |= pw_div;
        diagnosed = pw_diag;
    }
    assert!(
        observed_diverged || diagnosed.is_some(),
        "override home_shoot_first had no observable effect on any recorded slice"
    );
    let Some(stderr) = diagnosed else {
        panic!("no recorded slice needed an unavailable PostWhistle input after override");
    };
    assert!(stderr.contains("comparison unavailable"), "{stderr}");
    assert!(stderr.contains("PostWhistle"), "{stderr}");

    let mut bad = SliceArchive::from_bytes(&fs::read(all).unwrap()).unwrap();
    bad.slices[1].output_sha256[0] ^= 1;
    fs::write(all, bad.to_bytes().unwrap()).unwrap();
    let failure = cli(&["verify-chain", "--input", all]);
    assert_eq!(failure.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&failure.stderr).contains("continuous slice 1"));
}

#[test]
fn slice_diff_all_slices_reports_what_single_comparisons_report() {
    fn json(output: &Output) -> serde_json::Value {
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }

    let dir = Scratch::new();
    let all = dir.0.join("short.hpsx");
    let all = all.to_str().unwrap();
    let count = json(&cli(&["slice-export", "--out", all, "--forfeit-at", "600"]))["slices"]
        .as_u64()
        .unwrap() as usize;
    assert!(count >= 2, "the scan needs several recorded slices");

    let single = |possession: usize, right: &str| {
        cli(&[
            "slice-diff",
            "--input",
            all,
            "--possession",
            &possession.to_string(),
            "--right",
            right,
        ])
    };
    let scan = |right: &str| {
        cli(&[
            "slice-diff",
            "--input",
            all,
            "--all-slices",
            "--right",
            right,
        ])
    };

    // The identity comparison completes every slice and the exit status stays 0.
    let identity = scan("home:OnBallAction:heuristic_v1");
    let identity_report = json(&identity);
    assert_eq!(identity_report["slices"].as_array().unwrap().len(), count);
    assert_eq!(identity_report["unavailable"], 0);
    assert_eq!(identity_report["compared"], count);
    assert!(identity_report["slices"]
        .as_array()
        .unwrap()
        .iter()
        .all(|item| item["same_output"] == true));

    // Every slice of a batch equals the single comparison of that slice, and a slice
    // a single run refuses is reported with the message that run exits with.
    for right in [
        "home:OnBallAction:heuristic_v1",
        "home:OnBallAction:home_shoot_first",
    ] {
        let batch = scan(right);
        let report =
            serde_json::from_slice::<serde_json::Value>(&batch.stdout).unwrap_or_else(|error| {
                panic!(
                    "{error}: exit {:?}, {}",
                    batch.status.code(),
                    String::from_utf8_lossy(&batch.stderr)
                )
            });
        let items = report["slices"].as_array().unwrap();
        assert_eq!(items.len(), count);
        let mut unavailable = 0usize;
        for (index, item) in items.iter().enumerate() {
            assert_eq!(item["slice"], index);
            let one = single(index, right);
            if let Some(message) = item.get("unavailable") {
                unavailable += 1;
                assert_eq!(one.status.code(), Some(2));
                assert_eq!(
                    String::from_utf8_lossy(&one.stderr),
                    format!("slice command: {}\n", message.as_str().unwrap())
                );
                assert!(message.as_str().unwrap().contains("comparison unavailable"));
            } else {
                assert_eq!(item, &json(&one), "slice {index} with {right}");
            }
        }
        assert_eq!(report["unavailable"], unavailable);
        assert_eq!(report["compared"], count - unavailable);
        assert_eq!(
            batch.status.code(),
            if unavailable == 0 { Some(0) } else { Some(3) },
            "{right}"
        );
    }

    // An explicit slice and the full scan are mutually exclusive.
    let conflict = cli(&[
        "slice-diff",
        "--input",
        all,
        "--all-slices",
        "--possession",
        "1",
        "--right",
        "home:OnBallAction:heuristic_v1",
    ]);
    assert_eq!(conflict.status.code(), Some(2));
    assert!(conflict.stdout.is_empty());
}

#[test]
fn lint_strict_mode_fails_on_a_clean_but_truncated_match() {
    let prefix = cli(&["lint", "--max-ticks", "2"]);
    assert!(prefix.status.success(), "{prefix:?}");
    let report: serde_json::Value = serde_json::from_slice(&prefix.stdout).unwrap();
    assert_eq!(report["passed"], true);
    assert_eq!(report["end_reason"], serde_json::Value::Null);

    let strict = cli(&["lint", "--max-ticks", "2", "--require-finished"]);
    assert_eq!(strict.status.code(), Some(1));
    let report: serde_json::Value = serde_json::from_slice(&strict.stdout).unwrap();
    assert_eq!(report["passed"], false);
    assert!(String::from_utf8_lossy(&strict.stderr).contains("did not finish normally"));
}
