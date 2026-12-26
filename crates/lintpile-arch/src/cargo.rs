//! Resolve dependencies using only the manifests in the selected snapshot.
use super::{BTreeMap, BTreeSet, ModuleDepInfo, Utf8PathBuf, WorkspaceContext};
use camino::{Utf8Component, Utf8Path};
use serde::Deserialize;

type Dependencies = BTreeMap<String, toml::Value>;

#[derive(Deserialize)]
struct Manifest {
    package: Option<Package>,
    workspace: Option<Workspace>,
    #[serde(default)]
    dependencies: Dependencies,
    #[serde(default, rename = "build-dependencies")]
    build_dependencies: Dependencies,
}

#[derive(Deserialize)]
struct Workspace {
    #[serde(default)]
    dependencies: Dependencies,
}

#[derive(Deserialize)]
struct Package {
    name: String,
    workspace: Option<String>,
}

pub(super) fn modules(
    ctx: &WorkspaceContext,
    config: &lintpile_core::LintpileConfig,
) -> BTreeMap<String, ModuleDepInfo> {
    let mut roots = BTreeMap::new();
    let mut members = Vec::new();
    for file in &ctx.files {
        let path = &file.rel_path;
        if path.file_name() != Some("Cargo.toml") {
            continue;
        }
        let Some(text) = ctx.read_text(file, config) else {
            // An unreadable manifest could be a nearer workspace root. Never
            // resolve inherited dependencies through it to an outer workspace.
            roots.insert(
                path,
                Workspace {
                    dependencies: Dependencies::new(),
                },
            );
            continue;
        };
        let Ok(manifest) = toml::from_str::<Manifest>(&text) else {
            continue;
        };
        if let Some(workspace) = manifest.workspace {
            roots.insert(path, workspace);
        }
        if let Some(package) = manifest.package {
            members.push((
                path,
                package,
                manifest
                    .dependencies
                    .into_iter()
                    .chain(manifest.build_dependencies),
            ));
        }
    }
    let mut modules = BTreeMap::new();
    for (path, package, dependencies) in members {
        let root = workspace_path(path, package.workspace.as_deref(), &roots);
        let mut info = ModuleDepInfo {
            manifest_path: path.clone(),
            deps: BTreeSet::new(),
            locations: BTreeMap::new(),
            inherited: BTreeMap::new(),
        };
        for (key, value) in dependencies {
            if value.get("optional").and_then(toml::Value::as_bool) == Some(true) {
                continue;
            }
            let (spec, source) =
                if value.get("workspace").and_then(toml::Value::as_bool) == Some(true) {
                    // An unresolved alias is not evidence of an edge to a namesake crate.
                    let Some(owner) = root else { continue };
                    let Some(entry) = roots[owner].dependencies.get(&key) else {
                        continue;
                    };
                    (entry, Some(owner))
                } else {
                    (&value, None)
                };
            let name = spec
                .get("package")
                .and_then(toml::Value::as_str)
                .map_or(key, str::to_owned);
            if let Some(owner) = source.filter(|p| *p != path) {
                info.inherited.insert(name.clone(), owner.clone());
            }
            info.deps.insert(name);
        }
        modules.insert(package.name, info);
    }
    modules
}

fn workspace_path<'a>(
    path: &Utf8Path,
    explicit: Option<&str>,
    roots: &BTreeMap<&'a Utf8PathBuf, Workspace>,
) -> Option<&'a Utf8PathBuf> {
    let dir = path.parent()?;
    if let Some(relative) = explicit {
        let mut owner = dir.to_owned();
        for part in Utf8Path::new(relative).components() {
            match part {
                Utf8Component::CurDir => (),
                Utf8Component::Normal(name) => owner.push(name),
                Utf8Component::ParentDir if owner.pop() => (),
                _ => return None,
            }
        }
        return roots
            .get_key_value(&owner.join("Cargo.toml"))
            .map(|(&p, _)| p);
    }
    dir.ancestors().find_map(|dir| {
        roots
            .get_key_value(&dir.join("Cargo.toml"))
            .map(|(&p, _)| p)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nearest_workspace_or_explicit_owner_must_be_in_snapshot() {
        let outer = Utf8PathBuf::from("Cargo.toml");
        let inner = Utf8PathBuf::from("sdk/Cargo.toml");
        let roots = [&outer, &inner]
            .map(|path| {
                (
                    path,
                    Workspace {
                        dependencies: Dependencies::new(),
                    },
                )
            })
            .into();
        let member = Utf8Path::new("sdk/game/Cargo.toml");
        assert_eq!(workspace_path(member, None, &roots), Some(&inner));
        assert_eq!(
            workspace_path(member, Some("./../.."), &roots),
            Some(&outer)
        );
        assert_eq!(
            workspace_path(member, Some("../../sdk"), &roots),
            Some(&inner)
        );
        assert_eq!(workspace_path(member, Some("../../.."), &roots), None);
        assert_eq!(workspace_path(member, Some("../absent"), &roots), None);
    }
}
