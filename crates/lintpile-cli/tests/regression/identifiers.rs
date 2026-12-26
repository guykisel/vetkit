use super::{fs, init_git, project, run, Path, Value};

const CFG: &str = r#"[linters.identifiers.actions]
catalog = { path = "actions.json", records = "actions", field = "name" }
references = [{ path = "bindings.toml", field = "action" }]
calls = [{ path = "player.py", function = "input.press" }]
external_ids = ["mod_jump"]
"#;
const ACTIONS: &str = r#"{"actions":[{"name":"jump_heavy"},{"name":"dash"}]}"#;
const SCRIPT: &str = "# menué\ninput.press('jump_haevy')\ninput.press('dash')\ninput.press('mod_jump')\ninput.press(runtime)\nother.press('unknown')\ndef preview(input):\n    input.press('unknown')\n";

fn setup(root: &Path) {
    for (file, text) in [
        ("lintpile.toml", CFG),
        ("actions.json", ACTIONS),
        ("bindings.toml", "action = 'jump_haevy'\n"),
        ("player.py", SCRIPT),
    ] {
        fs::write(root.join(file), text).expect("write fixture");
    }
}

fn hits(root: &Path, args: &[&str]) -> Vec<Value> {
    let mut cmd = vec!["check", "--shadow", "--format", "json"];
    cmd.extend_from_slice(args);
    let report: Value = serde_json::from_str(&run(root, &cmd, 0)).expect("report");
    report["diagnostics"]
        .as_array()
        .expect("diagnostics")
        .iter()
        .filter(|d| {
            d["rule_id"]
                .as_str()
                .is_some_and(|x| x.starts_with("identifiers/"))
        })
        .cloned()
        .collect()
}

#[test]
fn identifiers_resolve_data_and_script_references_and_preserve_source_spans() {
    let dir = project();
    let root = dir.path();
    setup(root);
    let full = hits(root, &["--no-cache"]);
    assert_eq!(full.len(), 2, "{full:?}");
    for (d, file) in full.iter().zip(["bindings.toml", "player.py"]) {
        assert_eq!(d["rule_id"], "identifiers/unknown");
        assert_eq!(d["location"]["path"], file);
        assert_eq!(d["confidence"], "medium");
        assert!(d["fix"].is_null());
        assert!(d["message"].as_str().unwrap().contains("jump_heavy"));
        let src = fs::read_to_string(root.join(file)).unwrap();
        let pos = src.find("jump_haevy").unwrap() - 1;
        assert_eq!(d["location"]["span"]["start"], pos);
        assert_eq!(d["location"]["span"]["end"], pos + 12);
        let related = &d["related"][0]["location"];
        assert_eq!(related["path"], "actions.json");
        assert_eq!(
            related["span"]["start"],
            ACTIONS.find("jump_heavy").unwrap() - 1
        );
        assert_eq!(hits(root, &[file]), vec![d.clone()]);
    }
    assert_eq!(hits(root, &["actions.json"]), full);
    assert_eq!(hits(root, &[]), full);
    fs::write(root.join("actions.json"), ACTIONS.replace("heavy", "haevy")).unwrap();
    assert_eq!(hits(root, &[]), Vec::<Value>::new());
}

#[test]
fn identifiers_keep_unknowns_without_guessing_through_ties_or_partial_catalogs() {
    let dir = project();
    let root = dir.path();
    setup(root);
    let catalog = root.join("actions.json");
    for data in [
        r#"{"actions":[{"name":"jump_heavy"},{"name":"jump_haevyy"}]}"#,
        r#"{"actions":[]}"#,
    ] {
        fs::write(&catalog, data).unwrap();
        let refs = hits(root, &["bindings.toml"]);
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0]["rule_id"], "identifiers/unknown");
        assert!(!refs[0]["message"]
            .as_str()
            .unwrap()
            .contains("Did you mean"));
        assert_eq!(refs[0]["related"][0]["location"]["path"], "actions.json");
    }
    for data in [
        "{",
        "{}",
        "\0",
        r#"{"actions":[{}, {"name":"jump_heavy"}]}"#,
        r#"{"actions":[{"name":"jump_heavy"},{"name":"jump_heavy"}]}"#,
        r#"{"actions":[],"\u0061ctions":[]}"#,
        r#"{"actions":[{"name":123}]}"#,
    ] {
        fs::write(&catalog, data).unwrap();
        let ds = hits(root, &["bindings.toml"]);
        assert_eq!(ds.len(), 1, "{data:?} {ds:?}");
        assert_eq!(ds[0]["rule_id"], "identifiers/incomplete");
        assert_eq!(ds[0]["location"]["path"], "actions.json");
    }
    fs::remove_file(&catalog).unwrap();
    assert_eq!(
        hits(root, &["bindings.toml"])[0]["rule_id"],
        "identifiers/incomplete"
    );
    fs::write(root.join("unrelated.txt"), "hello\n").unwrap();
    assert_eq!(hits(root, &["unrelated.txt"]), Vec::<Value>::new());
}

#[test]
fn identifiers_provider_only_stage_rechecks_unchanged_consumers_against_the_index() {
    let dir = project();
    let root = dir.path();
    setup(root);
    let git = init_git(root);
    let catalog = root.join("actions.json");
    let valid = ACTIONS.replace("heavy", "haevy");
    fs::write(&catalog, &valid).unwrap();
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
    fs::write(&catalog, ACTIONS.replace("jump_heavy", "sprint")).unwrap();
    git(&["add", "actions.json"]);
    fs::write(&catalog, &valid).unwrap();
    assert_eq!(hits(root, &[]), Vec::<Value>::new());
    let ds = hits(root, &["--staged"]);
    assert_eq!(ds.len(), 2, "{ds:?}");
    assert_eq!(ds[0]["location"]["path"], "bindings.toml");
    assert_eq!(ds[1]["location"]["path"], "player.py");
    assert!(ds.iter().all(|d| d["rule_id"] == "identifiers/unknown"));
    git(&["rm", "-f", "actions.json"]);
    fs::write(&catalog, &valid).unwrap();
    let missing = hits(root, &["--staged"]);
    assert_eq!(missing.len(), 1);
    assert_eq!(missing[0]["rule_id"], "identifiers/incomplete");
}

#[test]
fn identifiers_separate_namespaces_and_decode_data_but_not_script_expressions() {
    let dir = project();
    let root = dir.path();
    setup(root);
    fs::write(
        root.join("lintpile.toml"),
        format!(
            r#"{CFG}
[linters.identifiers.labels]
catalog = {{path="labels.toml", records="messages", field="id"}}
references = [{{path="menu.json", records="buttons", field="label"}}]
calls = [{{path="ui.js", function="ui.translate"}}]
"#
        ),
    )
    .unwrap();
    fs::write(
        root.join("labels.toml"),
        "[[messages]]\nid='menué'\n[[messages]]\nid='jump_haevy'\n",
    )
    .unwrap();
    let menu = r#"{"buttons":[{"label":"menu\u00e9"},{"label":"da\u0073h"}]}"#;
    fs::write(root.join("menu.json"), menu).unwrap();
    fs::write(
        root.join("ui.js"),
        r"ui.translate('dash');
ui.translate('menué');
ui.translate(`computed${n}`);
ui.translate('da\x73h');
ui.translate(other);
function preview(ui) { ui.translate('dash'); }
other.ui.translate('dash');
",
    )
    .unwrap();
    let ds = hits(root, &["labels.toml"]);
    assert_eq!(ds.len(), 2, "{ds:?}");
    assert_eq!(ds[0]["location"]["path"], "menu.json");
    assert_eq!(
        ds[0]["location"]["span"]["start"],
        menu.find("\"da").unwrap()
    );
    assert_eq!(ds[1]["location"]["path"], "ui.js");
    assert!(ds
        .iter()
        .all(|d| d["message"].as_str().unwrap().contains("dash")));
    assert_eq!(hits(root, &[]).len(), 4);
}

#[test]
fn identifiers_reject_unsafe_paths_and_undeclared_consumer_shapes() {
    let dir = project();
    for bad in [
        CFG.replace("actions.json", "../actions.json"),
        CFG.replace("bindings.toml", "*.toml"),
        CFG.replace("input.press", "input().press"),
        CFG.replace("player.py", "player.rs"),
        CFG.replace("player.py", "player.PY"),
        CFG.replace("player.py", "player"),
        CFG.replace("player.py", "../player.js"),
        CFG.replace("player.py", "*.js"),
        CFG.replace("field =", "fields ="),
    ] {
        fs::write(dir.path().join("lintpile.toml"), bad).unwrap();
        run(dir.path(), &["rules"], 2);
    }
}

#[test]
fn identifiers_staged_consumer_uses_index_catalog_not_working_copy() {
    let dir = project();
    let root = dir.path();
    setup(root);
    let git = init_git(root);
    let binding = root.join("bindings.toml");
    fs::write(&binding, "action='dash'\n").unwrap();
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
    fs::write(&binding, "action='jump_haevy'\n").unwrap();
    git(&["add", "bindings.toml"]);
    fs::write(root.join("actions.json"), ACTIONS.replace("heavy", "haevy")).unwrap();
    let staged = hits(root, &["--staged"]);
    assert_eq!(staged.len(), 1, "{staged:?}");
    assert_eq!(staged[0]["location"]["path"], "bindings.toml");
    assert_eq!(staged[0]["rule_id"], "identifiers/unknown");
    assert_eq!(hits(root, &[]), Vec::<Value>::new());
}

#[test]
fn identifiers_report_bad_selectors_and_keep_other_consumers() {
    let dir = project();
    let root = dir.path();
    setup(root);
    fs::write(root.join("bindings.toml"), "field='dash'\n").unwrap();
    let ds = hits(root, &[]);
    assert_eq!(ds.len(), 2);
    assert_eq!(ds[0]["rule_id"], "identifiers/incomplete");
    assert_eq!(ds[1]["rule_id"], "identifiers/unknown");
    fs::write(
        root.join("lintpile.toml"),
        format!("{CFG}\n[linters.yaml]\nenabled=false\n"),
    )
    .unwrap();
    run(root, &["rules"], 2);
}
