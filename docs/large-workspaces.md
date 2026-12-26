# Discovery in large game workspaces

For a depot with a million files, first count how many paths each command enumerates. Depot size, mapped paths, locally present files, relevant source files and changed files can differ enormously. A fast query against a prebuilt index says little about the cost of refreshing it.

## Million-file acceptance tests

**Required, awaiting validation.** Support at least 1,000,000 files in a workspace. Test with a deterministic mix of code, build definitions, assets and excluded output. Record the composition, content sizes, directory layout, seed and revision. Run the same scenarios on a materialized filesystem and a mapped P4 client. Report sparse views separately. A million depot records or synthetic manifest rows alone cannot establish filesystem performance.

| Scenario | Acceptance criterion |
|---|---|
| Cold full check | Finish on a documented reference machine without exhausting resources. Reconcile discovered, excluded, skipped and analyzed file counts with the fixture inventory. Recover every seeded finding. |
| Warm no-op and three-file submit | Starting with a valid snapshot and complete delta, grow unrelated files from 10,000 through 100,000 to 1,000,000. Keep the changed files and dependency closure fixed. No full tree enumeration, depot-wide listing, full cache reload or per-file server requests on the fast path. Count actual work, including provider calls. |
| Cross-file edit | Rename a task, delete a referenced asset and modify a shared header in separate trials. Include unchanged consumers. Compare rule IDs, paths, spans, occurrence counts and policy outcomes to a fresh full check projected onto the same reporting scope. Record genuine high fan-out separately. |
| Stale or incomplete inputs | Change the client view, omit an update or invalidate the cache. Demonstrate correct recovery or an explicit incomplete result. Never count an incomplete check as a successful fast run. |

Follow the [measurement protocol](benchmarking.md). Publish cold and warm results separately with peak memory, cache size, bytes read, paths visited, server round trips and median and p95 time. Establish latency and memory budgets on representative hardware before setting absolute thresholds. Use small fixtures for routine CI and schedule the full scale suite on dedicated workers. The [local P4 smoke test](#repeatable-local-p4-test) checks correctness on a small depot. Running p4d directly is sufficient for it. Docker is optional.

## Choose evidence by question

| Question | Approach | Perforce implications |
|---|---|---|
| Which assets exist at these paths? | Inventory of depot paths, actions, revisions, local mappings and availability | Resolve the selected client view. A depot can contain assets absent from a partial sync |
| Where does this literal occur? | Directory-based [qgrep](https://github.com/zeux/qgrep) or [Zoekt](https://github.com/sourcegraph/zoekt). Direct scan for small selections | Can read materialized code without Git. Verify visibility of unsaved, unsynced and pending changes separately |
| Where is this symbol declared? | [Universal Ctags filter mode](https://docs.ctags.io/en/latest/man/ctags.1.html) can consume selected filenames | Feed changed source paths from any provider. Drop outdated entries on deletion or rename. Names alone do not resolve overloads |
| Which exact declaration does this call use? | [clangd remote index](https://clangd.llvm.org/design/remote-index) plus [dynamic local index](https://clangd.llvm.org/design/indexing), or imported [SCIP](https://github.com/sourcegraph/scip) occurrences | C++ needs build context, generated headers and path mapping. SCIP is an interchange format. Check actual language producer and revision coverage |
| What does an edit invalidate? | Reverse relationships between files, tasks, modules, settings and asset references | Persist only reusable facts. Track target and source provenance. A filename or symbol index cannot answer this alone |

Check how products obtain Perforce data. For example [Sourcegraph 6.3's documented Perforce integration](https://6.3.sourcegraph.com/admin/repo/perforce) creates a Git representation. That can work for central browsing but does not provide a pending workspace snapshot. The [qgrep author's UE4 measurements](https://zeux.io/2019/04/20/qgrep-internals/) illustrate another distinction. Updating one file took 1.2 seconds in that historical setup, mostly directory traversal. This is an upstream observation, not a current Lintpile benchmark.

## What Lintpile does today

The [discovery loop](../crates/lintpile-engine/src/lib.rs) can take explicit roots and changed paths. On a normal root walk it evaluates workspace filters after encountering file entries. Walker ignore rules can skip subtrees separately. A warm cache still needs file reads for content hashing. For code-only local checks, pass known source and build roots. Do not claim full graph or content coverage for a restricted scan.

The [Perforce provider](../crates/lintpile-vcs/src/lib.rs) treats working and staged scope as opened files. For a since argument it passes the supplied string to p4 files and only consumes clientFile records. [p4 files](https://help.perforce.com/helix-core/server-apps/cmdref/current/Content/CmdRef/p4_files.html) expects file specifications with optional revision ranges. A plain number does not construct a range. [p4 where](https://help.perforce.com/helix-core/server-apps/cmdref/current/Content/CmdRef/p4_where.html) gives mappings, not existence. [p4 fstat](https://help.perforce.com/helix-core/server-apps/cmdref/current/Content/CmdRef/p4_fstat.html) distinguishes local paths and synced revisions. [p4 opened](https://help.perforce.com/helix-core/server-apps/cmdref/current/Content/CmdRef/p4_opened.html) covers opened files across pending changes by default.

**Offline reproduction.** On Windows, dirty cd985d9, a temporary workspace had one asset.py containing breakpoint(), VCS set to perforce and policy.fail_on_categories set to an empty list. A temporary executable captured arguments and returned success with one tagged depotFile record for //depot/asset.py. For opened it also returned the absolute local clientFile. Both checks used JSON output with caching disabled.

| Scope | Recorded arguments | Result |
|---|---|---|
| --changed | -ztag opened | Exit 1, smells/python-breakpoint |
| --since 12345 | -ztag files 12345 | Exit 0, no findings |

This initial probe used simulated records. The live test below subsequently reproduced the issue.

## Repeatable local P4 test

The [smoke test](../experiments/perforce_smoke.py) uses a standalone client and server. On Windows x64 obtain p4.exe and p4d.exe from the [Perforce 2025.2 distribution](https://ftp.perforce.com/pub/perforce/r25.2/bin.ntx64/) and verify both against its SHA256SUMS. Place them in the ignored target/p4-lab/bin directory. Keep the binaries outside version control. The local run used NTX64 build 3148719 with valid Windows signatures. Docker is optional. [Sourcegraph's Helix images](https://github.com/sourcegraph/helix-docker) are a separate third-party option that was not tested here.

```sh
mise exec -- cargo build --locked -p lintpile-cli
mise exec -- python experiments/perforce_smoke.py
```

The script uses a temporary database and client outside the Git checkout, a random loopback port and synthetic files. It verifies the server root before configuring the client, submits three changes, checks exit statuses and rule/path pairs, then stops the server. No service installation or existing depot is required. Run only on a trusted local machine.

Before the fix, the live server returned a client-syntax path like //fixture/new asset.py for opened, and Lintpile skipped it. Passing a bare number to files also missed a submitted addition. Both checks exited 0 despite the blocking breakpoint. The provider now requests local paths via [fstat](https://help.perforce.com/helix-core/server-apps/cmdref/current/Content/CmdRef/p4_fstat.html) with -Ro for open files and a revision range from the next numeric changelist through head for --since. Unexpected path records are rejected.

The checks cover open adds and edits, staged scope, spaces in filenames, no open files, an empty submitted range, and single and multiple submitted changes. Both --changed and --staged inspect opened workspace files across pending changelists. Neither reads shelf bytes. --since selects submitted paths and lints current local bytes. `--changelist` tests concurrent default and numbered changes, local edits after shelving, additions, exclusions, moves, deletes, empty results and foreign, submitted or unknown numbers. For `--since` and `--changelist`, deletes are skipped but a missing mapped live file is an error. This test does not establish completeness for sparse clients, streams, shelves or offline edits.

## Proposed fast path

1. Produce one versioned manifest per relevant stream, view and target from a known build snapshot. Split code, config, asset metadata and heavy content. Keep private paths and results within the source permissions. Let private VCS providers supply the same data.
2. On submit, request the exact change and mapping in batches. Overlay adds, edits, both sides of moves and deletions. Materialize shelf bytes when testing a shelf. A developer's mixed-revision workspace needs its own synced state plus changes, including offline edits if in scope. A single maximum changelist cannot describe it.
3. Recheck local rules on relevant changes. Also invalidate untouched consumers through reverse dependencies. A removed asset can break an unchanged map. Unknown coverage should widen the affected scan or explicitly report an incomplete check. Avoid silently authorizing an incremental cook.
4. Reconcile periodically and after missed events, target changes or client view changes. Reserve whole-tree walks for setup, recovery and audits. Compare a trusted full scan and the optimized path against the same snapshot.

Measure a no-op run, one edited source, a removed asset, a large sync and a widely included header. Capture enumerated paths, metadata calls, bytes read, P4 round trips, affected fan-out, cold and warm wall times, and identical findings. For a tiny submit, check that discovery cost stays flat as unrelated content grows. Report full rebuild cases separately.
