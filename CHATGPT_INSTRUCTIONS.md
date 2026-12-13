# ChatGPT / coding-agent instructions

## Mandatory preflight: branch and workflow ownership

These are standing user requirements, not optional recommendations. They override historical entries and inherited upstream workflows. Before modifying source, tests, or CI:

1. Resolve the exact remote HEAD of the branch the user most recently designated. The current playable branch is `critical-path-renderer`; `event-driven-renderer` is historical, not the default target. Do not select a branch from an old log or historical note. If the user designates a newer branch, use it and update both instruction files.
2. Inspect the live workflow and recent runs for both the playable branch and `performance-regression-tests`. Verify the actual job and step definitions, not just the names of the artifacts.
3. Apply runtime changes on the designated playable branch first. Synchronize changed runtime source (including embedded unit-test source) into `performance-regression-tests` without overwriting its dedicated harnesses or unrelated work; check divergence before updating it. Do not merge the test branch back into the playable branch or force-push either branch.
4. Playable workflow: `.github/workflows/direct-runtime.yml` compiles the Windows release game executable, stages it, optionally checks `--help`, and uploads only `dist/StirlingPrototype.exe`. No test job, `cargo test`, `rustc --test`, CMake/CTest contract, WARP test, replay, benchmark, test artifact, or dependency on a regression job is allowed. Preserve the release performance settings unless the user requests a change.
5. Test workflow: `.github/workflows/performance-tests.yml` runs exclusively on `performance-regression-tests` (including PRs targeting it). Put every automated regression, correctness, performance, WARP, replay, synthetic and contract test here, with measurement artifacts. Do not require those jobs to complete before the playable executable is available.
6. Before pushing, verify the playable workflow has zero test execution steps and an executable-only artifact; verify the regression workflow exercises the corresponding current runtime code. After pushing, check both remote HEADs and the actual run/step status. A pending test is not a pass. Do not restart an active build unnecessarily through repeated pushes.

The playable build and regression suite must remain separate even when a task explicitly asks for new tests.

## General development instructions

Before beginning work, read [WORKING_HISTORY.md](WORKING_HISTORY.md) in full, check the current HEAD of `critical-path-renderer` (or the newer branch explicitly requested by the user), and check the latest CI results. Read applicable `native-runtime/AGENTS.md` instructions when modifying runtime source (technical and asset-policy rules apply; the inherited upstream PR/issue workflow is not the workflow for this independent fork). The working history is a handoff, not proof of current state; verify important assertions against source, CI and logs.

Work directly in `native-runtime/`, not the retired upstream overlay. Prioritize meaningful CPU elimination and actual playable integration. Make changes in the active branch using reviewable commits, preserve unrelated work, and validate correctness in automated tests. Never present an isolated benchmark, successful build, or unverified result as a completed gameplay performance improvement. Separate cumulative CPU thread time, wall-clock frame time, GPU wait time, GPU list execution time, and memory occupancy. Preserve GPU resource lifetime guarantees, unknown bindless accesses and guest coherence. State remaining blockers and any unverified assumptions.

After substantive work, append dated entries to WORKING_HISTORY.md with commit/build references, exact changes, verification, regressions, measured results, remaining limitations and next work. If CI is still running, record that status rather than inventing a pass. User preference: professional, concise, no emoji, no tracking suffix on links. Do not ask the user to repeat details already recorded. 

For each architectural replacement, audit the previous implementation and note any optimization that is retained, superseded or bypassed. Add live-path coverage or telemetry, not just an isolated contract. The current performance objective is sustained >30 FPS before capping; prioritize critical-path wall time and frame tails, not lower CPU occupancy alone.
