//! Redirector objects, not references in the package import table.
use lintpile_core::{Confidence, Diagnostic, FileContext, Location, RuleCategory, Severity};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

pub(super) const CHAIN: &str = "unreal/redirector-chain";
pub(super) const INVALID: &str = "unreal/redirector-snapshot-invalid";
const VERSION: u32 = 1;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    version: u32,
    engine: String,
    revision: String,
    plan: Plan,
    redirectors: Vec<Redirect>,
    objects: Vec<Object>,
    missing_packages: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    revision: String,
    mounts: Vec<String>,
    complete: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Redirect {
    path: String,
    // Require the field: only an explicit null represents the registry's None tag.
    #[serde(deserialize_with = "Option::deserialize")]
    destination: Option<Object>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Object {
    path: String,
    class: String,
}

fn package(path: &str) -> &str {
    path.split_once('.').map_or(path, |(pkg, _)| pkg)
}

fn covered(path: &str, mounts: &BTreeSet<String>) -> bool {
    path.strip_prefix('/')
        .and_then(|p| p.split_once('/'))
        .is_some_and(|(mount, tail)| {
            mounts.contains(&mount.to_ascii_lowercase()) && !tail.is_empty()
        })
}

fn validated_missing(s: &Snapshot) -> Result<BTreeSet<String>, String> {
    let mounts: BTreeSet<_> = s
        .plan
        .mounts
        .iter()
        .map(|m| m.to_ascii_lowercase())
        .collect();
    if s.version != VERSION
        || s.engine.trim().is_empty()
        || s.revision.trim().is_empty()
        || s.revision != s.plan.revision
        || mounts.is_empty()
        || mounts.len() != s.plan.mounts.len()
        || mounts
            .iter()
            .any(|m| m.trim().is_empty() || m.contains('/'))
    {
        return Err("Expected version 1, engine, matching revision and unique mount names".into());
    }
    let mut missing = BTreeSet::new();
    for p in &s.missing_packages {
        if p.contains('.') || !covered(p, &mounts) || !missing.insert(p.to_ascii_lowercase()) {
            return Err("Expected unique missing packages within covered mounts".into());
        }
    }
    let mut seen = BTreeSet::new();
    for path in s
        .redirectors
        .iter()
        .map(|r| &r.path)
        .chain(s.objects.iter().map(|o| &o.path))
    {
        if !super::object_path(path)
            || !covered(path, &mounts)
            || missing.contains(&package(path).to_ascii_lowercase())
            || !seen.insert(path.to_ascii_lowercase())
        {
            return Err(format!(
                "Duplicate, uncovered or inconsistent object: {path}"
            ));
        }
    }
    for obj in s
        .objects
        .iter()
        .chain(s.redirectors.iter().filter_map(|r| r.destination.as_ref()))
    {
        if !super::object_path(&obj.path) || !super::object_path(&obj.class) {
            return Err("Expected full object and class paths".into());
        }
    }
    Ok(missing)
}

fn diagnostic(ctx: &FileContext, id: &str, severity: Severity, msg: String) -> Diagnostic {
    Diagnostic::new(
        id,
        super::LINTER_NAME,
        severity,
        msg,
        Location::file(ctx.rel_path.clone()),
    )
    .with_category(RuleCategory::Correctness)
    .with_confidence(Confidence::High)
}

fn analyze(ctx: &FileContext, text: &str) -> Result<Vec<Diagnostic>, String> {
    let s: Snapshot = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let missing = validated_missing(&s)?;
    if !s.plan.complete {
        return Ok(Vec::new());
    }
    let mut edges = BTreeMap::new();
    let classes: BTreeMap<_, _> = s
        .objects
        .iter()
        .map(|o| (o.path.to_ascii_lowercase(), &o.class))
        .collect();
    let mut out = Vec::new();
    let mut warn = |msg| out.push(diagnostic(ctx, CHAIN, Severity::Warning, msg));
    for r in &s.redirectors {
        let Some(dest) = &r.destination else {
            warn(format!("{} has a null redirector destination", r.path));
            continue;
        };
        let target = dest.path.to_ascii_lowercase();
        if missing.contains(package(&target)) {
            warn(format!(
                "{} -> {}: destination package absent from the covered loose content",
                r.path, dest.path
            ));
        } else if let Some(actual) = classes.get(&target) {
            if !actual.eq_ignore_ascii_case(&dest.class) {
                warn(format!(
                    "{} -> {}: recorded class {} differs from registry class {actual}; verify class redirects",
                    r.path, dest.path, dest.class
                ));
            }
        }
        edges.insert(r.path.to_ascii_lowercase(), (r.path.as_str(), target));
    }
    // As for device profiles, consume each outgoing edge once. A repeated
    // object within this walk closes a cycle; joining an earlier walk does not.
    while let Some((start, _)) = edges.first_key_value() {
        let mut key = start.clone();
        let mut path = Vec::new();
        while let Some((name, next)) = edges.remove(&key) {
            path.push(name);
            key = next;
        }
        if let Some(i) = path.iter().position(|name| name.eq_ignore_ascii_case(&key)) {
            path.push(path[i]);
            warn(format!("Redirector cycle: {}", path[i..].join(" -> ")));
        }
    }
    Ok(out)
}

pub(super) fn check(ctx: &FileContext, text: &str) -> Vec<Diagnostic> {
    analyze(ctx, text).unwrap_or_else(|e| vec![diagnostic(ctx, INVALID, Severity::Error, e)])
}

#[cfg(test)]
mod tests {
    use crate::{FileContext, Linter, LintpileConfig, UnrealLinter};
    use serde_json::{json, Value};

    fn edge(source: &str, target: &str) -> Value {
        json!({"path":source,"destination":{"path":target,"class":"/Script/Game.Item"}})
    }
    fn sample() -> Value {
        json!({"version":1,"engine":"5.9","revision":"a",
            "plan":{"revision":"a","complete":true,"mounts":["Game","Pack"]},
            "redirectors":[edge("/Game/Old.One","/Pack/New.New"),edge("/Game/Old.Two","/Engine/External.External"),edge("/Game/Old.Three","/Game/Lost.Lost")],
            "objects":[{"path":"/Pack/New.New","class":"/Script/Game.Item"}],"missing_packages":[]})
    }
    fn run(d: &Value) -> Vec<String> {
        let name = "Game.unreal-redirectors.json";
        let ctx = FileContext::from_bytes(name.into(), name.into(), d.to_string().into_bytes());
        UnrealLinter
            .check_file(&ctx, &LintpileConfig::default())
            .into_iter()
            .map(|d| format!("{}: {}", d.rule_id, d.message))
            .collect()
    }
    #[test]
    fn require_positive_absence_evidence_for_missing_package() {
        let mut d = sample();
        assert_eq!(run(&d).len(), 0);
        d["missing_packages"] = json!(["/Game/Lost"]);
        let hits = run(&d);
        assert_eq!(hits.len(), 1);
        assert!(hits[0].starts_with("unreal/redirector-chain:"));
        assert!(hits[0].contains("/Game/Old.Three"));
        assert!(hits[0].contains("/Game/Lost.Lost"));
        d["plan"]["complete"] = json!(false);
        assert_eq!(run(&d).len(), 0);
    }

    #[test]
    fn shared_missing_package_keeps_distinct_object_paths() {
        let mut d = sample();
        d["redirectors"][1] = edge("/Game/Old.Two", "/GAME/Lost.Lost_C");
        d["missing_packages"] = json!(["/game/lost"]);
        let hits = run(&d);
        assert_eq!(hits.len(), 2);
        assert!(hits
            .iter()
            .any(|h| h.contains("/Game/Old.Two -> /GAME/Lost.Lost_C")));
        assert!(hits
            .iter()
            .any(|h| h.contains("/Game/Old.Three -> /Game/Lost.Lost")));
    }

    #[test]
    fn witness_excludes_prefix_and_reports_shared_cycle_once() {
        let mut d = sample();
        d["redirectors"] = json!([
            edge("/Game/A.A", "/Game/B.B"),
            edge("/Game/B.B", "/Pack/C.C"),
            edge("/Pack/C.C", "/game/b.b"),
            edge("/Game/Z.Z", "/Pack/C.C")
        ]);
        let hits = run(&d);
        assert_eq!(hits.len(), 1);
        assert!(hits[0].ends_with("/Game/B.B -> /Pack/C.C -> /Game/B.B"));
        d["redirectors"][2] = edge("/Pack/C.C", "/Pack/New.New");
        assert_eq!(run(&d).len(), 0);
        d["objects"][0]["class"] = json!("/Script/Game.Other");
        let hits = run(&d);
        assert_eq!(hits.len(), 1);
        assert!(hits[0].contains("/Pack/C.C -> /Pack/New.New"));
        assert!(hits[0].contains("/Script/Game.Other"));
    }

    #[test]
    fn unindexed_export_in_known_package_is_unknown() {
        let mut d = sample();
        d["redirectors"][0] = edge("/Game/Old.One", "/Pack/New.Default__New_C");
        assert_eq!(run(&d).len(), 0);
        d["redirectors"][1]["destination"] = Value::Null;
        assert!(run(&d)[0].contains("null redirector"));
        d["redirectors"][1]
            .as_object_mut()
            .unwrap()
            .remove("destination");
        assert!(run(&d)[0].starts_with("unreal/redirector-snapshot-invalid:"));
    }

    #[test]
    fn reject_stale_duplicate_or_contradictory_evidence() {
        for (field, value) in [
            ("version", json!(2)),
            ("revision", json!("old")),
            ("missing_packages", json!(["/Pack/New"])),
            ("missing_packages", json!(["/Gameplay/Lost"])),
            ("missing_packages", json!(["/Game/Old"])),
        ] {
            let mut d = sample();
            d[field] = value;
            assert!(run(&d)[0].starts_with("unreal/redirector-snapshot-invalid:"));
        }
        let mut d = sample();
        d["redirectors"][2]["path"] = json!("/game/old.ONE");
        assert!(run(&d)[0].starts_with("unreal/redirector-snapshot-invalid:"));
    }
}
