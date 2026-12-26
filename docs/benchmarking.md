# Corpus and performance measurements

`mise run corpus` scans Lintpile plus installed Lyra targets. The [manifest](../corpus/manifest.toml) pins ripgrep. Selecting it fetches source into the configured corpus cache. Keep snapshots and traces outside analyzed roots.

## Finding a corpus

Pick a unit of exposure before searching: calls in Tick, assembly edges or package headers of a particular version, not just repositories. Start with the [stack map](tech-stack-coverage.md). Match the evidence to the question:

| Question | Where to look | Reject or supplement when... |
| --- | --- | --- |
| Can it catch a known defect? | Upstream analyzer regression fixtures, issue-linked bug/fix revisions, starter/solution pairs in the [problem corpus](#known-problem-corpus) | An upstream label tests a different contract. Read the example and record an independent expectation |
| Will ordinary use be noisy? | [Source samples](#source-samples), downstream applications and libraries with the relevant API, including a non-engine sibling | All hits come from one copied tutorial, generated file or test suite |
| Does the reader handle the format? | [Versioned game samples](#games-and-content-libraries), conformance suites, exporters and malformed fixtures | A project version substitutes for the asset's actual writer version, or files are LFS pointers |
| Can it prove a cross-file fact? | A complete small project plus a trusted export from the same target and invocation | Missing dependencies, submodules or generated inputs could explain a missing edge |

For a new source, search by API spelling, file path or failure message in upstream tests and fixes. Check a few actual sites before downloading a large tree. Add a contrasting project or version and reserve a separate project or later revision for evaluation before tuning. Avoid forks and near-duplicates across that split.

Review license, access, storage cost and configuration first. Keep sample code inert and private inputs local. For repeat use, record URL, immutable revision, sparse paths, versions, exclusions and expected opportunities. Follow [source pins](../corpus/sources.toml) and [problem expectations](../corpus/problems.toml) for their different roles. Keep one-off exploration out of required suites. Recheck identities before refreshing any pin.

For untrusted public repository discovery, start with the [metadata-only config inventory](config-inventory.md). It does not check out source or load project policy.

## Scan any Git repository

From the Lintpile checkout, use Python 3.11+, Git and the configured Rust toolchain. No manifest entry is required.

```sh
mise run scan-repo pre-commit/identify
mise run scan-repo https://github.com/pre-commit/identify.git --ref main --format agent
mise run scan-repo asottile/pyupgrade --strict
```

The [utility](../scripts/scan_repo.py) builds the local debug CLI and shallow-fetches remote HEAD on every run. Use `--ref` for a branch, tag or full commit ID available from the remote. The exact commit and checkout path go to stderr, so structured output can be redirected to a file. A failed fetch stops the scan.

Snapshots live under `~/.lintpile-corpus/repos-v1`, separate from pinned samples. Repeated scans of a URL reuse one checkout. Run them sequentially. The utility refuses dirty checkouts, including untracked and ignored files. Git LFS objects and submodules are skipped.

Lintpile runs an uncached, read-only check from the sample root using its configuration if present. Human output includes timing statistics. By default findings are informational. Use `--strict` to respect the project's normal exit policy, including any configured shadow mode. Only scan repositories whose configuration you trust.

## Cargo dependencies and developer tools

From a trusted Lintpile checkout, run `mise run corpus-upstream` for this workspace or pass another project's **lockfile**, not a checkout to execute:

```sh
mise run corpus-upstream --lock ../game/Cargo.lock --depth 2 --limit 64 --seconds 120
```

This separate task builds Lintpile, not the game. For an offline run with an existing trusted scanner, use `python -B scripts/upstream_corpus.py --exe PATH --lock LOCK`. It reads Cargo.lock v3/v4 (up to 4 MiB), treating every source-less package as a root. This inventories resolved edges, including inactive platform, optional and development dependencies; it does not establish what ships. Default depth one scans direct external dependencies. Breadth-first traversal follows only this lock, visits each package index once and records incoming edges within the requested depth. No nested resolution, downloads, target builds, plugins, fixes or change to `lintpile check`.

Only checksum-matching crates.io `.crate` archives in Cargo's standard sparse registry cache are supported. Pass `--cache DIR` for a different trusted archive directory. A lock checksum ties bytes to the supplied lock, not a trusted publisher. To include the **repository** snapshot of ripgrep 16.0.0 from `mise.toml`, separately save [the pinned source archive](https://codeload.github.com/BurntSushi/ripgrep/tar.gz/669cb4c755db20b26c3af3d923c042ae224c7496) and pass `--ripgrep PATH`. The script verifies both pin and archive digest. Recheck both when upgrading or if archive packaging changes. This does not replace the older ripgrep benchmark.

Each target gets an isolated root with only regular `.rs` sources and an empty trusted config. This excludes other languages and project context. The default 64 targets (tool first), 120 seconds, 10,000 archive entries and 256 MiB expanded across all targets bound wide graphs as well as deep ones. Time is checked between operations and enforced on scanner processes, not a hard deadline on filesystem I/O. Per input: 8 MiB compressed, 64 MiB expanded (some parser crates exceed 32 MiB), 8 MiB per source, 16 MiB report read limit. These are local smoke-test budgets; revisit against measured corpus sizes before broadening coverage.

JSON indexes and parents are zero-based positions in the lock's `package` array (`-1` for the tool). Compare `identity` per target on the same lock and pins: it hashes sorted full diagnostic record hashes including duplicates. Use `--reports NEW_DIR` outside the repository to retain private `<index>.json` reports; treat their contents as untrusted. Findings do not fail the task or establish upstream defects. Missing, unsupported, mismatched, failed, partial, empty or budget-limited scans exit nonzero; `omitted` counts unattempted targets within the selected depth. An invalid lock or stale tool pin is an input error, not a clean run.

### Resume a scan or reuse package results

```sh
mise run corpus-upstream --depth 8 --results ~/.lintpile-corpus/summaries > ~/page1.json
# If page1.json has a non-null next, pass that exact string as TOKEN:
mise run corpus-upstream --depth 8 --results ~/.lintpile-corpus/summaries --resume TOKEN > ~/page2.json
```

Each command scans one bounded page and prints only its own rows. Keep the pages outside scanned roots. `start` is the zero-based position in the traversal, not a package ID. For combined coverage concatenate rows in order, dropping a trailing `budget` row only when the next page retries that target. `failed` counts non-budget coverage failures across pages. Incomplete pages exit 1, as does a final page with earlier failures. A null `next` with `budget` means no progress: inspect the target or increase the time allowance and retry that page. The scanner never automatically schedules another run.

Use only your own tokens. They detect accidental changes to the lock, executable, runner policy, depth or tool selection, not malicious edits. A mismatch exits 2. Page size and time can change. A continuation does not recheck earlier inputs; start over to retry missing packages or revalidate the full graph.

`--results` is optional and separate from the archive cache. Use a private trusted local directory, never one supplied by the scanned project. Only complete summaries are saved. Each hit still requires a present archive with the expected checksum; identical packages can be reused across locks. Executable or scanner script changes invalidate reuse. `cache_hits` counts reused rows on this page. Delete the directory to reclaim space. For fresh full reports instead, use `--reports` with a new directory per page.

## Source samples

Use [setup_corpus.py](../scripts/setup_corpus.py) with Python 3.11+ and a recent Git supporting `clone --revision`. The script uses the standard library and installs sparse, revision-pinned checkouts under the user's `.lintpile-corpus` directory. It refuses modified or mismatched existing checkouts. It never builds or runs sample code.

```sh
mise exec -- python -B scripts/setup_corpus.py
mise exec -- python -B scripts/setup_corpus.py --include-lyra
mise run corpus-samples
```

The optional second command requires access to Epic's Unreal Engine repository. It installs two sparse Lyra checkouts with source, descriptors and configuration. Verify the engine version in each checkout's `Engine/Build/Build.version` when updating the pins. For the [full Lyra sample](https://dev.epicgames.com/documentation/unreal-engine/lyra-sample-game-in-unreal-engine), create the matching project through Fab and point `LINTPILE_LYRA_DIR` at its project directory. A skipped target or an empty scan provides no coverage.

| Target | Source selection | Evidence |
| --- | --- | --- |
| unreal-lyra-source | Epic Lyra, UE 5.9 | C++, module graph and INI. Asset Registry comparison requires content and an export. |
| unreal-lyra-ue6 | [Epic Lyra, ue6-main](https://github.com/EpicGames/UnrealEngine/tree/86bc26025a81900c4492223b5ddb0d51cb4a2a79/Samples/Games/Lyra) | 6.0.0 development snapshot, 825 files. Source checks only. No UE6 package coverage. |
| unity-bossroom | [Unity Boss Room](https://github.com/Unity-Technologies/com.unity.multiplayer.samples.coop) | Editor version, C# and assembly definitions. GUID-only edges need a separate resolver. |
| godot-platformer | [Godot Platformer](https://github.com/godotengine/godot-demo-projects/tree/master/2d/platformer) | Project metadata and text hygiene for scripts and scenes. No GDScript semantic pass. |
| python-flask | [Flask tutorial](https://github.com/pallets/flask/tree/main/examples/tutorial) | Python, templates and project files |
| cpp-catch2 | [Catch2](https://github.com/catchorg/Catch2) | C++ outside Unreal, useful for detecting accidental engine rule activation |
| typescript-ky | [Ky](https://github.com/sindresorhus/ky) | TypeScript client source |
| bash-bats | [Bats](https://github.com/bats-core/bats-core) | Bash libraries |
| lua-socket | [LuaSocket](https://github.com/lunarmodules/luasocket) | Lua modules |

The [source manifest](../corpus/sources.toml) records full commit IDs and sparse patterns. Review both when upgrading. Keep licensed files outside this repository and retain only aggregate metrics here.

## Editorial and VFX fixtures

```sh
mise exec -- python -B scripts/setup_corpus.py --media-only
mise run corpus-media
```

The [media manifest](../corpus/media.toml) checks file counts and selected generic diagnostics on timeline and scene metadata. See [media pipelines](media-pipelines.md) for the semantic comparison and limits of these sparse fixtures.

## Games and content libraries

```sh
mise exec -- python -B scripts/setup_corpus.py --games-only
mise run corpus-games
```

The [game manifest](../corpus/games.toml) requires all 20 public [pinned selections](../corpus/game-sources.toml). Setup only checks out data. Keep the samples outside Lintpile and consult each project's asset licenses before redistribution. These sparse selections omit dependencies and are intended for static scans only.

### Unreal package versions

Each UE5 minor below has a matching `.uproject` EngineAssociation and at least one map with the corresponding `++UE5+Release-5.x` branch in its package summary. Check both when refreshing pins. Upgrading a project can leave assets unchanged. For example, the ActionRoguelike material still records UE 4.25.

| Project | UE minor → map object version | Targets |
| --- | --- | --- |
| [TouchEngine](https://github.com/TouchDesigner/TouchEngine-UE-Samples) | 5.0 → 1004, 5.1 → 1008, 5.2 → 1009, 5.4 → 1012, 5.9 → 1018 | `unreal-5-0`, `unreal-5-1`, `unreal-5-2`, `unreal-5-4`, `unreal-5-9` |
| [ActionRoguelike](https://github.com/tomlooman/ActionRoguelike) | 5.3 → 1009, 5.5 → 1013, 5.6 → 1017, 5.8 → 1018 | `unreal-5-3`, `unreal-5-5-roguelike`, `unreal-5-6-roguelike`, `unreal-5-8-roguelike` |
| Bomber | 5.7 → 1018 | `unreal-bomber` |

For one version, run `mise run corpus-games --only unreal-5-9`. The manifest expects zero invalid headers and no editor-import hints by default. The UE 5.2 and Bomber maps import the `ObjectRedirector` class, not an instance of that class. Both should stay quiet.

To review editor-like names in package headers, opt in in `lintpile.toml`:

```toml
[linters.unreal]
report_editor_imports = true
```

`unreal/uasset-editor-only-ref` now emits hints instead of errors. It still requires `check_uasset` (enabled by default). A `[rules]` severity override alone does not enable the check. A name such as `/Script/UnrealEd` can disappear during cooking, and a package under `/Engine/Editor…` can be cookable. Compare [target-specific evidence](unreal-cook-research.md) before changing an asset.

Unreal writes some localization files as UTF-16LE. For `.archive` and `.manifest` files under `Content/Localization`, the file pack accepts a UTF-16LE BOM with decodable JSON and the expected localization root fields. This recognizes the format, not the correctness of translations. It does not supply UTF-8 source to other checks. To require UTF-8 or reject BOMs even here, set `"files/utf8-encoding" = "error"` or `"files/no-bom" = "error"` under `[rules]` with the corresponding file checks enabled.

### Game and content checks

| Sample | Files | What to check |
| --- | ---: | --- |
| [Unity Open Project 1](https://github.com/UnityTechnologies/open-project-1) | 32 | Unity 2020.3.17f1 inventory scene, prefabs, C# and paired metadata. Three BOM findings. |
| [Godot 3D kinematic character](https://github.com/godotengine/godot-demo-projects/tree/64e8cd6dd1495acf1dfa1461d632b9b18abeab0e/3d/kinematic_character) | 10 | Player and level scenes, materials, GDScript and UID sidecars |
| [GameMaker Breakout starter](https://github.com/Mizzen-Tech/breakout-clone-starter) | 21 | Project, object, room and sprite metadata plus nine GML events. Generic file checks only. |
| [Bomber](https://github.com/JanSeliv/Bomber/tree/0894f21af0767c2de582aba887aebe5f86add9b6) | 266 | UE 5.7, two maps and 35 assets including external actors. Package version 1018 stores a saved hash before the header size. |
| [Building Escape](https://github.com/UnrealCourse/03_BuildingEscape/tree/c346e42ed2ef62cb46d9f6c5dc374ae93c13a50b/BuildingEscape) | 23 | UE 4.18, one map and four assets using the older summary layout. Starter content excluded. |
| [Tiled examples](https://github.com/mapeditor/tiled/tree/16425af0e532cfdc64b067a6e05ffbcbe035cd45/examples) | 122 | Maps, tilesets, image references and XML in five `.tsx` files |
| [Khronos glTF samples](https://github.com/KhronosGroup/glTF-Sample-Assets) | 26 | Box and SimpleSkin cover embedded and external buffers, a binary container and skinning |
| [Khronos generated tests](https://github.com/KhronosGroup/glTF-Asset-Generator/tree/3d99767e9a67fbfe109f0d298c1e8d909bcac9db/Output) | 138 | Negative meshes and positive primitive modes, JSON metadata, PNG images and binary buffers |
| [Defold examples](https://github.com/defold/defold-examples) | 104 | Project metadata, scripts, collections and asset sidecars |
| [libGDX Super Jumper](https://github.com/libgdx/libgdx-demo-superjumper) | 42 | Core Java, extensionless Gradle wrapper, fonts, images and sound files |
| [BYTEPATH](https://github.com/a327ex/BYTEPATH) | 90 | Lua game code with repeated logic and complex functions, excluding libraries and packaged resources |

These baselines check file counts and selected Lintpile rules. They do not validate mesh semantics or measure game correctness. In the generated glTF sample, all 69 final-newline findings were in text files (32 glTF, 36 JSON, one Markdown). None targeted the 32 buffers or 34 PNG images. If counts change, inspect the affected extensions before accepting a new baseline. Treat upstream style differences and intentional repetition as review candidates.

## Unicode and string checks

```sh
mise exec -- python -B scripts/setup_corpus.py --text-only
mise run corpus-text
```

The [text check](../scripts/check_text.py) uses 515 [BLNS](https://github.com/minimaxir/big-list-of-naughty-strings) entries, 766 [Unicode 17 grapheme test sequences](https://www.unicode.org/Public/17.0.0/ucd/auxiliary/GraphemeBreakTest.txt), 43 valid [JSONTestSuite](https://github.com/nst/JSONTestSuite) strings and 27 [toml-test](https://github.com/toml-lang/toml-test) values. Review expected counts in the check when changing pins.

Each value is JSON-quoted on one physical line followed by a single space. The check compares the CLI's trailing-whitespace diagnostics with independently computed byte spans, one-based Unicode scalar columns and exact snippets. It checks that the input stays unchanged for both LF and CRLF. Grapheme segmentation and terminal display width are outside this test's scope.

CI runs eight built-in cases offline on Windows and Linux. After building the debug CLI, reproduce that subset with `mise exec -- python -B scripts/check_text.py --smoke`.

## Known-problem corpus

The [problem manifest](../corpus/problems.toml) keeps deliberate rule violations and negative controls separate from the larger samples. The setup script checks out selected source files at fixed revisions. It never builds the projects.

```sh
mise exec -- python -B scripts/setup_corpus.py --problems-only
mise run corpus-problems
```

The runner checks the file count and selected rule counts per target. Missing inputs, unknown target names, unregistered rules, rules explicitly set to off and mismatched counts fail the run. Edit `expect` only after reviewing the changed findings. Equal counts can still hide location changes. For a single target, run `mise exec -- cargo run --locked -q -p lintpile-cli -- corpus --manifest corpus/problems.toml --only ruff-cases`.

| Source | Files | Observation on the pinned input |
| --- | ---: | --- |
| [Clang-Tidy C++ fixtures](https://github.com/llvm/llvm-project/tree/4587c4f81f6c17fa47e799a011e095488df420dd/clang-tools-extra/test/clang-tidy/checkers) | 2 | 18 empty catches across the empty-catch and catch-by-reference tests. |
| [Exercism C#](https://github.com/exercism/csharp/tree/d7c5ba3c9ab8593cb0392126745d749fc99fa482/exercises/practice) | 18 | Seven NotImplementedException throws in six starters. The tests and example solutions contribute none. |
| [Docker Official Images tests](https://github.com/docker-library/official-images/tree/9f247351003d1e580476c069a8586237c12d5be8/test/tests) | 3 | Four Bash trace commands, including one gated by DEBUG in spiped-basics. The embedded Dockerfile in the WordPress script contributes none. |
| [Express examples](https://github.com/expressjs/express/tree/43fca52d28a422c8be48fd489cbd4f2d6152bab6/examples) | 25 | 32 console.log calls in JavaScript entry points. Logging a listening port is expected in a demo. |
| [Exercism Lua](https://github.com/exercism/lua/tree/ea560cc6453b8db67111a10e3a3b955645dde4f7/exercises/practice/high-scores) | 3 | The high-scores starter has a TODO comment. The starter, tests and solution produce zero placeholder error findings. |
| [Pallene compiler](https://github.com/pallene-lang/pallene/tree/b814ba20021a154be339896c94ade59dfcdcd1e5/src/pallene) | 27 | Two Lua placeholder errors, one in the parser and one in the intermediate representation generator. |
| [Ruff fixtures](https://github.com/astral-sh/ruff/tree/0dfa810e9aad9a465596768b0211c31dd41d3e73/crates/ruff_linter/resources/test/fixtures) | 5 | Two breakpoints, two identity comprehensions and eight empty exception handlers. |
| [Clippy UI cases](https://github.com/rust-lang/rust-clippy/tree/a1af8474b5fde655471f6bdebee735b89720b9d8/tests/ui) | 11 | Seventeen debug macros, three manual membership searches and six tautological assertions. |
| [Rustlings](https://github.com/rust-lang/rustlings/tree/e636ebeffee74f77b0bb1d6efa6e3f530447fa51) | 95 + 95 | Five unfinished macros in exercises, zero in the corresponding solutions. |
| [EditorConfig parser cases](https://github.com/editorconfig/editorconfig-core-test/tree/895b3a65d0d823dbd0acf2bc402376381995d1b1/parser) | 12 | One BOM, two missing final newlines and four trailing whitespace findings. |
| [Biome analyzer cases](https://github.com/biomejs/biome/tree/fe187124fb362f8e52a74609199a9f3b736f55ec/crates/biome_js_analyze/tests/specs/suspicious) | 10 | Three JavaScript debugger statements. Two empty catches each in JavaScript and TypeScript. Documented catches stay quiet. |
| [Project Orion](https://github.com/tomlooman/ActionRoguelike/tree/42a9f05f678373fddc86346b1470e3147d14ace9) | 180 | The BOM and three valid redirects originally produced four INI findings. All four cleared while the separate file hygiene findings remained. |

These are observations under Lintpile's repository policy. Upstream fixtures can intentionally violate a rule or use different settings. The counts measure regression coverage, not upstream defect rates or precision. The Orion target includes project metadata, C++ and configuration without game assets. Collect parser failures and memory separately if needed. The snapshots do not report those metrics.

## Reproducible comparison

Build the base and candidate from separate clean source roots with separate Cargo target directories. Copying executables after two successful builds is not enough: [a shared target returned the base executable twice](https://github.com/guykisel/lintpile/issues/550). Keep the toolchain, features and profile fixed. No shared cache cleanup is needed.

Run this PowerShell block once in each checkout, in the same shell. After the first run, set `$base = $cli`. After the second, set `$candidate = $cli`. Omit `.exe` on Unix.

```powershell
$out = Join-Path $PWD "target/compare-$([guid]::NewGuid())"
mise exec -- cargo build --release --locked -p lintpile-cli --target-dir $out
if ($LASTEXITCODE) { throw 'Build failed' }
$cli = Join-Path $out 'release/lintpile.exe'
git rev-parse HEAD
Get-FileHash -LiteralPath $cli | Format-List Path, Hash
```

Record each revision, absolute executable path and SHA-256 alongside its results. When behavior should differ, first run both binaries on a small input that distinguishes them. For [the Unreal Tick fix](https://github.com/guykisel/lintpile/pull/551), use a separate sample with built-in rules and Unreal 5.5. Inside `Tick`, both versions should flag `(void)LoadObject<UObject>(nullptr, path);` but only the base should flag `(void)sizeof(LoadObject<UObject>(nullptr, path));`. Stop if the expected difference is missing. Identical binaries can be valid for documentation-only changes.

Run both from the same trusted directory containing `corpus/manifest.toml`, with the same configuration. Check for local rule overrides that could mask embedded changes. Keep snapshots outside scanned roots.

```powershell
$baseline = Join-Path ([IO.Path]::GetTempPath()) "lintpile-$([guid]::NewGuid()).json"
& $base corpus --only ripgrep --snapshot $baseline
if ($LASTEXITCODE) { throw 'Baseline failed' }
& $candidate corpus --only ripgrep --compare $baseline
if ($LASTEXITCODE) { throw 'Comparison failed' }
```

The runner performs a dry-run fix pass. Snapshots include counts by rule and severity, elapsed time and convergence. Comparison prints the total diagnostic delta. Review individual findings separately. A flat total can conceal both additions and removals.

## Evaluate a rule on a corpus

For a clean, standalone pinned Git checkout, use [evaluate-corpus](corpus-evaluation.md) to compare full diagnostic records. Separate [linter code from labeled challenges](linter-corpus.md) and [replay upstream fixes](upstream-replay.md) when validating the labels.

1. Use the matching setup and smoke commands above. For example, `mise run corpus-problems` checks the pinned expectations, not whether every hit is justified. Identify the exact sample root from its manifest.
2. From that same trusted sample root run each separately built binary by absolute path with `check --no-cache --format agent`. Save stdout to separate files **outside** the root. Record exit codes, `context`, effective policy, rule origins, binary revisions and sample pin. Ensure both binaries load the intended rules rather than the same overriding directory. Run a [positive control](rule-validation.md) separately under equivalent settings.
3. Check selected inputs, eligible sites per project/version, skipped files, source coverage and parser failures first. Mark missing or incomparable evidence separately. A zero-hit run with no eligible sites is not a clean control.
4. Compare findings as a multiset by sample, rule, relative path and span. Inspect moves, duplicates, severity, messages and edits separately. Review additions **and removals**, then sample unchanged hits and eligible non-hits. See [revision comparison](rule-testing-strategy.md#compare-analyzer-revisions).
5. Label each reviewed site justified, false alarm, missed defect, correct silence or uncertain. Report sample selection and unresolved counts by group. Precision is justified hits divided by classified hits. Recall needs independently known positives, including misses. Do not extrapolate from deliberately selected regressions to ordinary projects.

**Example (illustrative):** two versions each flag ten sites. One real defect disappears and one demo log appears. The count delta is zero, but the change introduced both a miss and a false alarm. Keep both examples as fixtures before revising the matcher.

Report: `pins and scope | eligible / skipped | added / removed / retained | reviewed labels and unknowns | cost | decision and next test`. Keep raw paths and snippets private. Update expected counts only after explaining the changes.

## Time a full scan

```powershell
$trace = Join-Path ([IO.Path]::GetTempPath()) "lintpile-trace.json"
mise exec -- cargo run --release --locked -p lintpile-cli -- --trace-perf $trace check --no-cache --stats
mise exec -- cargo run --release --locked -p lintpile-cli -- trace-summary $trace --format json
```

Use untraced release builds for timing. Record compiler, revision, corpus hash, OS, processor, worker count, exclusions, file counts and effective configuration. Compare uncached, primed and one-file-change scans separately. Run at least 20 repetitions for a p95 and report median and p95 wall time. Include peak memory and verify the same diagnostic fingerprints for identical inputs.

Linter times sum work across threads and can exceed elapsed time. File timing comes from `check --stats`. The trace summary groups spans by name. Cached scans still read content for hashing. No latency budget has been established.
