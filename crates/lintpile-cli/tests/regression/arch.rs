use super::{fs, project, run, Value};
use serde_json::json;

#[test]
fn build_cs_boundaries_only_report_live_dependency_literals() {
    let dir = project();
    let root = dir.path();
    fs::write(
        root.join("lintpile.toml"),
        "[[linters.arch.boundaries]]\nfrom='Game'\nforbid=['UnrealEd']\n",
    )
    .unwrap();
    let path = root.join("Game.Build.cs");
    let call = r#"PrivateDependencyModuleNames.Add("UnrealEd");"#;
    let check = |text: &str, code| {
        fs::write(&path, text).unwrap();
        let output = run(
            root,
            &["check", "--no-cache", "--format", "agent", "Game.Build.cs"],
            code,
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
        serde_json::from_str::<Value>(&output).unwrap()["findings"].clone()
    };
    let quiet =
        format!("// {call}\n/* {call} */\nif (false) {{ {call} }}\n#if false\n{call}\n#endif\n");
    assert_eq!(check(&quiet, 0), serde_json::json!([]));
    let result = check(&format!("{quiet}{call}\n"), 1);
    assert_eq!(result.as_array().unwrap().len(), 1);
    assert_eq!(result[0]["rule_id"], "arch/forbidden-dependency");
    assert_eq!(result[0]["line"], 7);
    assert_eq!(result[0]["file"], "Game.Build.cs");
}

fn trial() -> Value {
    let example = include_str!("../../../../docs/build-cache-trials.md")
        .split_once("```json")
        .expect("documented JSON block")
        .1
        .split_once("```")
        .expect("end of JSON block")
        .0;
    serde_json::from_str(example).expect("valid documented build trial")
}

#[test]
fn build_trial_needs_reuse_and_changed_bytes() {
    let dir = project();
    let root = dir.path();
    fs::write(root.join("lintpile.toml"), "").unwrap();
    let name = "cook.lintpile-build-trial.json";
    let check = |trial: &Value, expected: Option<&str>| {
        let bytes = format!("{trial}\n");
        fs::write(root.join(name), &bytes).unwrap();
        let output = run(
            root,
            &["check", "--require-source", "--format", "agent", name],
            i32::from(expected.is_some()),
        );
        let report: Value = serde_json::from_str(&output).unwrap();
        let hits = report["findings"].as_array().unwrap();
        assert_eq!(hits.len(), usize::from(expected.is_some()), "{hits:?}");
        if let Some(rule) = expected {
            assert_eq!(hits[0]["rule_id"], rule);
            assert_eq!(hits[0]["file"], name);
            assert_eq!(hits[0]["confidence"], "high");
            if rule == "arch/stale-build-reuse" {
                let message = hits[0]["message"].as_str().unwrap();
                let expected = if trial["factor"] == "tool" {
                    "Skipped action kept the old output after a tool change"
                } else {
                    "Cache hit kept the old output after a profile change"
                };
                assert!(message.starts_with(expected), "{message}");
            }
        }
        assert_eq!(fs::read_to_string(root.join(name)).unwrap(), bytes);
    };
    let stale = Some("arch/stale-build-reuse");
    let invalid = Some("arch/invalid-build-trial");
    let mut data = trial();
    check(&data, stale);
    check(&data, stale);
    data["decision"]["warm_key"] = json!("k2");
    check(&data, invalid);
    data["decision"] = json!({"kind":"skipped"});
    data["factor"] = json!("tool");
    check(&data, stale);
    data["decision"] = json!({"kind":"executed"});
    data["warm"]["producer"] = json!("run4");
    data["warm"]["output"] = json!("y");
    check(&data, None);
    data["warm"]["producer"] = json!("run2");
    check(&data, invalid);
    data["warm"]["producer"] = json!("run4");
    data["warm"]["output"] = json!("x");
    check(&data, invalid);
    let mut unchanged = trial();
    for row in ["clean", "repeat"] {
        unchanged[row]["output"] = json!("x");
    }
    check(&unchanged, None);
    for (field, bad) in [
        ("/complete", json!(false)),
        ("/version", json!(2)),
        ("/warm/context", json!("other")),
        ("/warm/input", json!("a")),
        ("/clean/input", json!("a")),
        ("/repeat/input", json!("a")),
        (
            "/decision",
            json!({"kind":"hit","seed_key":"","warm_key":""}),
        ),
        ("/decision", json!({"kind":"skipped","warm_key":"k1"})),
        ("/warm/output", json!("y")),
        ("/warm/producer", json!("other")),
        ("/repeat/producer", json!("run2")),
        ("/clean/output", json!("z")),
        ("/seed/input", json!("")),
    ] {
        let mut bad_trial = trial();
        *bad_trial.pointer_mut(field).unwrap() = bad;
        check(&bad_trial, invalid);
    }
    check(&json!({}), invalid);
    fs::write(root.join("ordinary.json"), format!("{}\n", trial())).unwrap();
    run(root, &["check", "ordinary.json"], 0);
}
