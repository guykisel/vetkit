use std::process::ExitCode;

use lintpile_app::{run_app, AppSpec};
use lintpile_core::Linter;

fn main() -> ExitCode {
    run_app(
        AppSpec {
            name: "lintpile",
            about: "Agent-first, vendoring-friendly static analysis & linting framework",
            version: env!("CARGO_PKG_VERSION"),
        },
        |root, cfg| {
            let mut linters: Vec<Box<dyn Linter>> = Vec::new();
            #[cfg(feature = "files")]
            {
                let files = lintpile_files::FilesLinter::new();
                #[cfg(feature = "yaml")]
                let files = files.with_path_examples(
                    "files:ast-path-examples-v2",
                    lintpile_smells::path_example_spans,
                );
                linters.push(Box::new(files));
            }

            #[cfg(feature = "arch")]
            linters.push(Box::new(lintpile_arch::ArchLinter::new()));

            #[cfg(feature = "unreal")]
            linters.push(Box::new(lintpile_unreal::UnrealLinter::new()));

            #[cfg(feature = "yaml")]
            linters.extend(lintpile_smells::configured_linters(root, cfg)?);

            #[cfg(not(feature = "yaml"))]
            if !cfg.linters.identifiers.is_empty() {
                return Err(std::io::Error::other(
                    "linters.identifiers requires a build with the YAML linter enabled",
                )
                .into());
            }
            let _ = (root, cfg);
            Ok(linters)
        },
    )
}
