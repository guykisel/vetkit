# Architecture checks for game projects

The most useful report explains what a change made harder. For example, a UI edit now requires installing the editor on the headless test worker. Show the first new dependency that caused this, the affected target, and the smallest way to restore the boundary. Keep independent questions separate. A low coupling score cannot compensate for a missing shipping library.

## What works today

The [architecture pack](../crates/lintpile-arch/src/lib.rs) checks direct forbidden dependencies, scoped forbidden imports, cycles, normalized cumulative component dependency and dependency stability. The last two are structural indicators. They cannot tell whether a particular feature is easy to change. See the [workspace policy](../lintpile.toml) for working examples.

For build dependencies, [compare recorded reuse with clean builds](build-cache-trials.md) after changing a tool or profile. This requires an explicit trial, not just the source of a build script.

The following cases use uncached checks against synthetic Build.cs files. Shared always declares a private dependency on UnrealEd. The policy forbids Game from depending on UnrealEd. Each row replaces the entire Game file. These are extraction probes, not compilable modules. Only architecture results are shown.

| Game declaration | Observed exit and result | Interpretation |
|---|---|---|
| `PrivateDependencyModuleNames.Add("UnrealEd");` | 1, forbidden dependency | Direct policy works |
| `PrivateDependencyModuleNames.Add("Shared");` | 0, no architecture finding | Indirect reachability needs a separate policy |
| `// PrivateDependencyModuleNames.Add("UnrealEd");` | 0, no architecture finding | Comments do not create edges |
| `if (Target.bBuildEditor) PrivateDependencyModuleNames.Add("UnrealEd");` | 1, forbidden dependency | An unconditional ban catches this. A shipping-only ban needs target evaluation |

The [Build.cs reader](../crates/lintpile-arch/src/build_cs.rs) uses the C# syntax tree, not a search for quoted text. It records the first literal location for each name added with `Add` or `AddRange` on public, private and dynamically loaded module lists. It skips literal inactive `if` and preprocessor branches. Unknown target conditions keep both possibilities. It does not evaluate variables, helpers, string escapes or computed module names. These checks never execute the build script.

Selecting a module manifest brings in unchanged manifests allowed by workspace filters. In the [scoped cycle regression](../crates/lintpile-cli/tests/regression.rs), editing B closes a cycle with unchanged A. The report names A, counts only B as scanned and omits an unrelated cycle. Git staged checks read both manifests from the index. [Execution](architecture.md#execution) describes the scope and policy inputs.

The graph applies `workspace.max_text_read_bytes` to Cargo, Unity and Unreal manifests, including unchanged inputs. A file exactly at the limit is eligible. A larger file contributes no edges, not even those visible in a valid prefix. Check [source coverage](cli.md) before treating silence as success. Cycles and boundary violations supported by the remaining edges can still report, but graph-wide coupling and stability metrics are withheld when a required manifest exceeds the limit. The limit governs text analysis, not Git's temporary snapshot size or the total memory used by a scan.

With a valid [Unity target](architecture.md#project-discovery), the module graph skips `.asmdef` files below folders ending in `~` under the project root's `Assets/` and `Packages/`. [Unity ignores these folders during import](https://docs.unity3d.com/6000.0/Documentation/Manual/SpecialFolders.html#hidden-assets). `Source~/` is ignored, but `Source~Copy/` and `Editor/` are not. Without a Unity target, architecture checks treat assembly definitions as ordinary manifests. This filter does not exclude files from text rules or resolve player-specific assembly constraints.

Coverage still depends on the checkout, filters and parser. Unreal public, private and dynamically loaded names collapse into one set. Unity assembly references are read verbatim without resolving GUIDs. Cargo skips optional dependencies and merges build dependencies with ordinary dependencies. Renames and target tables need resolution. Treat unresolved references and missing inputs as unknowns.

For a [future change review](research/static-analysis.md#compare-two-snapshots), distinguish a newly added edge from an existing violation that moved lines. If the base lacks an intermediate manifest, report the gap before attributing the path to the change.

### Generated manifests in a cycle

Keep imported assembly definitions in discovery even if a generator owns them. For example, generated A references generated B, B references editable C, and C references A. To check C locally without running file rules or fixes on A and B, select C:

```console
lintpile check Assets/Runtime/Editable.asmdef --format json
```

The [three-member regression](../crates/lintpile-cli/tests/regression/staged.rs) counts one scanned file and reports the same cycle as the full check. A remains the primary location because the group is sorted by assembly name. Read **all** related locations: C comes after B. Group membership does not identify the edge to change. If generated output needs correction, change the generator or its inputs.

Also run `lintpile check --staged` for a Git submission. A change to A alone can close the cycle. Staged checks use the index for all three manifests and can report file warnings on A because it is now selected. Do not drop generated changes or filter out findings by primary path alone. A workspace exclusion removes graph evidence, switching off a rule affects editable files too, and a baseline can hide the entire cycle. None of these controls identifies who owns the output.

## First three checks to build

### 1. Can the intended target stand alone?

Let projects name roots such as ClientShipping, DedicatedServer, Editor, OfflineTutorial and HeadlessTests. Declare forbidden destinations and allowed interfaces per root. Keep direct bans available independently. A UI layer may use a storage interface while the client is still forbidden from including a particular platform SDK anywhere.

For each selected target, follow only applicable edges. Carry the language, module or asset identity, reference kind, source location, target condition and evidence origin across adapters. A compiler include, a build tool, a runtime load and a hard asset reference have different consequences. Private linkage alone does not settle whether code ships. Prefer evaluated build records for arbitrary C# conditions. Never execute an untrusted build script to lint it.

Report one deterministic shortest path per violation. Compare with the base graph to highlight the new edge even when the forbidden endpoint is unchanged. Analyze the whole relevant graph before filtering reports to a change. Test with diamonds, cycles, duplicate names, mutually exclusive platforms, unresolved edges and an unchanged middle node.

**Example** — Linux server reaches GameUI through a shared inventory module. Point to the new UI dependency and suggest moving the presentation mapping into the client. If the server never selects that branch, stay quiet. If the condition is unknown, request target evidence.

Precedents include [Import Linter's indirect independence checks](https://import-linter.readthedocs.io/en/stable/contract_types/independence/), [Unreal module visibility](https://dev.epicgames.com/documentation/en-us/unreal-engine/unreal-engine-modules) and [Unity assembly settings](https://docs.unity3d.com/6000.0/Documentation/Manual/class-AssemblyDefinitionImporter.html).

### 2. Can a developer run a meaningful test cheaply?

Designate a small subset of modules such as combat maths, inventory pricing or replay simulation. Check for dependencies on rendering, editor services, live accounts, wall clocks, global randomness and real storage. Permit approved adapters for time, randomness and storage. Use symbol resolution before blocking. A method named Now alone is weak evidence. Unity's No Engine References setting is useful evidence for deliberately isolated assemblies.

Make the test promise measurable. Compare expected suites with discovery and execution reports for the same target, revision and configuration. Distinguish a missing report, zero discovered cases, all skipped, failures and a passing suite. A green process exit can coexist with zero executed tests. Run a small offline test target to verify isolation. Keep real engine integration tests in their own lane.

### 3. Can we deliver the product without the development checkout?

Before cooking, compare declared startup maps, localization catalogs, configuration files, native libraries and required chunks with staging rules. Model base install, optional DLC, remote bundles and server targets separately. A required file excluded by an exact rule can fail early. Dynamic paths with incomplete evidence need review.

After staging, compare the same requirements with the actual file inventory for the same build. Flag missing required files, test fixtures accidentally included in release, and an offline startup path that requires optional content. Follow with a clean-machine launch test. File presence cannot establish loadability.

| Engine | First useful evidence | Example |
|---|---|---|
| Unreal | [RuntimeDependencies and staging](https://dev.epicgames.com/documentation/unreal-engine/integrating-third-party-libraries-into-unreal-engine) plus a target receipt | A plugin links locally but its required runtime library has no staged destination |
| Unity | [Addressables Analyze](https://docs.unity3d.com/Packages/com.unity.addressables@1.21/manual/AnalyzeTool.html) and bundle layout | A common texture appears in multiple bundles. Review download cost and independent delivery before deduplicating |
| Godot | [Export filters](https://docs.godotengine.org/en/4.4/tutorials/export/exporting_projects.html) and the package inventory | The boot scene opens a JSON file excluded from the export |

## More checks worth trying

| Goal | Diagnostic and evidence | Guard against noise |
|---|---|---|
| Refactorability | A private implementation type appears in a public API. Show the exposed member and downstream consumers. Compare exported symbols before and after | Use a resolved public API, account for deliberate re-exports |
| Build time | A common public header gains a heavyweight dependency. Show newly affected translation units and historical compile time | Validate estimates against build traces. Reachability alone is insufficient to skip work or predict elapsed time |
| Understandability | A feature bypasses the documented entry point or imports another feature's internals. Show the supported facade | Require explicit ownership and entry points. Allow documented exceptions for tests and generated bindings |
| Maintainability | Two supposedly independent features repeatedly change together. Show changeset counts in both directions and representative changes | Use complete change groups from the VCS provider. Exclude bulk reformatting, generated code and release bumps. Keep advisory |
| Save and network compatibility | A stable field ID changes type or is reused. Compare against every supported released schema and check for a migration fixture | Separate source, wire and persistence policies as illustrated by [Buf's compatibility categories](https://buf.build/docs/breaking-checkers/). Run old saves through actual migrations |
| Content architecture | A menu acquires a hard reference to an entire level. Show the newly reachable assets and bytes from a matching content report | Separate hard and soft references. Avoid summing shared assets twice or claiming exact resident memory |
| Independent packaging | A plugin reads a sibling checkout or a vendored interpreter resolves only from the author's PATH | Build from an extracted archive with only declared inputs. Validate runtime search paths on each target |
| Policy health | A boundary matches no modules, an exemption has expired or a manifest silently stopped parsing | Explain missing platform coverage and partial checkouts before proposing deletion |

## Adoption and verification

Start with one important promise per project. Record existing violations and flag new ones using stable rule, root, target and destination identities. Show changed paths even when the destination was already reachable. Review exceptions with an owner, rationale and expiry. [ArchUnit's freezing rules](https://www.archunit.org/userguide/html/000_Index.html) provide a precedent for incremental adoption.

Run proposed checks against historical failures and clean changes in shadow mode. Record confirmed early catches, false alarms, unknown coverage, analysis time and the time between each potential finding and the actual failing CI step. Count saved worker time only when the failing work could actually have been avoided. Block on explicit, reproducible contract violations. Keep estimates and maintenance signals advisory.

For Lintpile itself, try two canaries. Verify that default rule libraries stay independent of the runner while standalone binaries may depend on it. Then extract a publishable archive into a clean location and verify its embedded rules without the workspace. These exercise both conditional dependency resolution and distribution completeness.
