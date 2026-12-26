use super::{command, fs, tempdir, Path, Value};
use serde_json::json;

fn scan(root: &Path, workers: &str, second: &str, cached: bool) -> Value {
    let mut cmd = command(root);
    cmd.env("RAYON_NUM_THREADS", workers).args([
        "check", "--format", "json", "--shadow", second, "main.rs", "a.py",
    ]);
    if !cached {
        cmd.arg("--no-cache");
    }
    let output = cmd.output().expect("run lintpile");
    assert!(output.status.success(), "{cmd:?}: {output:?}");
    serde_json::from_slice(&output.stdout).expect("JSON report")
}

#[test]
fn diagnostics_fixes_and_coverage_survive_cache_and_worker_changes() {
    // Independent caches give each worker count a cold start. Keep both across mutations.
    let projects = [("1", tempdir().unwrap()), ("4", tempdir().unwrap())];
    let policy = |limit| {
        format!("[workspace]\nvcs='none'\ncache_dir='.cache'\nmax_text_read_bytes={limit}\n")
    };
    for (_, dir) in &projects {
        let root = dir.path();
        fs::write(root.join("lintpile.toml"), policy(13)).unwrap();
        fs::write(root.join("a.py"), "breakpoint()\n").unwrap();
        fs::write(root.join("b.py"), "breakpoint()\n").unwrap();
        fs::write(root.join("main.rs"), "fn main() {}").unwrap();
    }

    let compare =
        |stage: &str, second: &str, labels: &[(&str, &str)], hits: usize, limit: usize| {
            let mut reference = None;
            for (workers, dir) in &projects {
                for (mode, expected_hits) in [("uncached", 0), ("first", hits), ("warm", 3)] {
                    let context = format!("{stage}, {workers} workers, {mode}");
                    let mut report = scan(dir.path(), workers, second, mode != "uncached");
                    assert_eq!(report["metrics"]["files_scanned"], 3, "{context}");
                    assert_eq!(report["metrics"]["cache_hits"], expected_hits, "{context}");
                    let diagnostics = report["diagnostics"].take();
                    let coverage = report["metrics"]["source_coverage"].take();
                    if let Some((ordered, source)) = &reference {
                        assert_eq!(&diagnostics, ordered, "{context}");
                        assert_eq!(&coverage, source, "{context}");
                    } else {
                        check_labels(&diagnostics, labels, &context);
                        assert_eq!(coverage["max_text_read_bytes"], limit, "{context}");
                        assert_eq!(
                            coverage["over_limit"],
                            if limit == 12 { 2 } else { 0 },
                            "{context}"
                        );
                        reference = Some((diagnostics, coverage));
                    }
                }
            }
        };

    let a = ("a.py", "smells/python-breakpoint");
    let b = ("b.py", "smells/python-breakpoint");
    let z = ("z.py", "smells/python-breakpoint");
    let rust = ("main.rs", "files/final-newline");
    compare("initial", "b.py", &[a, b, rust], 0, 13);
    for (_, dir) in &projects {
        // A narrower check must not evict main.rs: the next scan still expects two hits.
        super::run(dir.path(), &["check", "--shadow", "a.py"], 0);
        fs::write(dir.path().join("b.py"), "print(12345)\n").unwrap();
    }
    compare("same-size edit", "b.py", &[a, rust], 2, 13);
    for (_, dir) in &projects {
        fs::write(dir.path().join("b.py"), "breakpoint()\n").unwrap();
    }
    compare("restore", "b.py", &[a, b, rust], 2, 13);
    for (_, dir) in &projects {
        fs::rename(dir.path().join("b.py"), dir.path().join("z.py")).unwrap();
    }
    compare("rename", "z.py", &[a, rust, z], 2, 13);
    for (_, dir) in &projects {
        let disabled = policy(13) + "[rules]\n'smells/python-breakpoint'='off'\n";
        fs::write(dir.path().join("lintpile.toml"), disabled).unwrap();
    }
    compare("disable rule", "z.py", &[rust], 0, 13);
    for (_, dir) in &projects {
        fs::write(dir.path().join("lintpile.toml"), policy(12)).unwrap();
    }
    compare("lower source limit", "z.py", &[rust], 0, 12);
}

// Agreement alone could hide an identical bug in all six executions.
fn check_labels(diagnostics: &Value, labels: &[(&str, &str)], context: &str) {
    let findings = diagnostics.as_array().expect("ordered diagnostics");
    assert_eq!(findings.len(), labels.len(), "{context}");
    for (finding, &(path, rule)) in findings.iter().zip(labels) {
        assert_eq!(finding["location"]["path"], path, "{context}");
        assert_eq!(finding["rule_id"], rule, "{context}");
        if path == "main.rs" {
            assert_eq!(
                finding["fix"]["edits"],
                json!([{"span":{"start":12,"end":12},"replacement":"\n"}]),
                "{context}"
            );
        }
    }
}

#[cfg(feature = "unreal")]
#[test]
fn unreal_assertion_layout_survives_discovery_and_cache() {
    let dir = super::project();
    let root = dir.path();
    let file = root.join("case.cpp");
    let source = "void f() {\n    checkSlow /* gap */ (\n        ++Count > 0);\n}\n";
    fs::write(&file, source).unwrap();
    let check = || {
        let report = super::run(
            root,
            &["check", "case.cpp", "--format", "json", "--shadow"],
            0,
        );
        let parsed: Value = serde_json::from_str(&report).unwrap();
        parsed["diagnostics"].as_array().unwrap().to_owned()
    };
    assert_eq!(check(), Vec::<Value>::new());
    fs::write(root.join("Game.uproject"), r#"{"EngineAssociation":"5.5"}"#).unwrap();
    let hits = check();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0]["rule_id"], "unreal/cpp-check-side-effect");
    assert_eq!(
        hits[0]["location"]["line_col"],
        serde_json::json!({"line":3,"column":9})
    );
    assert_eq!(hits, check());
    assert_eq!(fs::read(&file).unwrap(), source.as_bytes());

    let queue = "#include <Containers/Queue.h>\nvoid f(TQueue<int>& q, int& n) {\n    checkSlow(++n);\n    checkSlow(q.Dequeue(n));\n}\n";
    fs::write(&file, queue).unwrap();
    let hits = check();
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[1]["rule_id"], "unreal/cpp-check-side-effect");
    assert_ne!(hits[0]["fingerprint"], hits[1]["fingerprint"]);
    let message = hits[1]["message"].as_str().unwrap();
    assert!(message.contains("TQueue::Dequeue") && message.contains("DO_GUARD_SLOW"));
    assert!(hits[1]["fix"].is_null());
    assert_eq!(hits, check());
    assert_eq!(fs::read(file).unwrap(), queue.as_bytes());
}

#[cfg(feature = "unreal")]
#[test]
fn text_spans_select_complete_characters_across_packs() {
    let dir = super::project();
    let root = dir.path();
    fs::write(root.join("lintpile.toml"), "[targets]\nunreal='5.5'\n[linters.yaml.smells]\nmax_class_methods=1\nmax_cognitive_complexity=1\n").unwrap();
    for ch in ['x', 'é', '界', '🎮'] {
        let cases = [
            (
                "class.py",
                "class C: #",
                "    def a(self): pass\n    def b(self): pass",
                "smells/god-class",
            ),
            (
                "function.py",
                "def f(): #",
                "    if a:\n        if b: pass",
                "smells/cognitive-complexity",
            ),
            (
                "branch.py",
                "if k == 'a': #",
                "    pass\nelif k == 'b': pass\nelif k == 'c': pass\nelif k == 'd': pass",
                "smells/stringly-typed-branching",
            ),
        ];
        for (file, header, body, _) in cases {
            fs::write(root.join(file), format!("{header:.<59}{ch}\n{body}\n")).unwrap();
        }
        fs::write(
            root.join("broken.xml"),
            format!("<BuildGraph Name={ch} />\n"),
        )
        .unwrap();
        for _ in 0..2 {
            let report = super::run(root, &["check", "--format", "json", "--shadow"], 0);
            let parsed: Value = serde_json::from_str(&report).unwrap();
            let hits = parsed["diagnostics"].as_array().unwrap();
            let mut expected = std::collections::BTreeSet::from([
                "class.py",
                "function.py",
                "branch.py",
                "broken.xml",
            ]);
            for hit in hits {
                let loc = &hit["location"];
                let file = loc["path"].as_str().unwrap();
                assert!(expected.remove(file), "unexpected or duplicate: {hit}");
                let text = fs::read_to_string(root.join(file)).unwrap();
                let span: lintpile_core::Span =
                    serde_json::from_value(loc["span"].clone()).unwrap();
                let snippet = text.get(span.start..span.end).expect("valid UTF-8 range");
                if file == "broken.xml" {
                    assert_eq!(hit["rule_id"], "unreal/buildgraph-xml-error");
                    assert_eq!(snippet, ch.to_string());
                } else {
                    let (_, _, _, rule) = cases.iter().find(|case| case.0 == file).unwrap();
                    assert_eq!(hit["rule_id"], *rule);
                    assert_eq!(snippet, &text[..if ch.is_ascii() { 60 } else { 59 }]);
                }
            }
            assert!(expected.is_empty(), "missing: {expected:?}");
        }
    }
}
