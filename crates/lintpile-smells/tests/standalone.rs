#![cfg(feature = "standalone")]

use std::{fs, process::Command};

#[test]
fn standalone_skips_disabled_optional_yaml_before_parsing() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let config = root.join("lintpile.toml");
    fs::write(root.join("broken.yaml"), "id: [").unwrap();
    for (enabled, expected) in [(false, 0), (true, 2)] {
        fs::write(
            &config,
            format!("[linters.yaml]\nenabled={enabled}\nrule_dirs=['broken.yaml']\n"),
        )
        .unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_lintpile-smells"))
            .current_dir(root)
            .env_remove("LINTPILE_CONFIG")
            .env_remove("LINTPILE_RULE_DIRS")
            .args(["rules", "--format", "json"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(expected), "{out:?}");
        if enabled {
            assert!(String::from_utf8_lossy(&out.stderr).contains("broken.yaml"));
        } else {
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap(),
                serde_json::json!([])
            );
        }
    }
}
