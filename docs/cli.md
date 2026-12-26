# Lintpile CLI guide

See the [quick start](../README.md#quick-start) for a working example and build instructions.

## Capabilities and limits

| Pack | Available today | Limits |
|---|---|---|
| files | Encoding, line endings, whitespace, merge markers, suspicious Unicode, path and metadata checks | Trailing-space edits require explicit unsafe opt-in. Review changes to data files. |
| yaml | Embedded structural rules, local overrides, complexity and clone heuristics | Debugger findings are diagnostic only. Custom rules control their own applicability. |
| arch | Cargo, Unity assembly, Unreal module and plugin boundaries, cycles and metrics | When you select a module manifest, Lintpile also reads unchanged manifests allowed by workspace filters. Optional and renamed dependency handling is incomplete. |
| unreal | INI, BuildGraph, reflected C++ and package-header analysis | Experimental. Header references and raw XML dependencies need engine validation. Native heuristics may run on generic files. |

All four packs are enabled in the default build. See [architecture](architecture.md) and [distribution](vendoring-and-distribution.md) for standalone or reduced builds.

## Running checks

Run `lintpile context` in the project root to see the host OS and architecture, selected VCS, engine evidence and effective targets as JSON. Explicit targets win. Set `workspace.detect_targets = false` to disable engine discovery, or set `workspace.vcs` independently. See [project discovery](architecture.md#project-discovery) and the [source samples](benchmarking.md#source-samples).

For source-only checks of a built package, select the source roots (`lintpile check src plugins`) or add the known output directory to `workspace.exclude` in `lintpile.toml`. An explicit list replaces the defaults, so keep the other exclusions you need:

```toml
[workspace]
exclude = [".git/**", "target/**", "node_modules/**", "dist/**"]
```

Omit `dist/**` when auditing shipped artifacts. The directory name alone does not prove its contents are generated.

### Asset names in normalized packages

If your packaging or extraction step normalizes names to Unicode NFC, set `check_nfc_collisions = true` under `[linters.files]` (off by default). `files/cross-platform-path` then reports selected paths that would become identical, such as `Café.png` and the same name spelled with `e` followed by U+0301. This does not fold case or remove accents. With `check_case_collisions` also enabled, each already-reported case group contributes one representative. Nothing is renamed. Run a full scan before packaging: a scoped scan cannot see an unselected partner.

### Absolute paths in examples

`files/no-absolute-paths` reports hints instead of errors in Markdown, `*.test.*` and `*.spec.*` files (one final extension), and directories matching `docs`, `test`, `tests`, `*.Tests`, `fixtures`, `__tests__` or `__fixtures__` (case insensitive). The umbrella build with the `yaml` feature also reports paths in parsed comments, Rust `#[cfg(test)]` modules and Rust `#[test]` functions as hints. It does not evaluate arbitrary conditional expressions. If a line has both an example and a live path, the live path wins. Without a grammar (including the standalone files binary), comment-like text gets no special treatment. Tests can still depend on local paths. To enforce the rule everywhere, set `"files/no-absolute-paths" = "error"` under `[rules]`.

The same parser-enabled build treats JSON `description` strings as examples at recognized schema roots and along nested `properties` objects. Roots are documents declaring a supported JSON Schema dialect (draft-07, 2019-09 or 2020-12) and named entries’ object `inputSchema` with `properties` in a `tools` array. This is a narrow syntax check, not schema validation. It does not follow references or relax `default`, ordinary settings or malformed JSON.

### Rules and command examples

Load [extra YAML rules](rule-authoring.md#loading-extra-rules) with `lintpile check --rule-dir team-rules --rule custom.yaml`. Set `LINTPILE_RULE_DIRS` for shared directories or `LINTPILE_CONFIG` to select a project configuration.

From a checkout run `mise exec -- cargo run --locked -q -p lintpile-cli -- check --no-cache --format agent`. With the built executable on PATH use the shorter form.

```powershell
lintpile rules --format json
lintpile explain smells/rust-dbg-macro --format json
lintpile check --changed
lintpile check --staged
lintpile check --since main
lintpile check --no-cache --format sarif --output results.sarif
lintpile check --write-baseline .lintpile-baseline.json
lintpile check --baseline .lintpile-baseline.json
lintpile fix --dry-run
lintpile fix --diff
lintpile fix --dry-run --format agent
```

`explain` and `corpus --only` require exact, case-sensitive names. For an unknown name, the CLI may show a related registered rule or manifest target on stderr. A related name can mean something different (for example, a rule for another language). The command still exits with code 2 and never runs the suggested alternative.

### Scan scope and policy

When you select a module manifest, architecture checks include unchanged manifests and report cycles and boundaries involving the selection. Git staged checks use index blobs for both sets of files and [staged project policy](vcs-inputs.md#git). Use `--config` to select external policy explicitly. Staged writes and mixed VCS and explicit path scopes are refused. Keep a full scan in CI for other workspace checks. Perforce changed and staged checks read opened workspace files. To check one pending change, run `lintpile check --changelist 123` or `lintpile check --changelist default`. Both read [current local bytes](vcs-inputs.md#perforce), not shelves. Perforce `--since N` selects paths submitted after changelist N and checks their local contents. See the [local P4 smoke test and limits](large-workspaces.md#repeatable-local-p4-test). Lore still needs live integration testing.

For file diagnostics, put `lintpile-ignore[rule/id]` in a comment on the same line. Use `lintpile-ignore-next-line[rule/id]` or `lintpile-ignore-file[rule/id]` for wider scope. The default CLI recognizes comments through the language parser. Without a grammar, put the directive immediately after a leading `//`, `#`, `--` or `;` comment prefix at the top of the file.

Commands that load a rule catalog warn on stderr when a `[rules]` override has no registered rule. For example, `"files/no-bmo" = "error"` does not change `files/no-bom`. Check the spelling and loaded packs: a shared config may name rules missing from a smaller build. An exact `"off"` override for a registered rule is valid. Use `lintpile check --strict-rule-ids` in CI (or `lintpile rules --strict-rule-ids` without scanning) to reject unknown IDs with exit code 2. Suggestions never change the configuration.

`check` exits 0 when policy permits, 1 for blocking findings and 2 for execution errors. An advisory finding can have error severity. See the [workspace configuration](../lintpile.toml) and [generated schema](../schemas/lintpile.config.schema.json). Unknown configuration fields fail loading. Version 3 baselines track duplicate occurrences and scan provenance. Versions 1 and 2 still work for enforcement and read-only comparisons. [Reducing allowances](ratcheting.md) requires comparable full scans.

## Previewing and applying fixes

`fix --dry-run` counts prospective edits. `fix --diff` implies a dry run and prints a unified patch on stdout, with notices on stderr. Review the patch before running `fix` on the same paths. Unsafe edits require `--unsafe-fixes` for both preview and application.

**File hygiene edits require explicit opt-in.** Adding a final newline, normalizing line endings, removing a BOM or trimming whitespace can change embedded data, even in source files. Preview with `lintpile fix --diff --unsafe-fixes <path>`. The flag enables every unsafe fix on the selected paths. Check the whole patch and any consumers that depend on exact bytes before applying it.

`fix --dry-run --format agent` returns `lintpile.fix.v1` JSON with validated per-file diffs, edit and pass counts, and notices. **`fix --format agent` alone writes files.** Each notice identifies the file, action, reason and, when available, the pass and rule IDs. A skipped unsafe fix or deferred overlap is advisory. A refused file produces no patch and exits the command with status 2. Previews continue through other files. Writes stop at the first refusal and keep earlier successful replacements.

## Source coverage and CI

With YAML rules enabled, oversized extensionless files count as incomplete because the skipped bytes could contain a supported interpreter shebang. This conservative check can include extensionless data files.

Use `lintpile check --require-source --format agent` to block when an enabled pack expects source text but the file exceeds `workspace.max_text_read_bytes`, is classified as binary or cannot be decoded as UTF-8. Without the flag, the gap is reported and ordinary finding policy determines the exit code. Shadow mode reports the gap and permits the check. Baseline creation refuses any of these gaps with exit 2, including in shadow mode.

Agent output uses `lintpile.agent.v2`. Consumers of v1 should accept the new `summary.status` value `incomplete`, check `summary.enforcement` for `pass`, `block` or `shadow`, and continue processing `findings` even when incomplete. The new `summary.source_coverage` reports `max_text_read_bytes` and mutually exclusive file counts: `over_limit`, `binary` and `invalid_utf8`. `over_limit` includes unchanged graph inputs that the active check needs, counted once per path. For example, selecting `A.asmdef` can report one file scanned but incomplete coverage because `B.asmdef` exceeds the limit. Binary and encoding counts cover selected inputs only. Older v2 reports lack the last two counters. Coverage does not establish that every file parsed successfully. JSON carries coverage and enforcement under `metrics`, SARIF under `runs[0].properties`. Human and GitHub output warn about the gap.

The check covers the text size limit for source paths recognized by enabled packs. Metadata-only assets do not count as missed source. This flag cannot verify missing dependencies, unsupported syntax or the completeness of a partial checkout. See [product requirements](requirements-review.md).

## Migrating an existing checkout or integration

- Point the Git remote at `https://github.com/guykisel/lintpile.git`. Use `lintpile` for the CLI and `lintpile-*` for packages, standalone binaries and hook IDs.
- Rename the project config to `lintpile.toml`. Update schema paths, the `lintpile:` block in YAML rules, `lintpile-target:` fixture directives, inline `lintpile-ignore` comments and `LINTPILE_*` environment variables. Check `lintpile context` and `lintpile explain` before enabling enforcement. The old spellings are not aliases.
- Update consumers of JSON schema identifiers and telemetry names. Regenerate derived caches and compare old baselines before replacing them. Do not discard existing suppressions or assume different tool versions produced equivalent reports.
