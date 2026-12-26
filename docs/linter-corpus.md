# Linter repositories as evidence

Use three separate views: the analyzer's own code, its labeled challenges and the fixes that explain those labels. Do not count a deliberately broken fixture as a defect in the analyzer or treat another rule's scope as Lintpile's specification.

## Run locally

From the Lintpile checkout, with Python 3.11+, Git and a trusted release binary:

```powershell
mise exec -- cargo build --release --locked -p lintpile-cli
$out = Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid().ToString())
mise run corpus-linters -- $out --binary target/release/lintpile.exe --fetch
```

Use `target/release/lintpile` on Unix. `--fetch` permits shallow downloads of missing public Git samples under `~/.lintpile-corpus/linters-v1`, without submodules. Omit it to reuse the pins offline. Use a new output directory each time. The runner refuses a wrong origin, modified sample, wrong revision, changed fixture bytes or inherited workspace configuration. It does not run either upstream project, install its dependencies, or load its plugins. The ordinary test suite needs neither samples nor network access.

Read `pylint/evaluation.md` and `ruff/evaluation.md` first. Each directory contains the [full corpus reports](corpus-evaluation.md) plus `debugger.json`. Keep these files private. Exit 1 flags a corpus consistency problem, 2 a setup, execution or control failure. Scope differences are reported, not a gate. Use only completed runs.

## 1. Review the implementation

`record_roles` counts diagnostics, not files. Test-like path components (`tests`, `test`, `fixtures`, `snapshots`, `mdtest`) take precedence over Pylint's `pylint/` or Ruff's `crates/*/src` implementation heuristic. Workspace-level findings and other files are separate. Check the actual file before judging intent. Unlike the [initial pilot](upstream-replay.md), this includes singular `test` and `mdtest`. Roles do not suppress findings.

Windows release at `ffec681`: Pylint selected 4,518/4,520 paths, 530 records (164 implementation-like, 336 test-like, 30 other). Ruff selected 9,561/9,563, 3,478 records (1,013 implementation-like, 2,122 test-like, 342 other, one workspace). Both omitted two Git-ignored paths; five and two expected sources respectively were unavailable as text. Check each run's own inventory and cache parity rather than enforcing these totals.

## 2. Compare an annotated behavior

Question: which **calls** annotated by upstream debugger checks match `smells/python-breakpoint` or `smells/python-debugger-call` at the exact byte span? Imports are not calls. The [adapter](../scripts/linter_corpus.py) verifies reviewed blob digests, uses Python's AST without evaluating code, and runs each logical module in isolation. It does not parse arbitrary Markdown. The pinned Ruff document uses Python 3.15 as its target; Pylint requires Python 3.11 or later. These are metadata, not a claim that the host parser or Lintpile emulates each runtime.

Original direct-call baseline (`ffec681`):

- [Pylint](https://github.com/pylint-dev/pylint/blob/efec6cf5d6ee23019d941037dbb4badfe042cb96/tests/functional/f/forgotten_debug_statement.py#L6-L10): keep the module intact. One of four annotated calls matched (line 6); the system hook, module member and local alias stayed quiet.
- [Ruff](https://github.com/astral-sh/ruff/blob/c43b2afd786a3169a2dae50238f41932bfa81474/crates/ruff_linter/resources/mdtest/flake8-debugger/debugger.md): concatenate seven Python blocks in the first section and two in the second, preserving newlines and shared imports within each section per the [mdtest parser](https://github.com/astral-sh/ruff/blob/c43b2afd786a3169a2dae50238f41932bfa81474/crates/mdtest/src/parser.rs#L370-L380). Exclude TOML, prose and snapshots. Two of thirteen annotated positive calls matched (lines 13 and 99). The explicit quiet call at line 120 stayed quiet. Matching the second bare spelling doesn't prove the imported binding was resolved.

With the [native debugger check](../crates/lintpile-smells/src/python_debugger.rs), replaying these same modules finds four of four Pylint calls and seven of thirteen Ruff positives. The quiet site stays quiet. Neither check reports imports alone. The remaining Ruff cases include third-party APIs and debugger setup outside this rule's scope.

`smells/python-breakpoint` still owns bare `breakpoint()` calls. The built-in `smells/python-debugger-call` warning covers calls through `pdb.set_trace`, both `sys` breakpoint hooks, `builtins.breakpoint`, import aliases and one simple assignment such as `pause = breakpoint`. It reports the call, not the binding, and offers no edit. A hook can be intentionally replaced or disabled; a warning does not prove a runtime stop.

The resolver uses the existing Python syntax tree. It accepts unconditional module or function imports and rejects conflicting names, including later writes in the same scope. Unclassified uses can hide valid hits. A parse error or wildcard import disables the new check for that file. It does not model dynamic patching, local modules shadowing the standard library, arbitrary control flow or Unicode identifier normalization. Use Ruff or Pylint for broader Python analysis.

`groups` records the original one-based line and UTF-8 byte columns (end exclusive), `callee`, upstream `expected` label, zero-based half-open `probe_span`, and `observed` diagnostic or null. Diagnostic coordinates refer to the temporary module; use the site's original coordinates for review. Duplicates and shifted hits stay in `unmatched`. Inspect differences before proposing a rule. No population recall or precision follows from these selected sites.

## 3. Trace the historical decision

[Pylint #4771](https://github.com/pylint-dev/pylint/pull/4771) introduced the four-call fixture under its earlier Python 3.7 filename. [Ruff #16189](https://github.com/astral-sh/ruff/issues/16189) led to [#16191](https://github.com/astral-sh/ruff/pull/16191) (`1f179162` to `3a0d45c8`): check both system breakpoint hooks but not an ordinary import of `sys`. This is a change to a detector, not a production bug in every program that imports `sys`. The `hooks` group retains that historical challenge. The two projects share prior art; do not treat this as two independent votes.

Before extending [binding analysis](https://github.com/guykisel/lintpile/issues/76), check aliases after reassignment, shadowed modules and ordinary object methods. Transfer the failure, not the syntax: the task separately checks that Python parameter shadowing stays quiet, and that JS/TS `debugger` statements and global console calls trigger while parameter-bound consoles do not. For another suite, review its history, grouping, target, annotations and quiet controls before pinning. Reject ambiguous inputs rather than guessing scope. Keep full historical source comparisons in the [upstream replay pilot](upstream-replay.md).
