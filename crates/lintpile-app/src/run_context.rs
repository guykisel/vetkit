//! Resolve the provider, project policy and linter inputs for one check or fix.
use super::{context, load_config_and_root, RuleOptions, SharedScopeArgs};
use anyhow::{bail, Result};
use camino::{Utf8Path, Utf8PathBuf};
use lintpile_core::{Linter, LintpileConfig, VcsSetting};
use lintpile_engine::Engine;
use lintpile_vcs::{detect_provider, ChangeScope};

fn proposed_policy(
    input: &lintpile_vcs::Submission,
    provider_root: &Utf8Path,
    project: &Utf8Path,
    cfg: &LintpileConfig,
) -> Result<lintpile_vcs::Snapshot> {
    let prefix = project.strip_prefix(provider_root)?;
    let yaml = &cfg.linters.yaml;
    for path in yaml.rule_dirs.iter().chain(cfg.workspace.baseline.iter()) {
        if path.is_absolute()
            || path
                .components()
                .any(|c| c == camino::Utf8Component::ParentDir)
        {
            bail!(
                "policy path {path} outside proposed project, select external policy with --config"
            );
        }
    }
    let selected = input
        .inventory()
        .filter_map(|p| p.strip_prefix(prefix).ok())
        .filter(|p| {
            cfg.workspace.baseline.as_deref() == Some(*p)
                || (yaml.enabled
                    && yaml.rule_dirs.iter().any(|dir| p.starts_with(dir))
                    && p.extension().is_some_and(|ext| {
                        ext.eq_ignore_ascii_case("yaml") || ext.eq_ignore_ascii_case("yml")
                    }))
                || (cfg.workspace.detect_targets && context::is_input(p))
        });
    input.extract(project, selected)
}

pub(super) struct RunContext {
    pub(super) policy: Option<lintpile_vcs::Snapshot>,
    pub(super) cfg: LintpileConfig,
    pub(super) root: Utf8PathBuf,
    pub(super) vcs: Box<dyn lintpile_vcs::VcsProvider>,
    pub(super) engine: Engine,
    pub(super) submission: Option<std::sync::Arc<lintpile_vcs::Submission>>,
}

pub(super) fn prepare_run_context<F>(
    cwd: &Utf8Path,
    options: &RuleOptions,
    scope: &SharedScopeArgs,
    build_linters: &F,
) -> Result<RunContext>
where
    F: Fn(&Utf8Path, &LintpileConfig) -> Result<Vec<Box<dyn Linter>>>,
{
    // An explicit config is an intentional external policy. Otherwise discover
    // policy and file membership from a single immutable proposed inventory.
    if scope.staged && options.config.is_none() {
        let vcs = detect_provider(cwd, scope.vcs.map_or(VcsSetting::Auto, Into::into))?;
        if vcs.staged_source() == lintpile_vcs::StagedSource::Exact {
            let input = vcs.submission()?;
            for dir in cwd.strip_prefix(vcs.root())?.ancestors() {
                let path = dir.join(LintpileConfig::FILE_NAME);
                if input.contains(&path) {
                    break;
                }
                if !input.changes().contains_key(&path) && vcs.root().join(&path).is_file() {
                    bail!(
                        "untracked policy {path}: stage it or select it explicitly with --config"
                    );
                }
            }
            let (mut cfg, root) = input.config(cwd)?;
            if scope.vcs.is_none()
                && !matches!(cfg.workspace.vcs, VcsSetting::Auto)
                && cfg.workspace.vcs != vcs.kind()
            {
                bail!("proposed configuration selects another VCS, specify --vcs explicitly");
            }
            let policy = proposed_policy(&input, vcs.root(), &root, &cfg)?;
            options.apply(cwd, &mut cfg)?;
            context::apply(&policy.root, &mut cfg);
            let engine = Engine::new(build_linters(&policy.root, &cfg)?);
            return Ok(RunContext {
                policy: Some(policy),
                cfg,
                root,
                vcs,
                engine,
                submission: Some(std::sync::Arc::new(input)),
            });
        }
    }
    let (cfg, root) = load_config_and_root(cwd, options)?;
    let vcs_setting = scope.vcs.map_or(cfg.workspace.vcs, Into::into);
    let vcs = detect_provider(&root, vcs_setting)?;
    let engine = Engine::new(build_linters(&root, &cfg)?);
    Ok(RunContext {
        policy: None,
        cfg,
        root,
        vcs,
        engine,
        submission: None,
    })
}

impl SharedScopeArgs {
    pub(super) fn change_scope(&self, changelist: Option<String>) -> Option<ChangeScope> {
        if let Some(cl) = changelist {
            Some(ChangeScope::PendingChangelist(cl))
        } else if self.changed {
            Some(ChangeScope::WorkingTree)
        } else if self.staged {
            Some(ChangeScope::Staged)
        } else {
            self.since.clone().map(ChangeScope::SinceRef)
        }
    }
}
