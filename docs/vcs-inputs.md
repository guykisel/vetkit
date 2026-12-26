# Choosing the bytes for a scoped check

The [provider](../crates/lintpile-vcs/src/lib.rs) selects inputs. The [engine](../crates/lintpile-engine/src/lib.rs) controls caching and workspace context. A list of affected paths alone cannot establish the contents of a snapshot.

## Git

For `check --staged`, Lintpile pins HEAD, inventories its tree and applies the cached raw diff with full object IDs. An unborn branch starts empty. A move is a deletion plus an addition, preserving both spellings. Deleted manifests can invalidate unchanged callers. Each enabled graph expands independently from selected changes, including deletions. An unchanged companion shared by two graphs does not activate the second graph. Project policy inputs are resolved separately. Lintpile reads selected blobs and graph inputs with `git cat-file blob` into a temporary directory. Unmerged entries and unsupported selected modes fail the check. This includes added or updated submodule references (gitlinks), even when Git normally hides them from diffs. Staged checks do not scan the child checkout. Git LFS pointers are checked as stored, without fetching payloads. Staged checks bypass the disk cache and refuse fixes.

Lintpile discovers `lintpile.toml` from the proposed inventory, from the invocation directory up to the repository root. It resolves inherited TOML, project-relative YAML rule directories, configured baselines and project target descriptors from the same inventory. Stage an untracked project policy or pass `--config` to use a working-tree configuration and its associated inputs. The same override applies to `LINTPILE_CONFIG`. Explicit baseline and rule arguments and environment rule directories are external inputs. Keep automatic rule and baseline paths within the project. With no proposed configuration, defaults apply at the invocation directory.

A complete inventory identifies available paths. A scoped check still analyzes selected files and related manifests. It does not run every rule over every unchanged file.

[Git index entries](https://git-scm.com/docs/git-ls-files) include a path, mode, object ID and stage. The object ID identifies stored content. It omits the path, executable mode and analysis settings. An unmerged path can have several stages. [Checkout conversions](https://git-scm.com/docs/gitattributes) can change bytes even when Git considers a path clean.

**Experiment.** On Windows with Git 2.56.1, create a disposable Git repository with `core.autocrlf=false` and a `.gitattributes` entry of `*.py text eol=crlf`. Write `breakpoint()` plus CRLF to `case.py` and stage only that file. Compare `git rev-parse :case.py`, `git cat-file blob :case.py` and the original bytes. The stored blob ended in LF. Replace the working file with `pass` plus LF without staging it. The index ID stayed unchanged. Lintpile reported the breakpoint with `check --staged --format agent --no-cache` and no breakpoint with `check case.py --format agent --no-cache`.

### Symlinks replaced by path text

`files/lost-symlink` warns when a Git symlink (`120000`) becomes a regular file (`100644` or `100755`) at the same path with the same blob ID. Git stores the target path in the link blob, so the staged file contains the path itself. The check never follows the link and offers no fix. Review whether the change was intentional.

A checkout with `core.symlinks=false` is not itself a staged type change. A different blob (including an added newline), a move to a new path or a byte-only manifest without mode evidence does not qualify. This is separate from checking whether a working symlink resolves.

### PNG assets and Git text conversion

`files/git-text-png` warns on `check --staged` when versioned attributes force text conversion for a `.png` with a PNG signature and first `IHDR` chunk header. A fresh add can strip the signature's carriage return. Explicit `eol=crlf` can also insert a byte on export of an unchanged blob. An already LF-normalized signature is reported as malformed, not proof that Git caused it. Restore the original binary and set `-text` for affected assets before re-staging. There is no autofix.

The check includes in-scope unchanged assets when staging or deleting an ancestor `.gitattributes` changes their effective conversion. These context reads do not add files to the ordinary scan count. Lintpile uses `git check-attr` in an isolated, case-sensitive tree containing only the relevant versioned attributes, not checkout edits, local or global overrides. It reads raw Git blobs, never exports assets or runs conversion drivers. Missing input or an attribute evaluation warning fails the check rather than proving safety.

The rule targets `text` and implicit text from `eol` when `text` and the legacy `crlf` attribute are unspecified. It does not predict local Git settings, `text=auto`, custom filters or working-tree encodings, validate entire images, or fetch LFS payloads. A pointer or a text example with a `.png` suffix is not a PNG signature. Other VCS providers and offline manifests do not supply Git conversion evidence.

### Staged object reads

**Proposed optimization.** Measure a single [batch object reader](https://git-scm.com/docs/git-cat-file) against the current per-blob process. Compare every blob's length and bytes, including empty and binary files. Reject missing objects and partial reads. Benchmark on many small files before changing the cache. A staged cache could reuse file diagnostics by object format and ID, mode, path, effective configuration, rules and tool identity. Keep workspace dependencies separate. Retain byte fingerprints for working files, including partially staged paths. Cache hits may still need bytes for snippets or workspace checks.

## Perforce

`--changed` and `--staged` both use `p4 -ztag fstat -Ro` to select opened files in this client. Both read current local bytes, including edits made after opening a file.

`--since N` (also `--since @N`) requires a visible submitted changelist. Lintpile checks the exact number with `p4 changes -s submitted`. Use `0` to start before the first submission. Pending, unknown and inaccessible bases are errors.

Lintpile asks `p4 -ztag fstat` for local paths and head actions from change N + 1 through head under the provider root in the current client view. View exclusions are outside the scan. Deletes and move sources are skipped. A missing mapped file, including a move destination, fails the scan even if other files are present. A valid range with no matching files succeeds. The files are read from the local workspace, so sync first if you need head content.

Use `lintpile check --changelist default` or `lintpile check --changelist 123` to check just one pending changelist. Use `--vcs perforce` if automatic detection chooses another provider. Do not combine this option with explicit paths, other VCS scopes or `fix`.

For a number, Lintpile verifies that the exact change is pending in the active client before accepting an empty result. It filters [p4 fstat -Ro](https://help.perforce.com/helix-core/server-apps/cmdref/current/Content/CmdRef/p4_fstat.html) by change under the provider root in the client view. It skips deletes and move sources and requires every returned live path to exist. Workspace includes and excludes still apply. This selects **local files**, including edits after shelving. An empty selection does not verify a shelf, a final submit form or an atomic snapshot.

The following scopes are design proposals.

| Intended scope | Membership | Bytes and limitations |
| --- | --- | --- |
| Shelf | [p4 describe -S](https://help.perforce.com/helix-core/server-apps/cmdref/current/Content/CmdRef/p4_describe.html) for the selected shelf | Read shelf content in isolation. Shelves can be replaced under the same number. Record the actual bytes used. |
| Submission | [p4 files @=123](https://help.perforce.com/helix-core/server-apps/cmdref/current/Content/CmdRef/p4_files.html) selects files in that change. Verify submitted status since this selector also accepts shelves. | Read the selected depot revisions with [p4 print](https://help.perforce.com/helix-core/server-apps/cmdref/current/Content/CmdRef/p4_print.html). Record translation settings. |

Distinguish depot, client and local paths. Check active client ownership and scope mappings to the project. Handle moves and deletes as graph changes without reading removed files. Report unmapped files, missing required bytes and command failures separately from a verified empty change. Never run edit, sync, unshelve or submit to inspect a change.

Test two simultaneous changes, default membership, spaces, exclusions, moves, deletes and a newer local edit after shelving. For shelves and submissions define a base revision for unchanged manifests before claiming workspace-wide coverage. Validate tagged output and path handling in a disposable client before shipping.

## Lore

The wrapper contract for `status --short` is one status token (`A`, `M`, `?`, `??` or `D`), a separator and a workspace-relative path. Deletions are omitted. `diff --name-only` emits one entire path per line. Spaces and Unicode within names are preserved. Unrecognized statuses are errors. Both staged and changed checks read local files. Live studio wrapper compatibility remains unverified.

## Offline manifests

The [submission API](../crates/lintpile-vcs/src/submission.rs) distinguishes exact input, a local selection and an unsupported staged comparison. Git supplies exact input. Perforce and Lore supply local paths and refuse requests for exact submissions. A plain filesystem supports full scans and rejects historical comparisons.

An embedding application can pass two complete, trusted maps of relative paths to bytes to `Submission::from_manifests`. Use `config` to resolve proposed TOML and pass the same submission in `RunOptions::submission` with staged scope. The caller supplies its linter setup. This API accepts in-memory inventories. It has no CLI file format. Exporters must reject incomplete exports before construction because omission means absence. An empty byte vector represents an existing empty file. A failed blob read is an error.

Base and proposed IDs fingerprint ordered inventory entries. Git entries include path, mode and object ID. Offline entries include path and a content digest. Compare IDs within one representation. External policy inputs, tool versions and rule versions require separate records.
