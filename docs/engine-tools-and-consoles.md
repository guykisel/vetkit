# Engine evidence and console preflight

Research, 2026-12-23. Source inspection and public documentation only. No engine commandlet, console SDK or certification tool was run. See [studio extensions](studio-extensions.md) for private integration and [incremental build decisions](game-ci-research.md) for coverage requirements.

## Unreal tools beyond UnrealAssetStringify

For optional UE 5.9 editor exports and offline checks, see [redirector chains](unreal-redirectors.md), [Gameplay Cue providers](unreal-cues.md), [launch references](unreal-launch.md), [Enhanced Input](unreal-input.md) and [Blueprint Tick paths](unreal-widget.md).

Use the smallest artifact that answers the question. For a dependency check, start with registry evidence. For an object property, inspect that package. For a shipping size budget, measure staged content. The links below point to the Unreal 5.9 development snapshot inspected during this review. Discover tool availability per fork and revision.

| Question | Source and useful output | Important limitation |
|---|---|---|
| What uses this package? | [QueryAssetRegistry](https://github.com/UnrealEngine/UnrealEngine/blob/57158df66100894d30bfab1ef1050c8ca62b4707/Engine/Source/Editor/UnrealEd/Private/Commandlets/QueryAssetRegistryCommandlet.cpp#L74-L217) writes JSON with asset details and forward and reverse relationships grouped by package, searchable name and management. | Default scan scope can miss referencers elsewhere. The name lists do not establish hard versus soft edges. Prefer the explicit output file because stdout goes through engine logging. |
| Which assets have incompatible source versions? | [DumpAsset header scan](https://github.com/UnrealEngine/UnrealEngine/blob/57158df66100894d30bfab1ef1050c8ca62b4707/Engine/Source/Editor/UnrealEd/Private/Commandlets/DumpAssetCommandlet.cpp#L260-L372) reads saved and compatible engine versions from package headers and supports a scan report. | Engine version fields alone cannot resolve fork-specific serialization or custom versions. |
| What did the editor load? | [DumpAsset](https://github.com/UnrealEngine/UnrealEngine/blob/57158df66100894d30bfab1ef1050c8ca62b4707/Engine/Source/Editor/UnrealEd/Private/Commandlets/DumpAssetCommandlet.cpp#L512-L605) loads the package and emits object graph JSON with an optional [package-file block](https://github.com/UnrealEngine/UnrealEngine/blob/57158df66100894d30bfab1ef1050c8ca62b4707/Engine/Source/Editor/UnrealEd/Private/Commandlets/DumpAssetCommandlet.cpp#L130-L235) containing disk and header facts. | Loading requires the right project and plugins. Check for a missing block. Keep machine paths inside the studio. Compare with [standalone stringify behavior](unreal-cook-research.md#unrealassetstringify). |
| What changed in the content inventory? | [DiffAssetRegistries](https://github.com/UnrealEngine/UnrealEngine/blob/57158df66100894d30bfab1ef1050c8ca62b4707/Engine/Source/Editor/UnrealEd/Private/Commandlets/DiffAssetRegistriesCommandlet.cpp#L90-L125) offers CSV output. [DumpAssetRegistry](https://github.com/UnrealEngine/UnrealEngine/blob/57158df66100894d30bfab1ef1050c8ca62b4707/Engine/Source/Editor/UnrealEd/Private/Commandlets/DumpAssetRegistryCommandlet.cpp#L96-L154) produces paged text for inspection. | Compare equivalent registry types and targets. Prefer a versioned adapter to parsing arbitrary log text. |
| Which content grew? | [AssetSizeQuery](https://github.com/UnrealEngine/UnrealEngine/blob/57158df66100894d30bfab1ef1050c8ca62b4707/Engine/Source/Editor/UnrealEd/Private/Commandlets/AssetSizeQueryCommandlet.cpp#L48-L67) supports per-asset and per-class CSV from a development registry. | Compressed measurements need staging and may be unavailable on some platforms. Missing size is not zero. |
| Did incremental cooking match a clean run? | [DiffCook](https://github.com/UnrealEngine/UnrealEngine/blob/57158df66100894d30bfab1ef1050c8ca62b4707/Engine/Source/Editor/UnrealEd/Private/Commandlets/DiffCookCommandlet.cpp#L150-L229) compares two cook roots, including added, removed and modified packages. | Keep both runs on matching source, target and configuration. Compare sidecars and non-package products separately. |
| What does this configured build actually contain? | UBT [QueryTargets](https://github.com/UnrealEngine/UnrealEngine/blob/57158df66100894d30bfab1ef1050c8ca62b4707/Engine/Source/Programs/UnrealBuildTool/Modes/QueryTargetsMode.cs#L16-L46) identifies targets. [JsonExport](https://github.com/UnrealEngine/UnrealEngine/blob/57158df66100894d30bfab1ef1050c8ca62b4707/Engine/Source/Programs/UnrealBuildTool/Modes/JsonExportMode.cs#L14-L82) exports target JSON. | Distinguish target discovery from resolved build settings. Verify which fields the installed revision exports. |
| Can this worker build the selected platform? | UBT [ValidatePlatforms](https://github.com/UnrealEngine/UnrealEngine/blob/57158df66100894d30bfab1ef1050c8ca62b4707/Engine/Source/Programs/UnrealBuildTool/Modes/ValidatePlatformsMode.cs#L15-L90) reports platform validity and can include SDK versions. | This is a worker capability check. It cannot certify the game or validate package contents. |

### First integration to prototype

Create two small owned packages in separate directories, with one referencing the other. Query the target with a narrow scan and then with all relevant mounts covered. Capture scan scope, package identity, categories, status and JSON. Remove the reference and repeat. Compare the importer with an independent registry query. A narrow scan that misses the other directory must report incomplete reverse coverage. For a large studio depot, prefer one indexed snapshot per revision and use targeted queries to explain selected results.

Generate artifacts in a trusted engine job. Include engine revision, plugin set, producer version, source snapshot, target, scope, status and units. Reuse only matching data. An earlier successful cook can establish a baseline or guide investigation. It cannot prove the next cook is correct.

## Other engines and private forks

- [Unity BuildReport.GetFiles](https://docs.unity3d.com/6000.0/Documentation/ScriptReference/Build.Reporting.BuildReport.GetFiles.html) enumerates build outputs. A small editor integration can export normalized relative paths and sizes for a staging comparison. The [Addressables build layout](https://docs.unity3d.com/Packages/com.unity.addressables@2.2/manual/BuildLayoutReport.html) describes bundles, sizes, implicit assets and dependencies. Investigate repeated content by asset identity and delivery set. Some duplication is deliberate.
- [Godot ResourceLoader.get_dependencies](https://docs.godotengine.org/en/stable/classes/class_resourceloader.html) supplies dependency records with path and UID forms. [EditorExportPlugin](https://docs.godotengine.org/en/stable/classes/class_editorexportplugin.html) can observe export processing. Compare observations with the final package inventory because later steps can remap or remove content.
- An in-house engine can emit the same minimum facts through an existing asset database, build system or packaging tool. Keep engine-specific properties namespaced. A studio should never need to disclose proprietary formats to use shared graph checks.

## Console support in layers

**Common preflight.** Select an explicit platform profile, build configuration, locale, content variant and delivery set. Verify that the chosen worker has the declared toolchain, each required artifact has a producer, staged files exist with exact case, plugins match the target, and required startup content is available when needed. Compare manifest, localization and chunk membership against studio policy. Flag editor or development-only material only with a reliable classification. Keep budgets configurable and distinguish installed, compressed and memory sizes.

**Xbox and Microsoft GDK.** Microsoft publishes a [manifest overview](https://learn.microsoft.com/en-us/gaming/gdk/docs/features/common/game-config/microsoftgameconfig-overview?view=gdk-2610) and [schema reference](https://learn.microsoft.com/en-us/gaming/gdk/docs/reference/system/microsoftgameconfig/microsoftgameconfig-schema?view=gdk-2604). Select the corresponding local schema for the installed GDK and packaging mode. Check that MicrosoftGame.config has an executable entry, that selected executables resolve to staged files and that required ShellVisuals entries resolve to the intended resources. Compare the [package layout](https://learn.microsoft.com/en-us/gaming/gdk/docs/features/common/packaging/overviews/packaging-getting-started-for-console?view=gdk-2510) with the staged inventory when supplied. Respect conditional variants and distinguish PC GDK from console targets. Defer authoritative validation to the platform tools.

**PlayStation and Nintendo.** [Sony's partner process](https://sonyinteractive.com/en/news/blog/showing-your-game-to-playstation/) and [Nintendo's developer process](https://developer.nintendo.com/the-process) describe access to tools and documentation. Apply common checks using the studio's own inventory. Keep licensed schemas, SDK invocations, vendor-specific limits and detailed reports in separately versioned private packs on approved workers. External reporting should use only explicitly approved fields. Do not infer one console's limits from another.

**Engine prerequisites.** [Epic's packaging guide](https://dev.epicgames.com/documentation/unreal-engine/packaging-your-project) calls for a source build for console development. [Godot's console guide](https://docs.godotengine.org/en/4.5/tutorials/platform/consoles.html) describes SDK and export template requirements. Accept verified studio-provided builds and porting partners' toolchains as inputs. Do not require every workstation to have the SDK.

**Example release decision.** A startup map references a localization bundle assigned only to optional content. If the profile requires that locale at first launch, show the map, dependency path and delivery rule. If the install order is unknown, report missing evidence. Passing inventory checks, an official validator passing, and device certification are separate outcomes. Keep hardware testing for runtime behavior such as suspend and resume, users, storage and controllers.

## Preflight a device profile hierarchy

UE 5.9's `DeviceProfileManager` treats circular ancestry as fatal when creating a profile. Before boot, give `lintpile check` a UTF-8 file named `<target>.resolved-deviceprofiles.ini` from your build's configuration resolution step. Include the effective parent assignments for **one target**. For example, `Handheld.resolved-deviceprofiles.ini`:

```ini
[Portable DeviceProfile]
BaseProfileName=Mobile
[Mobile DeviceProfile]
BaseProfileName=Portable
```

`unreal/device-profile-cycle` reports the actual loop and assignment lines. Change the second parent to an independent root to break it. The check uses the Unreal INI pack, exact profile names and the last plain assignment; blank parents end a chain. Supply canonical section names and unescaped names, without trailing comments. Syntax errors prevent graph analysis; unresolved array operations and absent parents stop traversal. A clean result cannot prove that all profiles were supplied.

Do not rename a raw `DefaultDeviceProfiles.ini` or combine unrelated platforms. An override can break a cycle. The check does not attempt to reproduce engine layering or determine which profile a device selects. On a known-good build, compare a parent with the non-shipping console command `GetIni "DeviceProfiles:Portable DeviceProfile" BaseProfileName`. Never boot a cyclic fixture to test this check.
