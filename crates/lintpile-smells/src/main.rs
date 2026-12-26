use std::process::ExitCode;

use lintpile_app::{run_app, AppSpec};

fn main() -> ExitCode {
    run_app(
        AppSpec {
            name: "lintpile-smells",
            about: "Standalone cross-language code smell checks (powered by lintpile)",
            version: env!("CARGO_PKG_VERSION"),
        },
        lintpile_smells::configured_linters,
    )
}
