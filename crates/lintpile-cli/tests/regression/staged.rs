use super::{fs, init_git, project, run, Value};

#[test]
fn pending_changelist_is_a_perforce_only_read_only_scope() {
    let dir = project();
    let root = dir.path();
    for vcs in ["git", "none", "lore"] {
        run(root, &["check", "--vcs", vcs, "--changelist", "default"], 2);
    }
    for other in ["--staged", "--changed", "--since=1", "test.py"] {
        run(root, &["check", "--changelist", "4", other], 2);
    }
    run(root, &["fix", "--changelist", "4"], 2);
}

#[test]
fn check_staged_reads_index_including_snippets() {
    let dir = project();
    let root = dir.path();
    let git = init_git(root);
    let name = "partial staged.py";
    let path = root.join(name);
    fs::write(&path, "breakpoint()\n").unwrap();
    git(&["add", "--", name, "lintpile.toml"]);
    fs::write(&path, "pass\n").unwrap();
    let check = || {
        let report = run(root, &["check", "--staged", "--format", "agent"], 1);
        let json: Value = serde_json::from_str(&report).unwrap();
        assert_eq!(json["findings"][0]["snippet"], "breakpoint()");
        assert_eq!(json["findings"][0]["file"], name);
    };
    check();
    run(root, &["fix", "--staged"], 2);
    run(root, &["check", "--staged", name], 2);
    assert_eq!(fs::read_to_string(&path).unwrap(), "pass\n");
    fs::remove_file(path).unwrap();
    check();
}

#[test]
fn staged_case_move_deletion_and_policy_inputs_use_proposed_bytes() {
    let dir = project();
    let root = dir.path();
    let git = init_git(root);
    fs::create_dir(root.join("rules")).unwrap();
    fs::write(
        root.join("lintpile.toml"),
        "[workspace]\nbaseline = 'baseline.json'\n[policy]\nfail_on_categories = []\n",
    )
    .unwrap();
    fs::write(
        root.join("baseline.json"),
        r#"{"version":1,"fingerprints":[]}"#,
    )
    .unwrap();
    fs::write(root.join("old.py"), "breakpoint()\n").unwrap();
    fs::write(root.join("gone.py"), "breakpoint()\n").unwrap();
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
        "base",
    ]);
    git(&["mv", "old.py", "tmp.py"]);
    git(&["mv", "tmp.py", "Old.py"]);
    git(&["rm", "gone.py"]);
    fs::write(root.join("rules/local.yaml"), "broken: [").unwrap();
    fs::write(root.join("baseline.json"), "invalid").unwrap();
    let report = run(root, &["check", "--staged", "--format", "agent"], 1);
    let json: Value = serde_json::from_str(&report).unwrap();
    assert_eq!(json["findings"][0]["file"], "Old.py");
    assert_eq!(json["summary"]["files_scanned"], 1);
    git(&["add", "rules/local.yaml"]);
    fs::remove_file(root.join("rules/local.yaml")).unwrap();
    run(root, &["check", "--staged"], 2);
}

#[test]
fn staged_policy_and_extends_ignore_checkout_edits_and_preserve_index() {
    let dir = project();
    let root = dir.path();
    let git = init_git(root);
    let policy = root.join("lintpile.toml");
    let parent = root.join("base.toml");
    fs::write(&policy, "extends = ['base.toml']\n").unwrap();
    fs::write(&parent, "[workspace]\ninclude = ['**/*.rs']\n").unwrap();
    fs::write(root.join("case.rs"), "fn main() {}").unwrap();
    git(&["add", "case.rs"]);
    let args = [
        "check",
        "--staged",
        "--no-cache",
        "--fail-on",
        "warning",
        "--format",
        "agent",
    ];
    run(root, &args, 2);
    git(&["add", "lintpile.toml"]);
    run(root, &args, 2);
    git(&["add", "base.toml"]);
    let index = root.join(".git/index");
    let before = fs::read(&index).unwrap();
    let expected = run(root, &args, 1);
    assert!(expected.contains("files/final-newline"));
    let excluded = "[workspace]\nexclude = ['case.rs']\n";
    fs::write(&parent, excluded).unwrap();
    fs::write(&policy, excluded).unwrap();
    let findings =
        |report: &str| serde_json::from_str::<Value>(report).unwrap()["findings"].clone();
    assert_eq!(findings(&run(root, &args, 1)), findings(&expected));
    run(
        root,
        &[
            "check",
            "--staged",
            "--config",
            "lintpile.toml",
            "--fail-on",
            "warning",
        ],
        0,
    );
    assert_eq!(fs::read_to_string(&policy).unwrap(), excluded);
    fs::remove_file(&policy).unwrap();
    assert_eq!(findings(&run(root, &args, 1)), findings(&expected));
    assert!(!policy.exists());
    assert_eq!(fs::read_to_string(parent).unwrap(), excluded);
    assert_eq!(fs::read(index).unwrap(), before);
}

#[test]
fn staged_gitlinks_cannot_be_hidden_by_diff_preferences() {
    let dir = project();
    let root = dir.path();
    let git = init_git(root);
    let child = root.join("Tools");
    fs::create_dir(&child).unwrap();
    let tools = init_git(&child);
    let commit = [
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.invalid",
        "-c",
        "commit.gpgsign=false",
        "commit",
        "--allow-empty",
        "-qm",
        "snapshot",
    ];
    tools(&commit);
    fs::write(
        root.join(".gitmodules"),
        "[submodule \"Tools\"]\npath = Tools\nurl = ../Tools\n",
    )
    .unwrap();
    git(&["config", "diff.ignoreSubmodules", "all"]);
    git(&["add", "lintpile.toml", ".gitmodules", "Tools"]);
    let rejects_link = || {
        let result = super::command(root)
            .args(["check", "--staged"])
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&result.stderr)
            .contains("unsupported staged file mode 160000 for Tools"));
    };
    rejects_link();
    git(&commit);

    // A dirty checkout alone must not change the proposed commit.
    fs::write(child.join("dirty.py"), "breakpoint()\n").unwrap();
    let check = ["check", "--staged", "--format", "json"];
    let report: Value = serde_json::from_str(&run(root, &check, 0)).unwrap();
    assert_eq!(report["metrics"]["files_scanned"], 0);
    tools(&["add", "dirty.py"]);
    tools(&commit);
    git(&["add", "Tools"]);
    rejects_link();
    git(&["config", "--unset", "diff.ignoreSubmodules"]);
    git(&["config", "submodule.Tools.ignore", "all"]);
    fs::write(root.join("regular.py"), "pass\n").unwrap();
    git(&["add", "regular.py"]);
    rejects_link();

    git(&["update-index", "--force-remove", "Tools"]);
    let report: Value = serde_json::from_str(&run(root, &check, 0)).unwrap();
    assert_eq!(report["metrics"]["files_scanned"], 1);
}

fn commit_fixture(git: &impl Fn(&[&str])) {
    git(&[
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.invalid",
        "-c",
        "commit.gpgsign=false",
        "commit",
        "-qm",
        "base",
    ]);
}

#[cfg(feature = "arch")]
#[test]
fn generated_unity_cycle_keeps_the_editable_member_across_scopes() {
    let dir = project();
    let root = dir.path();
    let git = init_git(root);
    let output = "Assets/Generated/Output.asmdef";
    let more = "Assets/Generated/More.asmdef";
    let editable = "Assets/Runtime/Editable.asmdef";
    fs::create_dir_all(root.join("Assets/Generated")).unwrap();
    fs::create_dir_all(root.join("Assets/Runtime")).unwrap();
    fs::write(
        root.join("lintpile.toml"),
        "[workspace]\nvcs='git'\n[targets]\nunity='6000.7.1'\n",
    )
    .unwrap();
    let write = |path: &str, name: &str, references: &[&str]| {
        let manifest = serde_json::json!({"name": name, "references": references});
        // A file-level warning distinguishes selected output from graph context.
        let padding = if path == output { "  " } else { "" };
        fs::write(root.join(path), format!("{manifest}{padding}\n")).unwrap();
    };
    write(output, "A", &[]);
    write(more, "B", &["C"]);
    write(editable, "C", &["A"]);
    git(&["add", "Assets", "lintpile.toml"]);
    commit_fixture(&git);

    let check = |scope: &[&str], exit| {
        let mut args = vec!["check", "--no-cache", "--format", "json"];
        args.extend_from_slice(scope);
        let report: Value = serde_json::from_str(&run(root, &args, exit)).unwrap();
        if !scope.is_empty() {
            assert_eq!(report["metrics"]["files_scanned"], 1, "{scope:?}");
        }
        report["diagnostics"].as_array().unwrap().clone()
    };
    assert_eq!(check(&[editable], 0), Vec::<Value>::new());
    write(output, "A", &["B"]);
    git(&["add", output]);

    let cycle = |scope: &[&str]| {
        let mut hits = check(scope, 1);
        if scope != [editable] {
            let warning = hits
                .iter()
                .position(|d| d["rule_id"] == "files/no-trailing-whitespace")
                .expect("selected generated output");
            let location = &hits.remove(warning)["location"]["path"];
            assert_eq!(location.as_str().unwrap().replace('\\', "/"), output);
        }
        assert_eq!(hits.len(), 1, "{scope:?}");
        let mut hit = hits.pop().unwrap();
        assert_eq!(hit["rule_id"], "arch/no-circular-dependencies");
        assert_eq!(hit["related"].as_array().unwrap().len(), 2);
        // The selected editable member can be the *last* related location.
        for (pointer, expected) in [
            ("/location/path", output),
            ("/related/0/location/path", more),
            ("/related/1/location/path", editable),
        ] {
            let path = hit.pointer_mut(pointer).unwrap();
            assert_eq!(path.as_str().unwrap().replace('\\', "/"), expected);
            *path = expected.into();
        }
        hit
    };
    let full = cycle(&[]);
    assert!(full["fingerprint"].is_string());
    assert_eq!(cycle(&[editable]), full);
    assert_eq!(cycle(&["--changed"]), full);
    // Clear both a selected and an unchanged edge on disk, not in the index.
    write(output, "A", &[]);
    write(editable, "C", &[]);
    assert_eq!(check(&[editable], 0), Vec::<Value>::new());
    assert_eq!(cycle(&["--staged"]), full);
}

fn png_findings(root: &std::path::Path) -> Vec<Value> {
    let report: Value =
        serde_json::from_str(&run(root, &["check", "--staged", "--format", "json"], 0))
            .expect("staged JSON");
    report["diagnostics"]
        .as_array()
        .expect("diagnostics array")
        .iter()
        .filter(|d| d["rule_id"] == "files/git-text-png")
        .cloned()
        .collect::<Vec<_>>()
}

#[test]
fn staged_git_text_checks_png_bytes_and_versioned_policy() {
    let dir = project();
    let root = dir.path();
    let git = init_git(root);
    let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x02\0\0\0\x90wS\xde\0\0\0\x0cIDATx\x9cc```\0\0\0\x04\0\x01\xf6\x178U\0\0\0\0IEND\xaeB`\x82";
    let attrs = root.join("Art/.gitattributes");
    fs::create_dir(root.join("Art")).unwrap();
    fs::write(root.join(".gitattributes"), "*.png -text\n").unwrap();
    fs::write(root.join("Art/one tile.png"), png).unwrap();
    fs::write(root.join("Art/example.png"), "not an image\n").unwrap();
    fs::write(
        root.join("Art/pointer.png"),
        "version https://git-lfs.github.com/spec/v1\n",
    )
    .unwrap();
    git(&["add", "."]);
    commit_fixture(&git);
    fs::create_dir_all(root.join(".git/info")).unwrap();
    fs::write(root.join(".git/info/attributes"), "*.png -text !eol\n").unwrap();
    fs::write(root.join("Art/one tile.png"), "contrary checkout").unwrap();
    for (policy, expected) in [
        ("text eol=crlf", Some("export")),
        ("text eol=lf", Some("staging")),
        ("!text eol=crlf", Some("export")),
        ("eol=crlf", None),
        ("text=auto eol=crlf", None),
        ("-text", None),
        ("text filter=external eol=crlf", None),
        ("text working-tree-encoding=UTF-8", None),
    ] {
        fs::write(&attrs, format!("*.png {policy}\n")).unwrap();
        git(&["add", "Art/.gitattributes"]);
        fs::write(&attrs, "*.png -text\n").unwrap();
        let findings = png_findings(root);
        assert_eq!(findings.len(), usize::from(expected.is_some()), "{policy}");
        if let Some(word) = expected {
            assert!(findings[0]["message"].as_str().unwrap().contains(word));
            assert_eq!(findings[0]["location"]["path"], "Art/one tile.png");
            assert!(findings[0]["fix"].is_null());
        }
    }
    // Git warns about an invalid attribute name but can still exit successfully.
    fs::write(&attrs, "*.png bad?name\n").unwrap();
    git(&["add", "Art/.gitattributes"]);
    run(root, &["check", "--staged"], 2);
    fs::remove_file(root.join(".git/info/attributes")).unwrap();
    fs::write(&attrs, "fresh.png text eol=lf\n").unwrap();
    fs::write(root.join("Art/fresh.png"), png).unwrap();
    git(&[
        "-c",
        "core.safecrlf=false",
        "add",
        "Art/.gitattributes",
        "Art/fresh.png",
    ]);
    let findings = png_findings(root);
    assert_eq!(findings.len(), 1);
    // A staged-only diagnostic must also be discoverable in the CLI registry.
    let rules: Vec<Value> =
        serde_json::from_str(&run(root, &["rules", "--format", "json"], 0)).unwrap();
    let registered: Vec<_> = rules
        .iter()
        .filter(|r| r["id"] == findings[0]["rule_id"])
        .collect();
    assert_eq!(registered.len(), 1, "expected one PNG rule registration");
    for key in ["linter", "category", "confidence"] {
        assert_eq!(registered[0][key], findings[0][key]);
    }
    assert_eq!(registered[0]["default_severity"], findings[0]["severity"]);
    assert_eq!(registered[0]["fixable"], false);
    assert!(findings[0]["message"]
        .as_str()
        .unwrap()
        .contains("normalized"));
    assert_eq!(fs::read(root.join("Art/fresh.png")).unwrap(), png);
}

#[test]
fn staged_png_policy_compares_inherited_attributes_and_respects_scope() {
    let dir = project();
    let root = dir.path();
    let git = init_git(root);
    fs::create_dir(root.join("Art")).unwrap();
    let policy = root.join(".gitattributes");
    fs::write(&policy, "*.png text eol=crlf\n").unwrap();
    fs::write(root.join("Art/.gitattributes"), "*.png -text\n").unwrap();
    fs::write(root.join("Art/tile.png"), b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR").unwrap();
    git(&["add", "."]);
    commit_fixture(&git);
    git(&["rm", "-q", "Art/.gitattributes"]);
    assert_eq!(png_findings(root).len(), 1);
    for config in [
        "[workspace]\nexclude = ['Art/*.png']\n",
        "[linters.files]\nenabled = false\n",
        "[rules]\n'files/git-text-png' = 'off'\n",
    ] {
        fs::write(root.join("lintpile.toml"), config).unwrap();
        git(&["add", "lintpile.toml"]);
        assert_eq!(png_findings(root).len(), 0);
    }
    git(&["reset", "-q", "HEAD", "--", "lintpile.toml"]);
    commit_fixture(&git);
    fs::write(&policy, "*.png text eol=crlf\n*.txt text\n").unwrap();
    git(&["add", ".gitattributes"]);
    assert_eq!(png_findings(root).len(), 0);
}

#[test]
fn staged_symlink_loss_requires_same_path_and_blob() {
    let dir = project();
    let root = dir.path();
    let git = init_git(root);
    let output = |args: &[&str]| {
        let out = super::fixture_command(root, "git")
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    // Make real Git link entries without creating or resolving OS links.
    let blob = |bytes: &[u8]| {
        fs::write(root.join("input"), bytes).unwrap();
        output(&["hash-object", "-w", "--no-filters", "input"])
    };
    let stage = |mode: &str, oid: &str, name: &str| {
        git(&["update-index", "--add", "--cacheinfo", mode, oid, name]);
    };
    let target = blob(b"tile.raw");
    git(&["add", "lintpile.toml"]);
    for path in [
        "one tile.ref",
        "tool",
        "copy",
        "edited",
        "lf",
        "crlf",
        "removed",
        "moved",
        "excluded",
        "unchanged",
    ] {
        stage("120000", &target, path);
    }
    stage("100644", &target, "ordinary");
    commit_fixture(&git);
    for path in ["one tile.ref", "excluded"] {
        stage("100644", &target, path);
    }
    stage("100755", &target, "tool");
    stage("100755", &target, "ordinary");
    stage("100644", &blob(b"\x89PNG\r\n\x1a\n"), "copy");
    stage("100644", &blob(b"tile.txt"), "edited");
    stage("100644", &blob(b"tile.raw\n"), "lf");
    stage("100644", &blob(b"tile.raw\r\n"), "crlf");
    git(&["update-index", "--force-remove", "removed", "moved"]);
    stage("100644", &target, "new-name");
    fs::write(root.join("one tile.ref"), b"contrary checkout").unwrap();
    let config = |text: &str| {
        fs::write(root.join("lintpile.toml"), text).unwrap();
        git(&["add", "lintpile.toml"]);
    };
    config("[workspace]\nexclude = ['excluded']\n");
    let check = || {
        let tree = output(&["write-tree"]);
        let report: Value =
            serde_json::from_str(&run(root, &["check", "--staged", "--format", "json"], 0))
                .unwrap();
        assert_eq!(output(&["write-tree"]), tree);
        report["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|d| d["rule_id"] == "files/lost-symlink")
            .cloned()
            .collect::<Vec<_>>()
    };
    let hits = check();
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0]["location"]["path"], "one tile.ref");
    assert_eq!(hits[1]["location"]["path"], "tool");
    assert_eq!(check(), hits);
    let rules: Vec<Value> =
        serde_json::from_str(&run(root, &["rules", "--format", "json"], 0)).unwrap();
    let registered: Vec<_> = rules
        .iter()
        .filter(|r| r["id"] == hits[0]["rule_id"])
        .collect();
    assert_eq!(registered.len(), 1);
    assert_eq!(registered[0]["fixable"], false);
    for hit in hits {
        assert_eq!(hit["severity"], "warning");
        assert_eq!(hit["severity"], registered[0]["default_severity"]);
        assert_eq!(hit["category"], "correctness");
        assert!(hit["fix"].is_null());
    }
    config("[rules]\n'files/lost-symlink' = 'off'\n");
    assert_eq!(check().len(), 0);
    config("[linters.files]\nenabled = false\n");
    assert_eq!(check().len(), 0);
    assert_eq!(
        fs::read(root.join("one tile.ref")).unwrap(),
        b"contrary checkout"
    );
}
