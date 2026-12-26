# Did the build reuse stale output?

A shader profile can change without a source edit. A cooker can be replaced at the same path with the same version string. Check whether the **delivered bytes** changed as expected, not just whether the build succeeded or reported a hit.

Save one trusted trial per action and output as `cook.lintpile-build-trial.json`. Run `lintpile check --require-source cook.lintpile-build-trial.json` with the `arch` pack enabled. The suffix opts in; Lintpile reads the record, never runs the build or opens referenced artifacts.

```json
{
  "version": 1,
  "complete": true,
  "factor": "profile",
  "decision": {"kind": "hit", "seed_key": "k1", "warm_key": "k1"},
  "seed":   {"context": "shader1", "input": "a", "producer": "run1", "output": "x"},
  "warm":   {"context": "shader1", "input": "b", "producer": "run1", "output": "x"},
  "clean":  {"context": "shader1", "input": "b", "producer": "run2", "output": "y"},
  "repeat": {"context": "shader1", "input": "b", "producer": "run3", "output": "y"}
}
```

This example reports `arch/stale-build-reuse`. The warm request received the old bytes even though two independent builds of the new profile agreed on different bytes. After including the profile in the key, a miss followed by execution should produce `"decision": {"kind":"executed"}` with a new warm producer (`run4`) and output `y`. That trial is quiet.

## Collect comparable evidence

1. Start from a clean successful execution (`seed`). Change exactly one `factor`: `profile` (selected settings) or `tool` (resolved executable content). Repeat with reuse enabled (`warm`). Force two independent fresh executions (`clean`, `repeat`) with the changed input, isolated output directories and no local or remote reuse.
2. For each request, record `context` identifying the action, target, source, other inputs, arguments and output slot, excluding the tested factor. Record `input` for the **requested** factor, `producer` identifying the execution that actually produced the returned artifact, and `output` identifying its bytes. Use stable opaque identifiers, not paths, version strings, raw environment values or secrets. The short tokens above stand for trusted identities, for example content digests. Do not infer producer identity from byte equality.
3. Get the warm decision from producer or scheduler evidence. For `hit`, require an observed lookup and matching effective seed and warm keys in the same cache namespace. For `{"kind":"skipped"}`, verify the scheduler retained the seed artifact without executing the producer. For `{"kind":"executed"}`, verify a new execution, including a miss or bypass. A scheduler skip is **not** a cache hit.
4. Set `complete` only after verifying all four observations, trace coverage and isolation. A changed context, unstable clean results, unsupported format or inconsistent provenance yields `arch/invalid-build-trial`, not a stale-output claim. A matching warm output is quiet even when a change did not affect the bytes. Treat a missing report as a separate CI collection failure.

For a Cargo cooker, capture an independent invocation marker in the build script. Compare the generated asset from a reused target directory with two fresh targets. Watching `cargo::rerun-if-env-changed=COOKER` tracks the path variable, not replacement of the executable at that path. Test `cargo::rerun-if-changed` on the resolved executable with a later modification time. Cargo freshness is timestamp-sensitive; this does not cover preserved timestamps or establish a remote cache key.

The check trusts the exporter and cannot prove determinism, authenticate a trace or identify which key component is missing. Keep the action log and artifact inventory for investigation. No inference about other targets or inputs follows from a quiet trial.

## Reproduce a local scheduler skip

From a trusted checkout, [the offline experiment](../experiments/build_trial.py) compiles only its own small Rust cooker and generated fixture in a temporary directory. Use a shell that redirects stdout as UTF-8, for example PowerShell 7.4+ or Bash:

```sh
mise exec -- python experiments/build_trial.py tool > untracked.lintpile-build-trial.json
mise exec -- python experiments/build_trial.py tool --tracked > tracked.lintpile-build-trial.json
mise exec -- cargo run --locked -q -p lintpile-cli -- check --require-source untracked.lintpile-build-trial.json tracked.lintpile-build-trial.json
```

On Cargo 1.100.1 the first trial reproduces stale reuse; the second watches the executable and stays quiet. Substitute `profile` for `tool` to test a caller setting with and without a rerun declaration. The fixture always checks an unchanged rebuild first. Cargo reports the script output directory even when reusing it, so the script also records an invocation marker outside the generated asset. Only the controlled fixture uses `context: fixture`. Real records must establish matching inputs independently. Keep examples out of routine scans after testing.
