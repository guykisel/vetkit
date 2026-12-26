use super::{fs, project, run, Value};

#[test]
fn oversized_source_has_independent_coverage_findings_and_policy() {
    let dir = project();
    let root = dir.path();
    fs::write(
        root.join("lintpile.toml"),
        "[workspace]\nvcs='none'\ncache_dir='.cache'\nmax_text_read_bytes=13\n[policy]\nfail_on_categories=[]\n",
    )
    .unwrap();
    fs::write(root.join("skip.py"), "#\nbreakpoint()\n").unwrap();
    fs::write(root.join("ok.png"), [0; 30]).unwrap();
    fs::write(root.join("exact.py"), "breakpoint()\n").unwrap();
    let agent = |args: &[&str], code| {
        let mut command = vec!["check", "--format", "agent"];
        command.extend_from_slice(args);
        serde_json::from_str::<Value>(&run(root, &command, code)).unwrap()
    };
    let report = agent(&["skip.py"], 0);
    assert_eq!(report["schema_version"], "lintpile.agent.v2");
    assert_eq!(report["summary"]["status"], "incomplete");
    assert_eq!(report["summary"]["enforcement"], "pass");
    assert_eq!(report["findings"], serde_json::json!([]));
    let strict = agent(&["skip.py", "--require-source"], 1);
    assert_eq!(strict["summary"]["enforcement"], "block");
    let shadow = agent(&["skip.py", "--require-source", "--shadow"], 0);
    assert_eq!(shadow["summary"]["enforcement"], "shadow");
    assert_eq!(shadow["summary"]["status"], "incomplete");
    let metadata = agent(&["ok.png", "--require-source"], 0);
    assert_eq!(metadata["summary"]["status"], "clean");
    let exact = agent(&["exact.py"], 1);
    assert_eq!(exact["summary"]["status"], "violations");
    let mixed = agent(&["skip.py", "exact.py", "--no-cache"], 1);
    assert_eq!(mixed["summary"]["status"], "incomplete");
    assert_eq!(mixed["findings"], exact["findings"]);
    let cached = agent(&["exact.py", "skip.py"], 1);
    assert_eq!(cached["findings"], mixed["findings"]);
    assert_eq!(
        cached["summary"]["source_coverage"],
        mixed["summary"]["source_coverage"]
    );
    let baseline = root.join("approved.json");
    fs::write(&baseline, "original").unwrap();
    fs::write(
        root.join("script"),
        "#!/usr/bin/env python3\nbreakpoint()\n",
    )
    .unwrap();
    let script = agent(&["script", "--require-source"], 1);
    assert_eq!(script["summary"]["status"], "incomplete");
    run(
        root,
        &["check", "script", "--write-baseline", "approved.json"],
        2,
    );
    assert_eq!(fs::read_to_string(&baseline).unwrap(), "original");
    run(
        root,
        &["check", "skip.py", "--write-baseline", "approved.json"],
        2,
    );
    assert_eq!(fs::read_to_string(baseline).unwrap(), "original");
}

#[test]
fn unavailable_source_blocks_strict_checks_and_preserves_baselines() {
    let dir = project();
    let root = dir.path();
    let source = root.join("case.py");
    let binary = b"breakpoint()\n#\0\n";
    fs::write(&source, binary).unwrap();
    fs::write(root.join("asset.png"), binary).unwrap();
    fs::write(root.join("invalid.py"), b"#\xff\n").unwrap();
    let agent = |args: &[&str], code| {
        let mut command = vec!["check", "--format", "agent"];
        command.extend_from_slice(args);
        serde_json::from_str::<Value>(&run(root, &command, code)).unwrap()
    };
    let advisory = agent(&["case.py"], 0);
    assert_eq!(advisory["summary"]["status"], "incomplete");
    assert_eq!(advisory["summary"]["enforcement"], "pass");
    assert_eq!(advisory["findings"], serde_json::json!([]));
    let strict = agent(&["case.py", "--require-source"], 1);
    assert_eq!(strict["summary"]["enforcement"], "block");
    let asset = agent(&["asset.png", "--require-source"], 0);
    assert_eq!(asset["summary"]["status"], "clean");
    let full = agent(&["--require-source", "--shadow", "--no-cache"], 0);
    assert_eq!(full["summary"]["enforcement"], "shadow");
    let coverage = &full["summary"]["source_coverage"];
    assert_eq!(coverage["binary"], 1);
    assert_eq!(coverage["invalid_utf8"], 1);
    assert_eq!(coverage["over_limit"], 0);
    let baseline = root.join("approved.json");
    fs::write(&baseline, "original").unwrap();
    for name in ["case.py", "invalid.py"] {
        run(
            root,
            &[
                "check",
                name,
                "--shadow",
                "--write-baseline",
                "approved.json",
            ],
            2,
        );
        assert_eq!(fs::read(&baseline).unwrap(), b"original");
    }
    assert_eq!(fs::read(&source).unwrap(), binary);
    fs::write(&source, "pass\n").unwrap();
    let restored = agent(&["case.py", "--require-source"], 0);
    assert_eq!(restored["summary"]["status"], "clean");
}

#[test]
fn all_formats_report_source_gaps_on_warm_and_uncached_checks() {
    let dir = project();
    let root = dir.path();
    fs::write(
        root.join("lintpile.toml"),
        "[workspace]\nvcs='none'\ncache_dir='.cache'\nmax_text_read_bytes=12\n",
    )
    .unwrap();
    fs::write(root.join("test.py"), "breakpoint()\n").unwrap();
    fs::write(root.join("binary.py"), b"#\0\n").unwrap();
    fs::write(root.join("invalid.py"), b"#\xff\n").unwrap();
    for format in ["human", "github", "json", "sarif", "agent"] {
        for cached in [false, true] {
            let mut args = vec![
                "check",
                "test.py",
                "binary.py",
                "invalid.py",
                "--require-source",
                "--format",
                format,
            ];
            if !cached {
                args.push("--no-cache");
            }
            let report = run(root, &args, 1);
            if matches!(format, "human" | "github") {
                assert!(report.contains("Incomplete source coverage"));
                assert!(report.contains("1 source file(s) classified as binary"));
                assert!(report.contains("1 source file(s) contain invalid UTF-8"));
                assert!(!report.contains("no issues found"));
                continue;
            }
            let parsed: Value = serde_json::from_str(&report).unwrap();
            let summary = match format {
                "agent" => &parsed["summary"],
                "sarif" => &parsed["runs"][0]["properties"],
                _ => {
                    assert_eq!(parsed["metrics"]["cache_hits"], 3 * usize::from(cached));
                    &parsed["metrics"]
                }
            };
            assert_eq!(summary["source_coverage"]["over_limit"], 1, "{format}");
            assert_eq!(summary["source_coverage"]["binary"], 1, "{format}");
            assert_eq!(summary["source_coverage"]["invalid_utf8"], 1, "{format}");
            assert_eq!(summary["source_coverage"]["max_text_read_bytes"], 12);
            assert_eq!(summary["enforcement"], "block");
        }
    }
}

#[test]
fn long_dependency_paths_do_not_hide_included_python_sources() {
    let dir = project();
    let root = dir.path();
    fs::write(
        root.join("lintpile.toml"),
        "[workspace]\nexclude = ['**/node_modules/**']\n",
    )
    .unwrap();
    // Cross the traditional Windows MAX_PATH without a long individual component.
    let deep = "nested_segment/".repeat(20);
    let included = format!("app/src/{deep}probe.py");
    let excluded = format!("app/node_modules/{deep}probe.py");
    let source = b"breakpoint()\n";
    for relative in ["near.py", &included, &excluded] {
        let file = root.join(relative);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, source).unwrap();
    }
    let report = run(
        root,
        &["check", "--shadow", "--no-cache", "--format", "json"],
        0,
    );
    let json: Value = serde_json::from_str(&report).unwrap();
    assert_eq!(json["metrics"]["files_scanned"], 3, "{report}"); // includes config
    let mut calls: Vec<_> = json["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["rule_id"] == "smells/python-breakpoint")
        .map(|d| d["location"]["path"].as_str().unwrap().replace('\\', "/"))
        .collect();
    calls.sort();
    assert_eq!(calls, [included, "near.py".to_owned()]);
    assert_eq!(fs::read(root.join(excluded)).unwrap(), source);
    dir.close().unwrap();
}

#[cfg(feature = "arch")]
#[test]
fn graph_only_manifest_budget_tracks_the_selected_snapshot() {
    let dir = project();
    let root = dir.path();
    let git = super::init_git(root);
    let config =
        "[workspace]\nmax_text_read_bytes=64\ninclude=['*.asmdef']\n[linters.arch]\nenabled=true\n";
    fs::write(root.join("lintpile.toml"), config).unwrap();
    let a = root.join("A.asmdef");
    let b = root.join("B.asmdef");
    let edge = "{\"name\":\"B\",\"references\":[\"A\"]}\n";
    fs::write(&a, "{\"name\":\"A\"}\n").unwrap();
    fs::write(&b, format!("{edge:>65}")).unwrap();
    git(&["add", "."]);
    git(&[
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.invalid",
        "-c",
        "commit.gpgsign=false",
        "commit",
        "-qm",
        "fixture",
    ]);
    fs::write(&a, "{\"name\":\"A\",\"references\":[\"B\"]}\n").unwrap();
    git(&["add", "A.asmdef"]);
    let report = |args: &[&str], code| {
        let mut cmd = vec!["check", "--format", "agent"];
        cmd.extend_from_slice(args);
        serde_json::from_str::<Value>(&run(root, &cmd, code)).unwrap()
    };
    let incomplete = |out: Value, files| {
        assert_eq!(out["summary"]["status"], "incomplete", "{out}");
        assert_eq!(out["summary"]["source_coverage"]["over_limit"], 1);
        assert_eq!(out["summary"]["files_scanned"], files);
        assert_eq!(out["findings"], serde_json::json!([]));
    };
    incomplete(report(&[], 0), 2);
    incomplete(report(&["A.asmdef"], 0), 1);
    incomplete(report(&["A.asmdef", "--require-source"], 1), 1);
    incomplete(report(&["B.asmdef", "--require-source"], 1), 1);
    let baseline = root.join("approved.json");
    fs::write(&baseline, "original").unwrap();
    run(
        root,
        &["check", "A.asmdef", "--write-baseline", "approved.json"],
        2,
    );
    assert_eq!(fs::read(&baseline).unwrap(), b"original");
    fs::write(&b, format!("{edge:>64}")).unwrap();
    let exact = report(&["A.asmdef", "--require-source"], 1);
    assert_eq!(exact["summary"]["status"], "violations");
    assert_eq!(
        exact["findings"][0]["rule_id"],
        "arch/no-circular-dependencies"
    );
    fs::write(&b, "{\"name\":\"B\"}\n").unwrap();
    assert_eq!(report(&["A.asmdef"], 0)["summary"]["status"], "clean");
    incomplete(report(&["--staged", "--require-source"], 1), 1);
    fs::write(&b, format!("{edge:>65}")).unwrap();
    fs::write(
        root.join("lintpile.toml"),
        config.replace("enabled=true", "enabled=false"),
    )
    .unwrap();
    assert_eq!(
        report(&["A.asmdef", "--require-source"], 0)["summary"]["status"],
        "clean"
    );
}
