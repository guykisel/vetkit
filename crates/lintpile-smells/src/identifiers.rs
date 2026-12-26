//! Exact membership in a project-declared closed catalog; hints are secondary.
mod extract;

use crate::literal_ids::{candidates, valid_name, valid_path};
use anyhow::{ensure, Result};
use camino::{Utf8Path, Utf8PathBuf};
use lintpile_core::{
    config::IdentifierConfig, Confidence, Diagnostic, FileContext, LineCol, Linter, LintpileConfig,
    Location, RuleCategory, RuleMetadata, Severity, WorkspaceContext, WorkspaceFileSummary,
};
use std::collections::{BTreeMap, BTreeSet};

const NAME: &str = "identifiers";
const UNKNOWN: &str = "identifiers/unknown";
const INCOMPLETE: &str = "identifiers/incomplete";

pub struct IdentifierLinter {
    sources: BTreeSet<Utf8PathBuf>,
}

impl IdentifierLinter {
    pub fn new(cfg: &LintpileConfig) -> Result<Self> {
        let mut sources = BTreeSet::new();
        for (name, spec) in &cfg.linters.identifiers {
            ensure!(
                cfg.linters.yaml.enabled && valid_name(name, false)
                    && (!spec.calls.is_empty() || !spec.references.is_empty()),
                "linters.identifiers.{name}: enable YAML and supply an ASCII namespace and at least one consumer");
            ensure!(
                spec.calls.iter().collect::<BTreeSet<_>>().len() == spec.calls.len()
                    && spec.references.iter().collect::<BTreeSet<_>>().len()
                        == spec.references.len(),
                "linters.identifiers.{name}: duplicate consumer"
            );
            for source in std::iter::once(&spec.catalog).chain(&spec.references) {
                ensure!(
                    !source.field.is_empty() && source.records.as_ref().is_none_or(|key| !key.is_empty())
                        && valid_path(&source.path, &["toml", "json"]),
                    "linters.identifiers.{name}: expected a literal project-relative JSON or TOML file and field"
                );
                sources.insert(Utf8PathBuf::from(&source.path));
            }
            for call in &spec.calls {
                ensure!(
                    valid_path(&call.path, &["py", "js"])
                        && call.function.split('.').all(|s| valid_name(s, true)),
                    "linters.identifiers.{name}: expected a project-relative .py or .js file and dotted or bare API name"
                );
                sources.insert(Utf8PathBuf::from(&call.path));
            }
        }
        Ok(Self { sources })
    }
}

impl Linter for IdentifierLinter {
    fn name(&self) -> &'static str {
        NAME
    }

    fn rules(&self) -> Vec<RuleMetadata> {
        [
            (
                UNKNOWN,
                "Unknown identifier",
                "Check the spelling of a literal reference or add its missing declaration.",
                Confidence::Medium,
            ),
            (
                INCOMPLETE,
                "Incomplete identifier check",
                "Check the configured paths, fields and catalog uniqueness.",
                Confidence::High,
            ),
        ]
        .into_iter()
        .map(|(id, name, description, confidence)| RuleMetadata {
            id: id.into(),
            name: name.into(),
            description: description.into(),
            confidence,
            linter: NAME.into(),
            default_severity: Severity::Warning,
            category: RuleCategory::Correctness,
            fixable: false,
            tags: vec!["cross-file".into()],
            requires: BTreeMap::new(),
            docs_url: None,
        })
        .collect()
    }

    fn is_workspace_manifest(&self, path: &Utf8Path) -> bool {
        self.sources.contains(path)
    }

    fn expects_source(&self, path: &Utf8Path, _: &LintpileConfig) -> bool {
        self.is_workspace_manifest(path)
    }

    fn check_file(&self, _: &FileContext, _: &LintpileConfig) -> Vec<Diagnostic> {
        Vec::new()
    }

    fn check_workspace(&self, ctx: &WorkspaceContext, cfg: &LintpileConfig) -> Vec<Diagnostic> {
        if self.sources.is_empty() {
            return Vec::new();
        }
        let files = ctx
            .files
            .iter()
            .filter(|f| self.is_workspace_manifest(&f.rel_path))
            .map(|f| (f.rel_path.as_path(), f))
            .collect();
        let inputs = Inputs { ctx, cfg, files };
        let mut out = Vec::new();
        for (name, spec) in &cfg.linters.identifiers {
            inputs.check(name, spec, &mut out);
        }
        out
    }
}

struct Inputs<'a> {
    ctx: &'a WorkspaceContext,
    cfg: &'a LintpileConfig,
    files: BTreeMap<&'a Utf8Path, &'a WorkspaceFileSummary>,
}

impl Inputs<'_> {
    fn extract(
        &self,
        source: &str,
        parse: impl FnOnce(&str) -> Option<extract::Values>,
    ) -> Option<Vec<(String, Location)>> {
        let path = Utf8Path::new(source);
        let text = self.ctx.read_text(self.files.get(path)?, self.cfg)?;
        // Parsers yield fields in source order. Walk each prefix once, even
        // when a minified JSON file puts thousands of IDs on a single line.
        let mut cursor = 0;
        let mut pos = LineCol { line: 1, column: 1 };
        let mut values = Vec::new();
        for (id, span) in parse(&text)? {
            for ch in text.get(cursor..span.start)?.chars() {
                if ch == '\n' {
                    pos.line += 1;
                    pos.column = 1;
                } else {
                    pos.column += 1;
                }
            }
            cursor = span.start;
            values.push((id, Location::file(path).with_span(span, Some(pos))));
        }
        Some(values)
    }

    fn check(&self, name: &str, spec: &IdentifierConfig, out: &mut Vec<Diagnostic>) {
        let catalog = &spec.catalog;
        let inputs = spec
            .references
            .iter()
            .map(|s| s.path.as_str())
            .chain(spec.calls.iter().map(|s| s.path.as_str()));
        // The engine may pass an unrelated path selection without graph context.
        if !self.files.contains_key(Utf8Path::new(&catalog.path))
            && !inputs
                .clone()
                .any(|p| self.files.contains_key(Utf8Path::new(p)))
        {
            return;
        }
        let mut writes = BTreeMap::new();
        // rule-source: identifiers/incomplete validate
        let definitions = self.extract(&catalog.path, |text| extract::data(text, catalog));
        if !definitions.is_some_and(|rows| {
            rows.into_iter()
                .all(|(id, loc)| !id.is_empty() && writes.insert(id, loc).is_none())
        }) {
            let mut issue = Diagnostic::new(
                INCOMPLETE, NAME, Severity::Warning,
                format!("Cannot check `{name}`: verify catalog field {:?}, source availability and unique nonempty IDs", catalog.field),
                Location::file(&catalog.path),
            );
            for path in inputs {
                issue = issue.with_related(Location::file(path), "Dependent reference source");
            }
            out.push(issue);
            return;
        }
        let mut reads = BTreeMap::<String, Vec<Location>>::new();
        let data = spec.references.iter().map(|s| {
            (
                &s.path,
                self.extract(&s.path, |text| extract::data(text, s)),
            )
        });
        let calls = spec.calls.iter().map(|s| {
            (
                &s.path,
                self.extract(&s.path, |text| {
                    extract::calls(text, Utf8Path::new(&s.path), &s.function)
                }),
            )
        });
        for (path, result) in data.chain(calls) {
            if let Some(rows) = result {
                for (id, loc) in rows {
                    reads.entry(id).or_default().push(loc);
                }
            } else {
                out.push(
                    Diagnostic::new(
                        INCOMPLETE,
                        NAME,
                        Severity::Warning,
                        format!("Cannot check `{name}` references: verify the source and selector"),
                        Location::file(path),
                    )
                    .with_related(Location::file(&catalog.path), "Declared catalog"),
                );
            }
        }
        // rule-source: identifiers/unknown lookup
        let external: BTreeSet<_> = spec.external_ids.iter().collect();
        reads.retain(|id, _| !writes.contains_key(id) && !external.contains(id));
        if reads.is_empty() {
            return;
        }
        let suggestions = candidates(&reads, &writes);
        for (id, locations) in &reads {
            let nearby = suggestions
                .get(id.as_str())
                .filter(|s| s.len() == 1)
                .and_then(BTreeSet::first);
            let mut message = format!("Unknown identifier {id:?} in `{name}`");
            let (source, label) = if let Some(key) = nearby {
                message = format!("{message}. Did you mean {key:?}?");
                (writes[*key].clone(), "Similar declaration")
            } else {
                (Location::file(&catalog.path), "Declared catalog")
            };
            for loc in locations {
                out.push(
                    Diagnostic::new(UNKNOWN, NAME, Severity::Warning, &message, loc.clone())
                        .with_confidence(Confidence::Medium)
                        .with_related(source.clone(), label),
                );
            }
        }
    }
}
