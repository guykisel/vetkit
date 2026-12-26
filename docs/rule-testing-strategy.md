# Testing and choosing a rule implementation

Use the simplest implementation that can express the evidence needed for a correct decision. A test should show where a rule applies, how it can be wrong and what the developer should do about it.

## Experiments on existing rules

Reproduce from the project root with Python 3.10 or later. The [experiment](../experiments/rule_quality.py) runs the debug CLI on a temporary copy of the rules with embedded rules disabled, VCS disabled and Unreal 5.5 selected. It makes no changes to project rules. The probes are specific to the current rule definitions. Update the probes when those definitions change.

```sh
mise run test-rule-quality
```

The tables record the original Windows experiment on the cd985d9 worktree with 62 assertions. The first expansion reached 70 assertions. The [rule audit](rule-audit.md) prompted nine more across the same ten fixtures. CI runs the probes on Windows and Linux. These selected examples cannot estimate overall rule accuracy or release speed.

### Can a false positive hide a miss?

Keep a second, independent finding live while changing the evidence for the
first. In `boundary_checks`, two state namespaces read the same spelling on
one line. Each has a different nearby writer. A computed or ambiguous quest
writer must silence only the quest hint. An exact badge writer must silence
only the badge hint. Reverse the declared source order and restore the
original bytes to catch first-match decisions and stale results. Compare
both reader and related writer spans, not just the number of suggestions.

For Unreal assertions, swap a direct increment with an identical increment
inside a callback passed to a queue. The expected count stays constant but
the highlighted increment moves. This tests the syntactic scope boundary,
not whether arbitrary callees execute their callbacks. Both probes compare
uncached, cache-enabled and warm scans against explicit expected locations.

### Does a comment hide the call?

`mise run test-rule-quality` also varies selected gaps in C++, C#, Rust,
TypeScript and JavaScript. Each generated variant contains a lookalike and two real calls.
The expected report is a multiset of file, rule and original byte range for
those rules, not just a count. Comment text includes a multibyte control;
the C++ examples include deferred and suppressed calls. The source is inert.

With ast-grep 0.51.4, even `relaxed` matching missed a comment between
`EXPECT_EQ` and the opening parenthesis. Bind the function and arguments by
field and keep operand equality constraints on the argument list. Avoid
stripping comments before parsing: that can change tokens, offsets and
suppression semantics. Only vary gaps known to preserve the construct.

[Android Lint's whitespace mode](https://android.googlesource.com/platform/tools/base/+/f0073e3e9c3013e2d5163ed0ca24ef2c3b006b9a/lint/libs/lint-tests/src/main/java/com/android/tools/lint/checks/infrastructure/WhitespaceTestMode.kt#42)
inserts whitespace to expose layout assumptions. Its transformations use
language-specific syntax. Lintpile varies author-selected boundaries instead
of inserting gaps into arbitrary source, where a newline could end a statement.

Other analyzers check different failure modes. [Clippy's internal pass](https://github.com/rust-lang/rust-clippy/blob/06a469e543ad2797eddf561ca0cc09ba5f3899bf/clippy_lints_internal/src/lint_without_lint_pass.rs#L171-L194)
checks lint registration. [ESLint's plugin linter](https://github.com/eslint-community/eslint-plugin-eslint-plugin/blob/0fdba97a6b6134b9bf58e8fbdee16f45df1be9b5/lib/rules/no-identical-tests.ts#L40-L66)
checks for repeated tests. [Go's analysistest](https://github.com/golang/tools/blob/505531a880e04a94d70ff66774a4ddb40834e8db/go/analysis/analysistest/analysistest.go#L651-L681)
checks unexpected diagnostics too. That last distinction matters here: a
miss and an extra finding could otherwise cancel out.

### Can the fixtures tell a broken matcher from the original?

Each mutation changed one requirement. An independent control file produced zero hits before and exactly one on line one after the change. This establishes a real behavior change. I then ran the existing suite and repeated it with the control marked as a negative fixture. All four added controls passed against the original rules.

| Change to a disposable rule | Distinguishing example | Existing tests | With extra case |
|---|---|---|---|
| Python membership guard and lookup may use different keys | `if key in data: use(data[other])` | Survived | Caught |
| C# ContainsKey guard and indexer may use different keys | `if (d.ContainsKey(k)) { Use(d[j]); }` | Survived | Caught |
| Python equality assertion may use different operands | `assert a == b` | Caught | Caught |
| TypeScript logging may use any receiver | `logger.log(value)` | Survived | Caught |

Inspect survivors individually. An equivalent mutant, a rule that failed to load and a real missed behavioral difference need different treatment. For native code use [cargo-mutants outcomes](https://mutants.rs/using-results.html) as a guide. Avoid a global mutation percentage as a promotion gate.

The permanent fixtures now catch all four mutations. Each probe first verifies that the original accepts the control and the mutant reports it exactly once. It then requires a fixture failure naming that rule. A loading error or a failure for an unrelated rule cannot satisfy the probe.

### Does the rule belong in YAML or Rust?

The original [Unreal path check](../crates/lintpile-unreal/src/cpp/mod.rs) searched a line for a loader name and a literal. The experimental YAML matcher binds the second argument of one LoadObject template call to a TEXT string literal. Expected behavior was specified by the argument passed to the loader.

| Input | Expected | Native line check | YAML probe |
|---|---|---|---|
| Direct /Game/ argument | Hit | Hit | Hit |
| Same call split before TEXT | Hit | Miss | Hit |
| /Engine/ argument followed by a separate log of a /Game/ path on the same line | Quiet | Hit | Quiet |
| Direct /Engine/ argument | Quiet | Quiet | Quiet |

Both implementations now agree with all four expectations. Keep the YAML comparison in the test project. The native rule retains Unreal activation and standalone support. It parses candidate C++ files with tree-sitter and checks the second argument of `LoadObject` and `FindObject`, the third of `StaticLoadObject` and the first of `ConstructorHelpers` object and class finders. Generated layouts vary comments, whitespace and line endings. The test checks the exact span and keeps an unrelated path nearby.

The rule recognizes direct literals and `TEXT` wrappers. It cannot resolve overloads, aliases, computed paths or arbitrary macros. It asks for cook coverage review. Only the actual package manifest can establish inclusion. The ID is unchanged. Review baseline differences because spans now cover individual calls or initializers and a line may yield multiple findings.

In the other direction, a YAML rule that matches a loader inside Tick can answer a lexical question. To claim that a load executes every frame through a wrapper, model the call and execution context in a native analysis or consume a trusted engine fact. A scheduled lambda is a useful counterexample. Keep the YAML rule narrow if the richer answer is unnecessary.

### Is the rule doing avoidable work?

The probe traces twenty synthetic Rust files. Nineteen have neither macro. One contains a comment between dbg and its exclamation mark and also uses todo. The shipped triggers use the identifier names alone. The probe removes them in the reference copy and compares the full agent findings. Both rules produce one finding each.

| YAML rule targeting Rust | Eligible files before | After |
|---|---:|---:|
| smells/rust-dbg-macro | 20 | 1 |
| smells/rust-todo-macro | 20 | 1 |

The [YAML scanner](../crates/lintpile-smells/src/scan.rs) traces each selected rule once per file, either as a single walk or as an entry in the shared index. With both triggers removed, the probe also requires one shared walk per file. Measure elapsed time separately.

### Local release comparison

Run in PowerShell from the project root.

```powershell
mise exec -- cargo build --release --locked -p lintpile-cli
$env:RAYON_NUM_THREADS = "4"
mise exec -- python experiments/rule_quality.py --release-comparison
```

Windows 11, Ryzen 7 7840U, rustc 1.100.1, cd985d9 with working changes. The probe copied all 35 Rust files under crates (SHA-256 of paths and bytes `1dd8f007b815e21c3ba47096367d151563cb349444dbc45a458155ecacfc160e`) and added one file containing both macros. The source alone produced zero findings. All runs with the extra file returned the same two findings.

| Uncached release scan | Median | p95 |
|---|---:|---:|
| Both triggers removed | 90.04 ms | 95.80 ms |
| Both triggers enabled | 79.50 ms | 83.65 ms |

Each variant had one warmup and 20 measured runs in alternating order. Times include process startup, uncached scanning and decoding the agent report. This small comparison supports keeping the triggers. It leaves memory use, cached changes, high match density and large repositories unmeasured. Follow the [release benchmark protocol](benchmarking.md) for those claims.

## Compare checks that ask the same question

The Unreal Tick rule looks for synchronous loads. The assertion rule looks for mutations that a build might skip. Both need to know whether evaluating an expression runs an operation. Put the mutation **inside** the load argument so the two checks have a common reference, but expect different spans.

Save this synthetic example as `probe.cpp` in an empty directory. Compile only this trusted example, for instance with `cl /std:c++20 /permissive- /c probe.cpp` in a Visual Studio developer shell. No linking, engine or game code is needed.

```cpp
template<class T> constexpr int LoadObject(int v) { return v; }
template<class F> constexpr int Queue(F) { return 1; }
constexpr void check(int) {}
struct Actor { static constexpr int Tick(); };
constexpr int Actor::Tick() {
    int n = 0;
    check((([&]{ return LoadObject<int>(++n); }).operator()()));
    return n;
}
static_assert(Actor::Tick() == 1);
```

Invert the expected count to confirm the compiler rejects the control, then restore it. Set `unreal = "5.5"` under `[targets]` in a local `lintpile.toml`. Run `lintpile check --no-cache --shadow --format json probe.cpp` on each variant separately. For an increment expect `unreal/cpp-tick-synchronous-load` on `LoadObject<int>(++n)` and `unreal/cpp-check-side-effect` on `++n`, once each. For zero expect neither. Confirm both checks run on the direct case before interpreting silence.

Use each row below as the argument to `check`, substituting `LoadObject<int>(++n)` for `X`. Update the expected count each time. These observations reproduce five cases from the [28-case replay](https://github.com/guykisel/lintpile/issues/476) with the Windows debug CLI built at `ce41a1f` and MSVC 14.44.35207. They describe that revision, not the desired behavior.

| Argument | Expected count | Tick reported | Assertion reported |
| --- | ---: | --- | --- |
| `X` | 1 | Yes | Yes |
| `Queue([&]{ return X; })` | 0 | No | No |
| `Queue([v=X]{ return v; })` | 1 | No | Yes |
| `[&]{ return X; }.operator()()` | 1 | Yes | No |
| `([&]{ return X; }).operator()()` | 1 | No | No |

The stub queue never calls its argument, but constructing the closure evaluates its capture initializer. Grouping the receiver does not stop an explicit call. **Comparing only disagreements would miss the last row.** The compiler checks the count for these stubs, not Unreal macro expansion, callback scheduling or frame time. Keep the small cases as candidate fixtures, not a compiler requirement for scans.

When applying this technique elsewhere, pin the executable as well as the rules. Vary the input while holding the rule fixed to find missed behavior. Then change a rule in a disposable copy to see whether fixtures protect it. Removing a traversal boundary can *add* a finding, so check negative assertions too. Review a surviving change before preserving the original behavior: it might remove a false alarm.

### Consuming queue calls inside checks

In an Unreal C++ target, compare these statements in the outer block of a free function after `#include "Containers/Queue.h"`, with `TQueue<int>& Pending` and `int& Next` parameters:

```cpp
check(Pending.Dequeue(Next));            // consumes only if the condition runs
bool ok = Pending.Dequeue(Next);         // runs independently of check
check(ok);
verify(Pending.Dequeue(Next));           // evaluates even with checks off
```

The first call alone should produce `unreal/cpp-check-side-effect` on `Pending.Dequeue(Next)`. Change the receiver declaration to `Other& Pending` or the method to `Peek`: neither establishes removal. The rule uses the header spelling and explicit local or parameter type in the same function body. It skips nested scopes, indirect receivers, local macro definitions and parser recovery. It does not resolve include paths or compile a build configuration.

To validate the mechanism without the engine, use a one-item `constexpr` queue model. In a C++17 constant expression, start with output zero and value 42. A successful dequeue writes 42 and marks the queue empty. Compare a condition evaluated in an `if` with the same condition used only in `sizeof(bool(condition))`. Assert output 42 and empty for the first, zero and nonempty for the second. Invert each expectation to check that the compiler rejects it. This models ordinary builds, not every static analysis definition of `CA_ASSUME`.

## Other techniques worth adopting

| Technique | Lintpile example | Evidence to require |
|---|---|---|
| Metamorphic testing | Reformat a single-line load across lines, change line endings or rename an unrelated parameter | Preserve the intended outcome and anchoring on the transformed code. Recompute positions. Only vary semantics-preserving features for that language |
| Differential testing | Compare Rust and YAML, cached and uncached, or a matcher with and without its prefilter | Investigate disagreements against independently labeled inputs. Agreement alone can hide a shared bug |
| Property-based generation and shrinking | Generate dictionary guards with same and different keys, then shrink a failing case | Preserve the smallest counterexample as a regression. Keep a working positive alongside each negative |
| Combinatorial testing | Cross engine version, file extension, macro alias, configuration and scope | Cover pairs cheaply, then explicitly cover known higher-order dependencies such as platform, target and editor feature |
| Boundary and decision testing | Exercise below, at and above a path limit. Toggle one gate at a time while the others permit a match | Show that each condition can independently change an outcome |
| Historical bug replay | Run against the last broken asset graph and the first fixed revision with the same target | Flag the known failure before the cook and stay quiet after repair. Include unrelated edits as controls |
| Stateful testing | Add, rename, delete, restore and reconfigure a referenced asset through multiple cached runs | Compare each transition to clean analysis of the same snapshot |
| Coverage-guided fuzzing | Truncate a binary header, vary lengths and nest malformed DSL constructs | Bound time, allocation and reads. Preserve an explicit incomplete outcome when required input cannot be decoded |
| Behavioral fix testing | Execute reviewed, inert examples before and after a rewrite, including side effects and exception paths | Check observable behavior as well as golden bytes, parsing and idempotence. Never execute arbitrary repository code during ordinary lint |

Method references include [compiler validation using equivalent variants](https://www.vuminhle.com/pdf/pldi14-emi.pdf), [NIST combinatorial testing guidance](https://csrc.nist.gov/Projects/automated-combinatorial-testing-for-software/faqs) and [LLVM coverage-guided fuzzing](https://www.llvm.org/docs/LibFuzzer.html). These motivate the techniques. Lintpile results above are local observations.

## Compare analyzer revisions

Start with a small, pinned subset of the [game corpus](benchmarking.md). Clippy's [lintcheck](https://github.com/rust-lang/rust-clippy/blob/a1af8474b5fde655471f6bdebee735b89720b9d8/lintcheck/README.md) compares warnings on fixed inputs. Its [report writer](https://github.com/rust-lang/rust-clippy/blob/a1af8474b5fde655471f6bdebee735b89720b9d8/lintcheck/src/output.rs) sorts messages and reports counts by lint. Borrow the comparison method for Lintpile. A rule can lose one true positive and gain one false positive while its count stays constant.

1. Run the base and candidate binaries on identical source revisions. Record binary revisions, selected files, policy, targets, enabled packs and rule changes. Keep reports outside the inputs. Use separate caches or disable caching.
2. Save unfiltered findings and coverage. Compare selected paths and skipped inputs before interpreting a decrease. An incomplete scan can explain a missing diagnostic. Keep that case separate from a confirmed fix.
3. Use [baseline comparison](ratcheting.md#review-reductions) for occurrence counts. Keep the detailed reports to inspect locations, messages and suggested edits. Review both added and missing examples by rule. Label each intentional change against a fixture with a known expected result.

Test the comparison itself by dropping one duplicate occurrence, moving a finding to a different line and excluding a file. A reviewer should be able to tell which occurrence disappeared, which location changed and which input went unchecked.

### Compare clone checks across scopes

Can a check of one file detect a duplicate in an unchanged file? In an empty project, set `clone_min_tokens = 20` under `[linters.yaml.smells]` in `lintpile.toml`. Put the same line in both `a.rs` and `b.rs` with a final newline.

```rust
fn compute(x: i32) -> i32 { if x > 0 { return x + 1; } else { x - 1 } }
```

Run these checks from the project root with the same binary.

```sh
lintpile check --no-cache --format agent
lintpile check --no-cache --format agent a.rs b.rs
lintpile check --no-cache --format agent b.rs
```

On Windows with Rust 1.100.1 and Lintpile `a7bfa68`, the full and paired checks each reported `smells/duplicate-code-clone`. Selecting only `b.rs` left the other half of the pair outside the [workspace check](architecture.md#execution). All three runs exited 0 with `summary.source_coverage.over_limit` equal to zero.

Replace the contents of `b.rs` with `fn main() {}` and repeat. The clone disappeared from the full and paired reports and returned in both after restoring the original line. The single-file report stayed empty throughout. If scoped checks gain access to unchanged clone candidates, require the single-file run to detect the original and restored pair and stay quiet after the replacement.

## Check execution modes

First establish that the same binary gives repeatable results. On Windows with Rust 1.100.1 and Lintpile revision `328cadd`, the following control produced identical ordered findings and source coverage across six runs per state. It extends the [CLI coverage cases](../crates/lintpile-cli/tests/regression.rs) with a same-size edit and a restore.

Build with `mise exec -- cargo build --locked -p lintpile-cli`. In an empty temporary project, set `workspace.vcs = "none"`, `workspace.cache_dir = ".cache"` and `workspace.max_text_read_bytes = 13` in `lintpile.toml`. Write `breakpoint()` followed by one LF to each of `a.py` and `b.py`. Keep the same directory and cache throughout.

Run `lintpile check --format agent --shadow a.py b.py` with the debug binary. For each row, set `RAYON_NUM_THREADS` to 1, then 4. For each setting run once with `--no-cache`, then twice with caching enabled. Compare the full `findings` array and `summary.source_coverage` within each row.

| Change from preceding row | Findings | Files over limit | Summary status |
|---|---:|---:|---|
| Initial files | 2 | 0 | violations |
| Replace the call in `b.py` with `print(12345)`, keeping the LF | 1 | 0 | violations |
| Restore the original call | 2 | 0 | violations |
| Lower the byte limit to 12 | 0 | 2 | incomplete |

All 24 shadow runs exited successfully. The last row still missed both calls. These results cover one binary and two short Python files. They establish a control for a future corpus comparison. They cannot establish cache hit rates or parallel execution on larger projects.

## Generate structured package headers

The [Unreal parser](../crates/lintpile-unreal/src/uasset.rs) accepts two four-byte tags. With independent uniform bytes and at least four bytes available, only two of 2³² prefixes pass that first check. Keep the arbitrary-byte panic test and add [Proptest strategies](https://proptest-rs.github.io/proptest/proptest/tutorial/strategy-basics.html) that start with supported layouts.

Extend `build_synthetic_ue5_uasset` with generated names, imports and redirectors. Choose expected references before encoding. Include a plausible package name that no import uses. Require successful parsing, all expected references and no edge for that unused name. An error return must fail the valid case. Keep the swapped UE4 fixture as a separate byte-order control. Save minimized failures as fixed regressions and compare with engine exports before claiming a new layout works.

## Evaluate analyzer tools

Use [Awesome Rust Checker](https://github.com/BurtonQin/Awesome-Rust-Checker) to identify candidates. The following experiments are proposals. None adds a runtime dependency or a required CI step.

| Question | First experiment | Decision |
|---|---|---|
| Would stronger tests catch a wrong edit? | Extend the [mutation task](../mise.toml) beyond core and architecture to a narrow part of [edit handling](../crates/lintpile-engine/src/autofix.rs). Change a splice boundary and check the untouched prefix and suffix. | Classify surviving mutations. Add a regression for a real behavioral difference. Try a bounded Kani proof of preservation and record bounds and runtime alongside the existing panic checks. |
| Would a microbenchmark explain a slowdown? | Select one hotspot from a [whole-project trace](telemetry-research.md). Trial [Criterion](https://github.com/criterion-rs/criterion.rs) on fixed inputs with setup outside the timed section. | Keep a development-only benchmark if it reproduces the change across runs and helps explain the full scan. Verify equal outputs first. |
| Can an existing analyzer supply missing semantic evidence? | Read saved SARIF from one producer offline. Cover relative paths, missing locations and a failed invocation. Keep the producer ID and rule ID together. | Require stable locations and explicit incomplete results for ambiguous inputs. Keep external fixes disabled. Decide whether import is useful before adding process execution or an SDK. |

## When a rule is difficult to test

Ask whether one small fixture can trigger it, whether changing one fact can silence it and whether an independent reviewer can specify the expected result. If every test needs an editor, depot or full build, separate fact extraction from policy. Test the decision on tiny synthetic facts. Test the exporter against versioned samples. Keep a small live integration suite to catch drift. If a rule needs information that the available inputs cannot supply, narrow its claim, make it advisory or defer it.

Run cheap paired cases on every rule change. Run targeted mutations and comparisons when a family or parser changes. Schedule large historical replays, sustained fuzzing and scale tests separately. Treat difficulty, complexity and raw timings as review signals. A reproduced incorrect result is a concrete regression.

## Checking exact spans in a fixture

`ruleid:` checks presence on a line. Splitting cases across lines is usually
simplest, but cannot test two matches on the same line. Use `lintpile-exact:`
when a missing, extra, duplicate or shifted match must fail `test-rules`:

```js
// lintpile-exact: smells/js-console-log 0..14 16..30
console.log(x); console.log(y);
logger.log(x);
```

The ranges are zero-based UTF-8 byte offsets on the next non-directive
line, including indentation and excluding the line ending. Ends are exclusive.
The example requires both calls and **no other** `smells/js-console-log`
diagnostics anywhere in that fixture. Add another exact annotation for each
additional target line. Order doesn't matter; repeated spans count. Each
annotated ID and target line also counts as a positive assertion for the rule
audit. `ruleid:` alone does not add an allowed span for an exact ID.
Other IDs keep their usual `ruleid:`/`ok:` semantics. Golden checks are separate.

Use the layout experiment for generated or multiline ranges. Unlike these
inline expectations, its oracle is computed from the original source templates
and can follow an expression across line breaks.
