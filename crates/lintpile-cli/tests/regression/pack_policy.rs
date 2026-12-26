use super::{command, fs, init_git, project, rule, run, Path, Value};

fn rejected(root: &Path, args: &[&str], reason: &str) {
    let out = command(root).args(args).output().expect("run lintpile");
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let error = String::from_utf8(out.stderr).expect("UTF-8 error");
    assert!(error.contains(reason), "{error}");
}

#[test]
fn required_pack_is_checked_before_cache_and_staged_checks_use_index_policy() {
    let dir = project();
    let root = dir.path();
    let git = init_git(root);
    fs::write(root.join("lintpile.toml"), "[workspace]\ncache_dir='.cache'\n[policy]\nfail_on_categories=[]\n[linters.yaml]\nuse_builtins=false\nrule_dirs=['optional','studio']\nrequired_rule_dirs=['studio']\n").unwrap();
    fs::write(root.join("case.py"), "trace()\n").unwrap();
    let pack = root.join("studio");
    fs::create_dir(&pack).unwrap();
    let file = pack.join("test.yaml");
    fs::write(&file, rule("demo", "trace()", "pass")).unwrap();
    git(&["add", "lintpile.toml", "case.py", "studio"]);
    let check = ["check", "case.py"];
    for _ in 0..2 {
        assert!(run(root, &check, 1).contains("test/demo"));
    }
    fs::remove_file(&file).unwrap();
    rejected(root, &check, "contains no rules");
    fs::remove_dir(&pack).unwrap();
    rejected(root, &check, "required YAML rule directory");
    rejected(root, &["check", "--no-cache", "--shadow"], "studio");
    let baseline = root.join("approved.json");
    fs::write(&baseline, "original").unwrap();
    rejected(
        root,
        &["check", "--write-baseline", "approved.json"],
        "studio",
    );
    assert_eq!(fs::read(&baseline).unwrap(), b"original");
    assert!(run(root, &["check", "--staged"], 1).contains("test/demo"));
    git(&["rm", "--cached", "studio/test.yaml"]);
    fs::create_dir(&pack).unwrap();
    fs::write(&file, rule("demo", "trace()", "pass")).unwrap();
    rejected(root, &["check", "--staged"], "studio");
}

#[test]
fn override_policy_explains_the_winner_and_rechecks_changed_layers() {
    let dir = project();
    let root = dir.path();
    let configure = |extra: &str| {
        fs::write(root.join("lintpile.toml"), format!("[workspace]\ncache_dir='.cache'\n[policy]\nfail_on_categories=[]\n[linters.yaml]\nuse_builtins=false\nrule_dirs=['base','team']\n{extra}\n")).unwrap();
    };
    for name in ["base", "team"] {
        fs::create_dir(root.join(name)).unwrap();
    }
    let base = rule("demo", "old()", "pass");
    let overlay = root.join("team/new.yaml");
    fs::write(root.join("base/base.yaml"), &base).unwrap();
    fs::write(&overlay, rule("demo", "trace()", "pass")).unwrap();
    fs::write(root.join("case.py"), "trace()\n").unwrap();
    configure("");
    run(root, &["check", "case.py"], 1);
    configure("allowed_overrides=[]");
    rejected(root, &["check", "case.py"], "test/demo");
    configure("allowed_overrides=['test/demo']");
    let explain = run(root, &["explain", "test/demo", "--format", "json"], 0);
    let policy: Value = serde_json::from_str(&explain).unwrap();
    assert_eq!(
        policy["origins"],
        serde_json::json!(["base/base.yaml", "team/new.yaml"])
    );
    assert_eq!(policy["effective_severity"], "error");
    assert!(run(root, &["explain", "test/demo"], 0).contains("team/new.yaml"));
    for (pattern, code) in [("trace()", 1), ("other()", 0)] {
        fs::write(&overlay, rule("demo", pattern, "pass")).unwrap();
        for extra in [vec![], vec![], vec!["--no-cache"]] {
            let mut args = vec!["check", "case.py"];
            args.extend(extra);
            run(root, &args, code);
        }
    }
    configure("allowed_overrides=['test/demo']\n[rules]\n'test/demo'='off'");
    let disabled = run(root, &["explain", "test/demo", "--format", "json"], 0);
    assert_eq!(
        serde_json::from_str::<Value>(&disabled).unwrap()["effective_severity"],
        "off"
    );
    fs::write(root.join("team/duplicate.yaml"), base).unwrap();
    rejected(root, &["check", "case.py"], "duplicate rule ID");
}

#[test]
fn disabled_yaml_skips_optional_files_but_rejects_explicit_requests() {
    let dir = project();
    let root = dir.path();
    let config = root.join("lintpile.toml");
    let disabled = "[linters.yaml]\nenabled=false\nrule_dirs=['studio']\n";
    fs::write(&config, disabled).unwrap();
    fs::create_dir(root.join("studio")).unwrap();
    let file = root.join("studio/test.yaml");
    fs::write(&file, "id: [").unwrap();
    fs::write(root.join("case.py"), "trace()\n").unwrap();
    run(root, &["check", "case.py"], 0);
    rejected(
        root,
        &["rules", "--rule-dir", "studio"],
        "YAML linter enabled",
    );
    fs::write(
        &config,
        format!("{disabled}required_rule_dirs=['studio']\n"),
    )
    .unwrap();
    rejected(root, &["rules"], "YAML linter enabled");
    fs::write(&file, rule("demo", "trace()", "pass")).unwrap();
    let policy = format!("{disabled}[rules]\n 'test/demo'='warning'\n");
    fs::write(&config, &policy).unwrap();
    rejected(root, &["rules", "--strict-rule-ids"], "test/demo");
    fs::write(&config, policy.replace("false", "true")).unwrap();
    assert!(run(root, &["rules", "--strict-rule-ids"], 0).contains("test/demo"));
}

#[cfg(feature = "arch")]
#[test]
fn repository_limits_direct_smells_filesystem_access_to_rule_loading() {
    let dir = project();
    let root = dir.path();
    let policy = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../lintpile.toml");
    fs::copy(policy, root.join("lintpile.toml")).unwrap();
    let src = root.join("crates/lintpile-smells/src");
    fs::create_dir_all(src.join("nested")).unwrap();
    for path in ["lib.rs", "nested/check.rs", "rule_sources.rs"] {
        fs::write(
            src.join(path),
            "fn load() { let _ = std::fs::read(\"sample\"); }\n",
        )
        .unwrap();
    }
    fs::write(src.join("nested/quiet.rs"), "// std::fs::read is not a snapshot read\nfn load(ctx: &WorkspaceContext) { let _ = ctx.fs.read_bytes(path); }\n").unwrap();
    let report: Value = serde_json::from_str(&run(
        root,
        &["check", "--shadow", "--no-cache", "--format", "json"],
        0,
    ))
    .unwrap();
    let paths: Vec<_> = report["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["rule_id"] == "arch/forbidden-import")
        .map(|d| d["location"]["path"].as_str().unwrap().replace('\\', "/"))
        .collect();
    assert_eq!(
        paths,
        [
            "crates/lintpile-smells/src/lib.rs",
            "crates/lintpile-smells/src/nested/check.rs"
        ]
    );
}
