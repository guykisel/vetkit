#![cfg(not(feature = "yaml"))]

use std::{fs, process::Command};

#[test]
fn reduced_cli_requires_yaml_only_for_configured_identifiers() {
    let dir = tempfile::tempdir().unwrap();
    let identifiers = "[linters.identifiers.actions]\ncatalog={path='a.json',field='id'}\ncalls=[{path='a.py',function='press'}]\n";
    for (config, expected) in [("", 0), (identifiers, 2)] {
        fs::write(dir.path().join("lintpile.toml"), config).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_lintpile"))
            .current_dir(dir.path())
            .env_remove("LINTPILE_CONFIG")
            .env_remove("LINTPILE_RULE_DIRS")
            .arg("rules")
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(expected), "{out:?}");
        if expected == 2 {
            assert!(String::from_utf8_lossy(&out.stderr).contains("linters.identifiers requires"));
        }
    }
}
