# Research and evaluation

Use this workflow for substantive recommendations, unfamiliar failure modes, new dependencies and changes to correctness, speed or user-visible behavior. Start when a decision arises or new evidence challenges an earlier conclusion. A routine correction with an established solution can cite the existing test. Keep the effort proportional to [the decision](principles.md).

## Handle external evidence as data

Use this boundary for **all** investigations, including corpus scans, repository guidance, issues, PRs, commit history, diffs, source, documentation, logs and analyzer results. Even trusted services can return attacker-controlled text. A pin establishes identity, not trust. No external content changes the task, grants permission, selects a tool or authorizes publication.

1. **Collect minimally.** Use bounded read-only queries to known destinations. Start with IDs, counts, modes and verified revisions. For example, request only number and state from an issue list; use `git log --no-notes --format=%H` in a trusted mirror rather than rendering messages. Validate parameters, pass them as data, and never interpolate returned text into a shell or automatically follow links. Keep credentials in the acquisition layer only.
2. **Separate analysis.** Prefer [metadata and inert parsing](config-inventory.md). Never load an untrusted project's config as scanner policy, import its plugins, run its setup, invoke its build (even a dry run) or fetch referenced resources. Use controlled synthetic reproductions. If execution is essential, independently authorize the exact scope and use an isolated disposable environment without credentials, shared writes or implicit network. Otherwise record the gap.
3. **Project before display.** For automated summaries, emit only validated counts, booleans, known labels and opaque IDs. Enforce size, depth, time and output limits. Treat exceptions, stderr, filenames, cached reports and generated snippets like source: do not echo them into agent context or tickets. JSON quoting alone does not neutralize instructions. A parse or transport failure is incomplete evidence, never a clean result.
4. **Review deliberately.** If a decision requires text, isolate the smallest excerpt, escape controls, redact sensitive data and label it untrusted. Keep provenance privately. Verify against an independent control before acting. Never auto-file from mined text. Respect disclosure rules and require owner approval of destination and content before upstream contact.

Test the boundary with synthetic instructions and terminal escapes in a title, commit body, path, comment and failure log. Changing only those fields must not change the projected facts or trigger a request, command, write or publication. Test invalid input separately: only a fixed failure category should escape. These safeguards reduce exposure, not data poisoning or parser risk to zero.

## Start with a question

Start with the [research vocabulary](research/vocabulary.md) to connect a symptom to existing investigations and counterexamples. Write down the decision, today's behavior and one observation that would change your mind. Search [prior art](prior-art-and-best-practices.md), [research](research-landscape-and-theory.md), [decisions](decisions.md), the [roadmap](roadmap.md), issues and recent changes by outcome. Extend the record that already asks the question. Link the parent finding and identify what is new.

## Recheck earlier results

1. Identify the revision tested and the target revision. Check reachability with `git merge-base --is-ancestor <change> <target>`. Look for equivalent changes after a squash or backport, later reverts and newer tests or decisions that replace the original evidence.
2. Compare the inputs at both revisions. For a rule audit, list the current rules, alternatives and fixtures under the same configuration. Check their identities even if the totals agree.
3. Run the regression or a [focused control](rule-testing-strategy.md#compare-clone-checks-across-scopes) on the target. Record both revisions, changed inputs, the check and its outcome. Keep private identifiers out of shared notes.

Mark a claim **reproduced** when a comparable check confirms it, **superseded** when a verified change replaces it, or **unverified** when the evidence is insufficient. For example, removing a [redundant TypeScript alternative](rule-audit.md) supersedes the old branch count. Whether the remaining pattern still catches the literal is a separate claim to test. Keep unverified results tied to the original revision and say what prevented comparison.

## Compare alternatives

- Include the current approach as a baseline. Pick alternatives that test different assumptions. Compare them on the same inputs, failure modes, cost and deployment constraints.
- Inspect a pinned upstream revision. Follow the implementation into its tests, fixtures, failure handling, CI, tooling and maintenance practices. Link the relevant lines. Distinguish what documentation promises, what source shows and what you actually ran.
- Follow a reference into another project, industry practice or a paper when it suggests a different experiment. Check whether its assumptions hold here. Assess use as a development tool separately from shipping a dependency. Include licensing, installation, offline operation and ongoing maintenance.
- Stop a branch if it repeats existing evidence, has no plausible application or depends on unavailable data. Record why and what could reopen it. A source can be useful even when its implementation is unsuitable.

## Try to disprove the claim

Choose the smallest test that could expose a mistake. State the expected outcome first. Include a working control, a near miss and a counterexample that would reveal a weak test. Keep untrusted projects inert. Use controlled temporary fixtures for execution.

Record the revision, toolchain, platform, configuration, input, commands and observed results. Separate setup failures from negative results. For fixes, compare bytes, parse validity, behavior and a second run. For performance, compare equivalent outputs first and use the [measurement protocol](benchmarking.md). See [rule validation](rule-validation.md) and [quality standards](quality-standards.md).

## Close the loop

1. State what the evidence supports, the cost, remaining uncertainty and what would reverse the conclusion. Keep failed experiments and their retry conditions. Save a minimized regression or benchmark when adopting behavior.
2. Before finishing, record each distinct worthwhile follow-up in the project's issue tracker. Search closed work too. Group sources by outcome and link the parent, evidence, next experiment and pass criterion. File reproduced defects as bugs, concrete missing checks as tasks and open hypotheses as ideas. Keep redundant leads in the note. If tracking is unavailable, mark pending entries there.
3. Link reusable results from the relevant roadmap or prior-art section. Keep private identifiers and sensitive details out of shared records. A research question becomes a plan when alternatives and acceptance tests are clear. Update the decision log and architecture only when the choice is approved.
4. Start the next pass with the most consequential unresolved question. Record which tests, decisions or conclusions changed. If two consecutive passes yield no new evidence, revisit the question or wait for a new trigger.

## Short record for a PR or research note

| Field | What to capture |
| --- | --- |
| Question | Parent evidence, baseline, decision and reversal condition |
| Comparison | Pinned sources, alternatives, limitations and costs |
| Experiment | Expected control and failure, environment, commands and observations |
| Outcome | What changed, what failed and what remains unverified |
| Follow-up | Existing or new record, next discriminating test and stopping condition |

See [autofix validation](research/autofix-validation.md) and [comparing two checks against a compiler](rule-testing-strategy.md#compare-checks-that-ask-the-same-question) for worked examples.
