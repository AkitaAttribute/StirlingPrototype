# StirlingPrototype development progress

Last updated: 2026-12-07

## Scope and baseline

Continue the event-driven renderer migration from db02738a783afe820a5970f3e60f11e90c3f4f18. Preserve main, the pinned Darner dependency, and existing shader/PSO cache identities unless a shader ABI migration requires a deliberately versioned change. Do not claim gameplay correctness from source inspection.

## Implemented in this pass

| Area | Implementation | Status |
| --- | --- | --- |
| Texture invalidation | Publish bounded page notifications from completed CPU writes, DirectStorage/stream writes, kernel-write scope completion, GPU materialization's journal write, and new physical views. Existing alias resolution and overflow recovery remain. | Integrated; unobserved native stores still require conservative checking. |
| Buffer synchronization | Replace the hashed global generation table with exact-address generations inside each sparse 1024-page epoch leaf. Maintain 32-page generation bounds before publishing each page's epoch. Skip unchanged groups in all_within, collect_after, and any_after; retain exact per-page evaluation for dirty groups and existing visibility admission. | Integrated; no claim that unknown writes are now observable. |
| Demand-driven GPU readback | Serialize ownership-directory publication, bit updates and retirement. Cancel rejected ownership entries before releasing their block lock, so a fault waiting on an old Arc does not read back rejected GPU work. Retire only matching owner entries. | Integrated; experimental opt-in remains. |
| Descriptor virtualization | Existing exact descriptor identities, lease sharing and native fence retirement retained. | Not implemented in this pass: shader/root-signature ABI and descriptor heap virtualization. |
| State-change command translation | Existing root-kind-aware command memo retained. | Unchanged in this pass. |

## Commits

- 2fcd39ff907143efd0e54a09bffba4528254b8f0 — stage new primitives.
- 52f860a255d2bfce00887b718099198aa0689c30 — stage compatible helper implementation.
- 28f9a37ab26e980a3bb71486ac31471bdd1bc578 — integrate sparse generations and completed-write notifications into live upstream overlay.
- a8d7bd0e19b73f7cdb0a5c073788dccdeb223d51 — remove obsolete global generation table.
- 155b194c730243125fa0421acfc99ac9b27c1144 — remove temporary staging file.
- a756da2b7725eb4759eb588814097374f9da14e0 — serialize GPU ownership publication/retirement and cancel failed admission.

## Validation

- Checked 13 existing watch/inplace single-line overlay anchors and 13 new anchors against the pinned upstream source, in application order.
- Checked four existing GPU ownership anchors and six new anchors against the pinned upstream source, in application order.
- Added standalone generation-group and bounded range tests; added live PageEpochs differential regression across group and leaf boundaries, comparing collect_after, any_after, and all_within against exact page results.
- The local environment cannot resolve github.com for a git clone and lacks Rust tooling; Windows D3D12 compilation and test execution were not performed. GitHub reported no push workflow runs or combined status checks for a756da2 when checked.
- No title execution, GPU capture, FPS, or visual correctness result is claimed.

## Outstanding completion gates

1. Descriptor virtualization: inspect shader resource indexing and root-signature ABI; design an exact logical-to-physical descriptor mapping, fence-stamped residency, and binding changes that remain correct across heap pressure, dynamically indexed ranges, CBV/SRV/UAV and sampler bindings. Version any changed persistent shader/pipeline ABI. Test heap exhaustion, concurrent lists, descriptor replacement and shader-visible indexing before declaring complete.
2. Demand-driven readback: upstream read_back restores guest protection before merging bytes, permitting an untrapped concurrent CPU read of stale or partially published data (the upstream concurrent-fault test documents the race). A separate writable mapping or an equivalent synchronized backing design must permit publishing while all guest views remain inaccessible. Validate mapping lifetime, all aliases, copy/fence failures, CPU writes during ownership, overlapping shadows, deferred submissions and other non-faulting access paths. Do not enable by default or expand admission until these gates are met. Existing opt-in and eager rejection paths remain.
3. Texture invalidation: confirm producer coverage for direct CPU stores, kernel bypass writes and GPU/placed writes. Guard-open events alone do not prove a subsequent store was observed. Validate alias remapping and notification overflow in a real title before eliminating fallback checks.
4. Buffer synchronization: generation shortcuts operate on observed epochs only. Prove visibility of all writes and preserve ordering across journal snapshots and mappings before eliminating write-watch/guard fallback.
5. Build and test the actual overlay on Windows; run upstream and Stirling regression suites. Compare identical gameplay route and shader cache state on target hardware. Maintain shader cache compatibility unless an explicitly versioned descriptor ABI change is needed.

## Current assessment

Partial implementation only. No default lazy-readback enablement, complete descriptor virtualization, or removal of unobserved-write safeguards. Main and existing shader cache identities are unchanged.
