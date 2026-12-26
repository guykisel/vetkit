//! Disk access for configured rule definitions at construction only.
//! Analysis reads project inputs through the supplied snapshot instead.
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use camino::Utf8Path;
use lintpile_core::collect_files_recursive;
use tracing::debug;

pub(super) fn paths(abs_dir: &Utf8Path, dir: &Utf8Path, required: bool) -> Result<Vec<PathBuf>> {
    anyhow::ensure!(
        !required || abs_dir.is_dir(),
        "missing required YAML rule directory '{dir}'"
    );
    if !required && !abs_dir.exists() {
        debug!(dir = %abs_dir, "YAML rule directory does not exist; skipping");
        return Ok(Vec::new());
    }
    let mut yaml_files = Vec::new();
    let is_yaml = |path: &Path| {
        path.extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("yaml") || ext.eq_ignore_ascii_case("yml"))
    };
    if abs_dir.is_file() {
        anyhow::ensure!(
            is_yaml(abs_dir.as_std_path()),
            "expected YAML file: {abs_dir}"
        );
        yaml_files.push(abs_dir.as_std_path().to_owned());
    } else {
        collect_files_recursive(abs_dir.as_std_path(), &is_yaml, &mut yaml_files)?;
    }
    yaml_files.sort();
    Ok(yaml_files)
}

pub(super) fn read(path: &Path) -> Result<String> {
    std::fs::read_to_string(path)
        .with_context(|| format!("failed to read YAML rule file `{}`", path.display()))
}
