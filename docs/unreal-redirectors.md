# Check Unreal redirector destinations without modifying assets

After a content move, an old object path can legitimately redirect to the new asset. Use `unreal/redirector-chain` to review **registry objects**, not every package that mentions the redirector class. The separate `unreal/uasset-object-redirector` header check describes imports; even an import with class `ObjectRedirector` is not evidence that this package exports one. INI Core Redirects are a different mechanism.

## Capture a trusted UE 5.9 editor snapshot

Use a disposable copy with the required feature mounts available. Save a plan outside the scan directory. Mount names are the first package path component without slashes, not folder names on disk:

```json
{"revision":"build-42","mounts":["Game","Pack"],"complete":true}
```

Only assert `complete` for fully synced, mounted **loose editor content** with a fresh on-disk registry. Exclude optional mounts or set it to false for partial checkouts, uncertain coverage or virtualized package layouts. Partial captures are validated but do not produce chain warnings. Do not use this as evidence of staged or cooked availability.

In PowerShell set `$editor` to UnrealEditor-Cmd.exe, `$project` to the absolute .uproject path, `$scratch` to a new private directory and `$revision` independently from the project build:

```powershell
$env:LINTPILE_REDIRECT_PLAN = (Resolve-Path ./redirect-plan.json).Path
$env:LINTPILE_REDIRECT_REVISION = $revision
$env:LINTPILE_REDIRECT_OUTPUT = Join-Path $scratch 'moves.unreal-redirectors.json'
$script = (Resolve-Path ./scripts/export_unreal_redirectors.py).Path
& $editor $project -unattended -nop4 -nullrhi -run=pythonscript -EnablePlugins=PythonScriptPlugin "-script=$script"
if ($LASTEXITCODE -ne 0 -or !(Test-Path $env:LINTPILE_REDIRECT_OUTPUT)) { throw 'Export failed' }
Push-Location $scratch
try { lintpile check --vcs none --no-cache --require-source } finally { Pop-Location }
```

The script refuses overwrites. Verify the JSON was selected. Re-export each build: disagreement with the plan revision is invalid, but replay of an entire old file cannot be detected. No Unreal installation is needed for the offline scan.

## Interpret the findings

Version 1 contains `engine`, `revision`, `plan`, `redirectors`, `objects` and `missing_packages`. Each redirector records its full `path` and the `DestinationObject` tag as `destination` (`path` and `class`, or explicit null for Unreal's `None`). A missing tag stops export. Keep every object, including generated classes and default objects that share a package. `objects` gives the exact path and class of observed non-redirector destinations.

- A cycle shows actual links back to the starting object, once per cycle. A chain joining another path is not a cycle.
- The check reports a null destination or a link to a package explicitly listed as missing. The exporter requires both an empty registry package query and absence of the loose package files under a resolved mount. A missing object row alone is **unknown**, particularly for generated classes. Out-of-scope destinations are not missing.
- A terminal class disagreement compares the serialized class path with the current registry class. Check class renames and redirects; this is not a runtime cast test.

Review the affected object in the editor and inspect its referencers before deciding on a repair. Unreal's [Fix Up Redirectors and ResavePackages](https://dev.epicgames.com/documentation/en-us/unreal-engine/asset-redirectors-in-unreal-engine) can resave referencing packages and remove redirectors. This check neither performs those operations nor recommends deleting a redirector. A broken link alone does not establish that gameplay still uses it.
