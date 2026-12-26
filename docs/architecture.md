# Architecture

The [project principles](principles.md) guide design and review. This page describes how the current implementation works.

The umbrella CLI selects packs at compile time. A standalone binary supplies one pack to the same application runner. The runner owns argument parsing, configuration, policy and exit status.

See [studio extensions](studio-extensions.md) for tested customization paths and proposed provider and reporter interfaces.

For proposed cross-pack analysis, see the [shared analysis decision](decisions.md#evidence-for-widening-the-interface) and [experiments](research/static-analysis.md). The diagram shows the current crate boundaries. Packs read through their contexts and the engine owns scheduling and cache persistence.

```mermaid
flowchart TD
    CLI["Umbrella or standalone binary"] --> App["lintpile-app"]
    App --> Engine["lintpile-engine"]
    App --> Output["lintpile-output"]
    Engine --> VCS["lintpile-vcs"]
    Engine --> Telemetry["lintpile-telemetry"]
    Engine --> Contract["lintpile-core contracts"]
    Packs["files · smells · arch · unreal"] -->|implement Linter| Contract
    CLI -->|register packs| Packs
```

Group checks by subject, not implementation language. [Smells](../crates/lintpile-smells/src) owns cross-language patterns, clone detection and structural checks. [Unreal C++](../crates/lintpile-unreal/src/cpp) owns its Rust checks and its adjacent patterns and fixtures. The patterns form a dependency-free Cargo package so the standalone smells binary can embed them without linking native Unreal analysis. Repository-only policy stays in the CLI.

The Cargo package is now `lintpile-smells`. The `yaml` CLI feature, linter key and `[linters.yaml]` settings still select the same checks and project overrides. Built-in origin names are logical pack paths, not checkout paths. `smells/unreal-unimplemented-macro` now originates in `unreal/unimplemented.yaml` and requires an Unreal target. Its category is `smell` and its tags include `unreal`: a single finding can belong to both groups. The category and tags describe the check; `requires` determines where it runs.

## Execution

The [product requirements](requirements-review.md) govern coverage, reproducibility, offline operation, data handling and target-specific evidence. A policy pass alone cannot establish completeness. Each linter can declare expected source paths through `Linter::expects_source` so skipped text reads are visible independently of diagnostics.

Lintpile must support workspaces containing at least one million files. With a current snapshot and a complete change list, routine checks should scale with the change and affected dependencies. The [scale acceptance tests](large-workspaces.md#million-file-acceptance-tests) define what must be demonstrated. This remains an unverified requirement.

See [scoped input identity](vcs-inputs.md) for Git index semantics and proposed Perforce changelist support.

1. Load the nearest configuration or explicit override. Resolve parent tables in order and overlay the child. Arrays replace prior values. Reject cycles and unknown configuration fields.
2. Compile embedded YAML, then apply local overrides. Select explicit paths, a VCS scope or the whole root. For [Git staged checks](vcs-inputs.md#git), resolve project policy, rules and graph inputs from the proposed snapshot by default. Explicit configuration can select working-tree policy. Analysis and rendering share temporary copies of selected blobs. Reject unmerged entries and unsupported selected modes.
3. Analyze files in parallel using a [file context](../crates/lintpile-core/src/rule.rs). File caching includes configuration, enabled linter keys, [executable bytes](incremental-analysis.md#native-analysis-identity), source content and selected filesystem metadata. Relative cache directories resolve from the project root. Exclude the current cache file from analysis. A scoped run keeps unrelated entries. Staged checks and fixes bypass the cache.
4. Apply per-file suppression and severity rules. Checks and fix passes share the same comment parser. Workspace linters receive summaries and a read-only filesystem. When the selection includes a module manifest, the architecture pack also reads unchanged manifests allowed by workspace filters. Keep findings with a selected primary or related path and workspace-wide coupling findings. Context files stay outside file counts, cache updates and fixes. The [identifier checker](customizing-lintpile.md#closed-identifier-catalogs) uses this same manifest mechanism for configured catalogs and consumers. Other workspace checks use only the selection.
5. Filter baseline occurrences, order diagnostics, then render human, agent, JSON, GitHub or SARIF output. Severity, confidence, category and shadow mode determine the check exit status.

## Source paths are not host paths

`files/no-absolute-paths` checks text, not the host filesystem. Its [scanner](../crates/lintpile-files/src/absolute_paths/scan.rs) keeps byte offsets in the original UTF-8 source. Use [typed-path](https://github.com/chipsenkbeil/typed-path/tree/93554f5a6a79a5d98c446fff724967f83cd72b91) for Windows components on every host. Do not canonicalize, rewrite separators globally or discard verbatim prefixes. `camino` still represents the workspace files containing those strings.

The Windows policy requires a disk or verbatim disk prefix, a root, and either a user directory or a Program Files component. UNC shares, device namespaces, drive-relative paths and URI tokens are not evidence of that dependency. Quoted paths can include spaces. This is a text heuristic, not a language-specific string decoder or shell parser: doubled separators and escaped verbatim prefixes are supported, but concatenation, arbitrary escapes and argument boundaries can be ambiguous. Keep the source spelling in diagnostics and check nearby non-path examples when changing the scanner.

## Autofix previews and writes

Both modes run the same suppression, baseline, edit selection and syntax checks on every pass. A malformed group fails the file. If two valid groups overlap, the later group waits for reanalysis. Only a fixed point qualifies for a patch or a write. The engine compares the original bytes with the final bytes for previews. Intermediate versions stay out of the report.

The CLI uses `Engine::run_with_fix_report` to retain successful files and structured refusals together. `Engine::run` turns refusals into errors for existing callers. Previews skip checkout and replacement, so a successful preview cannot guarantee write permission. For writes, the engine syncs a temporary file beside the target, asks the VCS to prepare the target, copies permissions and checks the source fingerprint again before replacement. A concurrent change between the last check and the rename can still race with the write.

## Project discovery

The configuration directory is the project root. Without configuration use the current directory. Run `lintpile context` there to audit the decision. Host OS and architecture describe the running binary. A Windows host can still target Linux. Host detection never changes checkout line endings or narrows target platforms.

- VCS selection follows CLI override, workspace setting, then the closest marker walking upward. At equal depth Lore wins over Git, then Perforce. Git worktree files count. Perforce accepts a [P4CONFIG filename](https://help.perforce.com/helix-core/server-apps/cmdref/current/Content/CmdRef/P4CONFIG.html), `.p4config` or `p4config.txt`. A nonempty `P4CLIENT` is the last fallback before filesystem mode. Discovery works offline.
- A single root [Unreal descriptor](https://dev.epicgames.com/documentation/unreal-engine/API/Runtime/Projects/FProjectDescriptor) supplies a numeric engine association and top-level target platforms. An empty association permits the source engine's `Engine/Build/Build.version` up to a Git or conventional Perforce root. Plugin allowlists do not define the game's platform list. An empty list means no explicit project list. Multiple descriptors, custom associations and unreadable files produce context warnings.
- Unity rule gates compare the numeric release for both `m_EditorVersion` in `ProjectSettings/ProjectVersion.txt` and explicit `[targets]` values. Use one to three decimal components or a full editor version such as `2022.3.5f1`. A channel (`a`, `b`, `f` or `p`) must follow the patch number and have a decimal revision. Unsupported versions do not activate Unity-gated rules. An explicit value still takes precedence over detection.
- Godot uses the first numeric feature in the standard `project.godot` feature array. This describes the project's compatibility declaration. Format version alone is insufficient.
- Descriptor reads are limited to 1 MiB each. Only missing targets are inferred. Explicit keys win case-insensitively. Set `detect_targets = false` under `[workspace]` to rely on configured targets. Corpus scans infer each target separately while retaining repository policy. Staged checks use working-tree project settings, like the rest of the policy.

## Boundaries

See [architecture checks for game projects](architecture-checks.md) for measured limitations, proposed policies and release evidence.

[Core](../crates/lintpile-core/src/lib.rs) has no Lintpile dependencies. Native pack code reads only the supplied contexts. The [YAML source adapter](../crates/lintpile-smells/src/rule_sources.rs) reads rule definitions at construction. It is the only smells source exempt from the repository’s `std::fs` path check. The [engine](../crates/lintpile-engine/src/lib.rs) owns file writes. An optional standalone binary may depend on the app. Check new edges in [workspace policy](../lintpile.toml) and inspect optional, renamed and target-specific dependencies manually.

The [workspace policy](../lintpile.toml) forbids direct dependencies among the four native rule packs. The existing `lintpile-smells` dependency on the `lintpile-unreal-patterns` data package supplies YAML rules, not a shared utility layer. Don't extend this exception to share analysis. A helper used by several YAML rules can stay private to their runner. If another pack needs it, extract the common operation without pulling in rule registration or optional parsers for unrelated packs.

Fixes are validated per file. See [quality standards](quality-standards.md) for the write contract and [decisions](decisions.md) for design rationale.

## Capability inventory

Use this lookup before designing infrastructure for a [new failure mode](failure-catalog.md). An existing implementation can be an example without being a public API. Keep pack-specific code in its owner.

| Need | Start here | Reuse boundary and check |
| --- | --- | --- |
| File bytes, metadata, text or diagnostic coordinates | [`FileContext`, `line_col`, `snippet`](../crates/lintpile-core/src/rule.rs) | Use file-relative byte spans. Test multibyte prefixes and unavailable text rather than assuming UTF-8 |
| Scope and source eligibility | [`PathFilter` and `ReadOnlyFs`](../crates/lintpile-core/src/fs.rs), `Linter::expects_source` | Tell the engine when missing text matters. Test an oversized candidate and a metadata-only asset |
| Declarative source pattern | [Smells loader and evaluator](../crates/lintpile-smells/src/lib.rs), [pattern packs](rule-authoring.md) | After target, path and trigger filtering, multiple YAML rules share a depth-first walk. [`run_yaml_rules`](../crates/lintpile-smells/src/scan.rs) indexes rules by syntax kind, not nodes by file. Preserve rule order and compare against independent `find_all` walks in `test-rules` |
| Native structural walk or duplication | [Structural checks](../crates/lintpile-smells/src/structural.rs), [clone matching](../crates/lintpile-smells/src/clones.rs) | Inspect existing traversals before adding another parse. Test deep trees, generated code and scope changes |
| Cross-file lookup | `Linter::check_workspace`, `WorkspaceContext.files`, `WorkspaceContext.fs` and [`MemoryReadOnlyFs`](../crates/lintpile-core/src/fs.rs) | Read the supplied snapshot, not disk. Include an unchanged neighbor and a conflicting working copy in tests |
| Dependency graphs | [`is_workspace_manifest` and architecture extraction](../crates/lintpile-arch/src/lib.rs), [C# module declarations](../crates/lintpile-arch/src/build_cs.rs) | Reuse the approach, not an assumed shared graph. Verify edge direction and unresolved names before cycle detection |
| Engine formats | [INI](../crates/lintpile-unreal/src/ini.rs), [BuildGraph](../crates/lintpile-unreal/src/buildgraph.rs), [package reader](../crates/lintpile-unreal/src/uasset.rs) | Extend the owning reader. Keep version, activation and partial-read limits visible |
| Rule identity, confidence and suggestions | [`RuleMetadata` and `Linter`](../crates/lintpile-core/src/rule.rs), [diagnostics](../crates/lintpile-core/src/diagnostic.rs) | Keep stable IDs. Distinguish a human hint from an executable edit. Verify report and suppression behavior |
| Caching and comparable scans | `Linter::cache_key`, [cache](../crates/lintpile-engine/src/cache.rs), [provenance](../crates/lintpile-engine/src/provenance.rs) | Do not persist new analysis state in a pack. Change policy and dependency bytes independently and compare with an uncached scan |
| Edits and file replacement | [`accepts_rewrite` contract](../crates/lintpile-core/src/rule.rs), [planning](../crates/lintpile-engine/src/autofix.rs), [writes](../crates/lintpile-engine/src/fix_files.rs) | Emit edits only. The engine handles grouping, convergence and replacement. Test [fix safety](quality-standards.md#autofix-techniques) |
| Rule and fixture review | [Audit](../crates/lintpile-smells/src/audit.rs), [fixture runner](../crates/lintpile-engine/src/rule_tests.rs) | Inline fixtures exercise file rules. Use workspace tests for joins and CLI tests for selection or writes |

If the needed fact is absent, demonstrate it with a small pack-local experiment. A second independent consumer and compatible identity, freshness and coverage requirements are reasons to [revisit the shared interface](decisions.md#evidence-for-widening-the-interface), not reasons to couple two rule crates directly.

### Compose and test a local fact

A helper can earn its place with one rule if it makes a tricky question easy to test. Keep it private to its pack. Return evidence from the supplied input, not a severity or a decision to report. For example:

| Question | Combine these pieces | Counterexample |
| --- | --- | --- |
| Which operands does this guard compare? | [Dispatch](../crates/lintpile-smells/src/structural/dispatch.rs): `unwrapped` → `binary` → `collect` | `a == b == c` isn't a single binary comparison. Four alternatives in one guard aren't four branches. |
| What did this script pass to a configured API? | [Literal IDs](../crates/lintpile-smells/src/literal_ids.rs): `matches_api` on the callee → `first_argument` on the call | `press(key, 'jump')` supplies no plain first string. Never search later arguments for one. |
| Where is the mutation inside an Unreal assertion? | [C++ checks](../crates/lintpile-unreal/src/cpp/mod.rs): `argument` → `mutation` → `assertion` diagnostic | Constructing a lambda can evaluate its captures without executing its body. Don't walk every descendant. |
| Which names could explain a typo? | [CLI suggestions](../crates/lintpile-app/src/suggestion.rs) use `strsim` for Damerau–Levenshtein distance. [Game ID candidates](../crates/lintpile-smells/src/literal_ids.rs) probe bounded letter edits in both directions and keep ties. See the [text library review](text-library-review.md). | A near match isn't an identity. Don't silently resolve `chapter_01` to `chapter_02` or select the first of two equally plausible keys. |
| How can a project rule reuse Tick scope? | Pass a local callee matcher to the [embedded C++ utility](customizing-lintpile.md#reuse-unreal-tick-call-matching), as the [loader rule](../crates/lintpile-unreal/src/cpp/patterns/unreal-cpp.yaml) does. | `Other::StaticLoadObject` isn't a global call. The shared matcher handles qualification and scope, not symbol resolution. |

For the script example, test the helper on a parsed call before testing a rule. In `press('jump')`, the token occupies bytes `[6, 12)` and its content `[7, 11)`. `press()` returns `Absent`; an expression or escaped string returns `Other`. The [unit test](../crates/lintpile-smells/src/literal_ids.rs) checks both ranges after comments, multibyte text and CRLF in Python and JavaScript.

Then verify the consumers independently. [Identifier references](../crates/lintpile-cli/tests/regression/identifiers.rs) highlight the quoted token in a top-level call. [State keys](../crates/lintpile-cli/tests/regression/state_keys.rs) highlight just the content and abstain from inferring a missing writer if a configured writer uses a dynamic key. Neither scope nor completeness belongs in the argument helper.

## Source import boundaries

`[[linters.arch.forbidden_imports]]` defaults to `mode = "literal"`: the
first substring per pattern on each non-comment line, including strings and
longer names. Use `mode = "rust-path"` for Rust API boundaries (see
`lintpile.toml`). Use `::`-separated components such as `std::fs`, without
spaces or wildcards. The mode only applies to `.rs` files under the configured
`files` and `exclude` globs. It matches written prefixes of imports, types and
qualified references, not `std::fsExtra` or `other::std::fs`. In
`use std::{fs, io}` the span is `fs`; `use std::fs::{read, write}` has one
shared forbidden prefix. Independent references on a line report separately.

Unlike compiler-based Clippy disallowed method/type checks, this policy runs
before compilation and can flag the import itself. It does not resolve renamed
crates, local shadowing or aliases at use sites, expand macros or evaluate
`cfg`. A match is evidence about spelling, not a resolved dependency edge.
