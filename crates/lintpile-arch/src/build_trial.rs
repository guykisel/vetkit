//! Evidence of a missing build dependency, not a prediction from source spelling.
use lintpile_core::{Confidence, Diagnostic, FileContext, Hint, Location, RuleCategory, Severity};
use serde::Deserialize;

pub(super) const STALE: &str = "arch/stale-build-reuse";
pub(super) const INVALID: &str = "arch/invalid-build-trial";

pub(super) fn applies(path: &camino::Utf8Path) -> bool {
    path.as_str().ends_with(".lintpile-build-trial.json")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Trial {
    version: u32,
    complete: bool,
    factor: Factor,
    decision: Decision,
    seed: Observation,
    warm: Observation,
    clean: Observation,
    repeat: Observation,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Factor {
    Profile,
    Tool,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
enum Decision {
    Hit { seed_key: String, warm_key: String },
    Skipped {},
    Executed {},
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Observation {
    context: String,
    input: String,
    producer: String,
    output: String,
}

// rule-source: arch/invalid-build-trial validate
impl Trial {
    fn validate(&self) -> Result<(), &'static str> {
        let Self {
            version,
            complete,
            seed,
            warm,
            clean,
            repeat,
            decision,
            ..
        } = self;
        if *version != 1 || !complete {
            return Err("require a complete version 1 trial");
        }
        for row in [seed, warm, clean, repeat] {
            if [&row.context, &row.input, &row.producer, &row.output]
                .iter()
                .any(|s| s.trim().is_empty())
            {
                return Err("missing evidence identity");
            }
            if row.context != seed.context {
                return Err("other action inputs changed");
            }
        }
        if seed.input == warm.input || warm.input != clean.input || warm.input != repeat.input {
            return Err("isolate one change and repeat it in both clean builds");
        }
        if clean.output != repeat.output {
            return Err("clean builds disagree");
        }
        let mut runs =
            std::collections::BTreeSet::from([&seed.producer, &clean.producer, &repeat.producer]);
        if runs.len() != 3 {
            return Err("seed and clean builds require independent executions");
        }
        match decision {
            Decision::Executed {} => {
                if !runs.insert(&warm.producer) || warm.output != clean.output {
                    return Err("warm execution is not independent or disagrees with clean builds");
                }
            }
            Decision::Hit { .. } | Decision::Skipped {} => {
                if let Decision::Hit { seed_key, warm_key } = decision {
                    if seed_key.trim().is_empty() || seed_key != warm_key {
                        return Err("cache hit requires matching nonempty keys");
                    }
                }
                if warm.producer != seed.producer || warm.output != seed.output {
                    return Err("reuse does not match the seed producer and bytes");
                }
            }
        }
        Ok(())
    }
}

// rule-source: arch/stale-build-reuse validate
pub(super) fn check(ctx: &FileContext, text: &str) -> Option<Diagnostic> {
    let trial = serde_json::from_str::<Trial>(text)
        .map_err(|_| "expected the build trial JSON contract")
        .and_then(|trial| trial.validate().map(|()| trial));
    let (id, message, hint) = match trial {
        Err(reason) => (
            INVALID,
            format!("Cannot assess build reuse: {reason}."),
            "Regenerate the four observations for one action. See docs/build-cache-trials.md.",
        ),
        Ok(trial) => {
            if trial.warm.output == trial.clean.output {
                return None;
            }
            let source = match trial.decision {
                Decision::Hit { .. } => "Cache hit",
                Decision::Skipped {} => "Skipped action",
                Decision::Executed {} => return None,
            };
            let (change, hint) = match trial.factor {
                Factor::Profile => (
                    "profile change",
                    "Include the effective profile in action inputs and repeat the trial.",
                ),
                Factor::Tool => (
                    "tool change",
                    "Track the resolved executable, not just its path or version, and repeat the trial.",
                ),
            };
            (
                STALE,
                format!("{source} kept the old output after a {change}. Two clean builds agree on different bytes."),
                hint,
            )
        }
    };
    Some(
        Diagnostic::new(
            id,
            super::LINTER_NAME,
            Severity::Error,
            message,
            Location::file(ctx.rel_path.clone()),
        )
        .with_category(RuleCategory::Architecture)
        .with_confidence(Confidence::High)
        .with_hint(Hint::new(hint)),
    )
}
