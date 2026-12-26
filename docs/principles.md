# Lintpile project principles

**Help people discover in seconds what they would otherwise discover in minutes, hours or days.** Give the person making a change enough evidence to take the next step while the change is still fresh. A level designer needs the broken asset reference before cooking the game just as a programmer needs the failing call before CI. Judge speed by the time to a useful correction, including time spent investigating false alarms.

For example, if a build script names a missing input, show the reference and the path it resolves to before the build starts. If an earlier step might generate that file, check the dependency or explain what remains unknown. A fast local check should make clear which work still needs CI.

Use these principles to choose work, design features and review changes. They describe the direction of the project. For current behavior see the [architecture](architecture.md). For evidence required to claim support see the [product requirements](requirements-review.md).

## Learn from prior work

Before relying on a past result, [recheck it against the target revision](research-workflow.md#recheck-earlier-results). Changes to the inputs can invalidate a comparison even when the implementation is unchanged.

For any meaningful change, including configuration, diagnostics and infrastructure, look for comparable tools, packages and standards when practical. Try the closest alternatives on the same representative task. Compare results, setup effort, failure behavior and cost. For example, [actionlint](https://github.com/rhysd/actionlint) integrates ShellCheck for shell scripts embedded in workflows. Consider whether Lintpile can supply the project context and reuse a specialist analyzer.

Decide whether to reuse a package, integrate a tool, adapt an approach or build something specific. Consider maintenance, licensing, portability and offline use. Keep the evidence proportional to the decision. A short PR note can link the sources, describe what you tried and explain the choice. Save a reproducible test or benchmark for behavior the project will rely on. If comparison is impractical, say what remains unverified.

## Prioritize gaps in coverage

Start with a failure someone can act on. Compare the closest existing tools against a failing example and a similar valid one. Describe what a Lintpile user would learn that they cannot readily learn today.

Expand language, domain-specific language (DSL) and domain coverage gradually. Start with a real project and a task someone needs to complete. Reduce the case to a shareable fixture, then check representative projects for missed failures, false positives and the effort needed to act on a finding. Use that evidence to decide where broader support is worthwhile.

Give priority to missed failures and to proven checks that can reach an underserved stack or domain. A check for a missing build artifact might transfer from one CI system to another. Reuse the rule's intent and verify how the second system actually passes artifacts between jobs.

Equivalent coverage is a low priority today. Consider consuming an existing diagnostic where practical. Revisit implementation as user needs, deployment constraints or the cost of integration change. Record the reason in the [rule review](rule-audit.md#review-a-proposed-rule).

## Accelerate Lintpile's own development

When choosing between worthwhile issues, favor work that helps contributors deliver and verify many future changes. Run Lintpile on its own code, configuration, documentation and build scripts. Look for repeated manual steps and mistakes that reach review despite passing tests.

Judge the benefit by the time from reproducing a failure to verifying the correction. For example, showing which findings changed on a pinned project can save more review time than a faster scan that still leaves contributors comparing reports by hand.

Pair tooling improvements with real checks. A clean run on Lintpile tells us little about an Unreal rule if the repository never exercises it. Try the same workflow on a representative game project and use the results to improve the rule.

## Make the next check easier to build

During every change and review, look for pieces worth reusing or extracting. This applies to rules, bug fixes, tests, tooling and infrastructure alike. Ask what the next contributor could **compose instead of rediscovering**. A single caller can justify a private helper if it isolates a tricky decision, makes an invariant explicit or lets us verify the answer independently.

Judge the result by what the next change requires someone to know, implement and test, not by lines removed. Repeated fixes, complex branches and similar code are clues, not quotas. Prefer a small local function or type over a new public interface. If abstraction would hide important differences, share examples instead. When you extract something useful, make it [easy to find and test](architecture.md#compose-and-test-a-local-fact). Record worthwhile work outside the current scope for follow-up rather than expanding every patch.

Turn useful research into tools other contributors can use. Before implementing an algorithm, check [existing capabilities](architecture.md#capability-inventory) and maintained libraries against the task and its counterexamples. Reuse a good implementation. If the gap is specific to Lintpile, isolate that part and document its limits. For example, a library can measure string distance, but only the caller knows which names are valid for this target.

Look for repeated vocabulary as well as repeated code. If several places branch on the same closed set of strings, consider parsing once into an existing enum or defining a local one. Use a constant for a single shared spelling. Keep open-ended project names as data and preserve the distinction between unknown values and missing input.

Look for magic numbers, repeated patterns and other literals. Name a meaningful limit even if used once, give its units and explain why it applies. Share a value when its uses should change together: the [Tick matcher](../crates/lintpile-smells/src/utilities/unreal-tick-call.yaml.inc) uses one name pattern for qualified and unqualified callbacks. Equal values alone aren't enough. The clone scanner's byte limit and the Unreal asset header budget can change independently.

Keep rule crates independent. Don't add a dependency from one rule crate to another. If several packs need the same analysis, promote the tested primitive to a focused, rule-free utility module or crate. Keep the dependency one-way and keep pack-specific reporting and policy in each caller. See the [current boundaries](architecture.md#boundaries).

When a failure exposes a recurring question, look for another check that already answers it. A load during Tick and a mutation inside an assertion both depend on **when an expression runs**. Compare the answers on the same small examples before sharing code. Keep the consequences and advice specific to each rule.

Use Lintpile on its own source, rules and fixtures. A suspicious match or a passing test suggests what to try next. Challenge it with a valid lookalike and independent evidence, even when two checks agree. Keep the smallest regression that would catch the mistake. A compiler or engine can help establish the expected answer during development without becoming a prerequisite for a local scan. See the [worked comparison](rule-testing-strategy.md#compare-checks-that-ask-the-same-question).

## Keep project context composable

A repository can contain several projects with different policies. Resolve context at the scope where it applies. Let explicit settings override discovery, explain which evidence selected a value and report ambiguity. Keep these dimensions independent.

| Dimension | Design question |
| --- | --- |
| Version control | Which bytes are being checked, from a Git index, a Perforce shelf, a Lore workspace or an export without VCS metadata? |
| Operating system | Where does analysis run and where will the product run? |
| Filesystem | What case, path, link and naming rules apply at the source and destination? |
| Language | Which grammar and language version apply to this file? |
| Game engine | Which project owns the file, and does it use Unreal, Unity, another engine or none? |
| Technology stack | Which frameworks, build tools, SDKs and versions determine behavior? |
| Focus area | Is the team assessing correctness, performance, portability or another concern? |

For example, a Linux worker can check a Windows package for case collisions. The destination determines which names collide. The worker's filesystem determines which files it can read. Test both assumptions independently.

## Organize rules by purpose

Group rule sources, fixtures and documentation by the problem or domain they serve. Let users find and configure Unreal checks together and review performance across engines. Keep language, applicability and focus area visible. A change from YAML to Rust should preserve rule identity, configuration, suppressions and baselines.

Keep product-specific behavior in adapters. Share policy across them when the underlying contract matches. Model relationships across source, assets, configuration, builds and delivery. If a texture disappears, an unchanged level referencing it can become invalid. Report both locations and include the dependency when deciding what to recheck.

## Make results trustworthy

- Across engines, prefer a maintained format reader that meets the rule's version, resource and diagnostic needs. Default to `binrw` for custom byte-aligned records and bounded binary headers. Choose a specialist when the layout or input requires it. Justify handwritten parsing with a concrete gap or measurements. See [choosing a binary reader](quality-standards.md#choosing-a-binary-reader).
- Separate findings, coverage and enforcement. Show skipped inputs and unavailable capabilities even when policy passes.
- Distinguish an observed change from a possible consequence. Moving a comparison ahead of a relevancy check can make it run for more actor–connection pairs. Show which pairs now reach it and why. An agent can inspect the callers for another guard without a load test. Leave the actual server cost open unless measured.
- Before calling a missing finding a fix, verify that the rule ran with comparable inputs, dependencies and policy. Check whether a suppression or baseline hid the result. If you cannot establish why it disappeared, record it as unresolved. See the [scoped clone example](rule-testing-strategy.md#compare-clone-checks-across-scopes).
- Identify the snapshot, relevant configuration, versions and target so someone can reproduce a result. Disclose when settings and analyzed files come from different snapshots.
- Explain the evidence, impact and remedy to people. Give editors, agents and CI stable identifiers and versioned structured output. Plan migrations for incompatible changes.
- Keep ordinary checks local, offline and read-only. Require explicit intent for writes, executable extensions and data export. Validate fixes against behavior and repeated application. See the [quality standards](quality-standards.md).

## Support gradual adoption at scale

Make the first useful check easy to run with little or no configuration. Choose defaults that surface high-confidence, actionable problems. Group repeated reports, keep opinionated checks opt-in and make exceptions easy to scope. Show which settings took effect and how to correct a mistake.

Design for a coding agent to resolve routine findings during an edit, before a build or human review. Use structured output and predictable exit codes so the agent can investigate, revise and recheck without parsing prose. Involve a person when the next step needs permission or a decision about intended behavior. Test the same task with and without an agent.

Let teams start with a single check, vendor selected packs, add private rules and ratchet policy against a baseline. Keep optional integrations optional for standalone and disconnected use.

Measure time to the first actionable result and total time on representative projects. Include cold starts, repeated edits, full scans, memory and I/O. Compare with the existing workflow, including any CI wait the check can avoid. Track regressions and test recovery from missing tools, interrupted runs and stale caches. Bound resource use and make incomplete work visible. Compare incremental, cached and parallel results with a full scan of equivalent inputs under the same reporting scope.

For agent workflows, measure time from edit to verified resolution. Count human interventions, unresolved findings and incorrect resolutions separately. Check that the requested behavior still works, even when the quickest way to silence a finding would be to undo the change.

## Review a change

When a recommendation establishes a reusable practice, update these principles or the relevant contributor guide in the same change without waiting for a separate documentation request. Explain when the practice applies and why. If Lintpile can detect violations reliably, add a focused rule with positive and negative examples.

Identify the user benefit, the assumptions the change depends on and a realistic case where those assumptions differ. Test the combinations that could change the result. Document unsupported cases and record lasting trade-offs in [engineering decisions](decisions.md).
