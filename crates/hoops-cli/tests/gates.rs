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
