# Runtime integration

The release workflow builds a single Windows x64 executable from a pinned upstream runtime plus Stirling's source overlay. The existing C++ reference model and native D3D12 tests remain separate build-time gates. They are not yet the live graphics backend.

Upstream dependency: [Darner and its contributors](https://github.com/tyr0nsur/Darner/tree/75441c1b5a84ecfe1592ec11eb3f789fc47c50ec), GPL-3.0-or-later; see its original license and third-party notices. No upstream README, comments, or game assets are copied into this repository. The pinned source and overlay provide the corresponding build inputs. Upstream runtime behavior, including its menu and API names, remains identifiable.

## First runtime milestone

The integration preserves the loader, HLE, title discovery, file and audio interfaces, shader translation, and existing renderer as a baseline. The output is intended to be placed next to the executable in the user-supplied game folder. Launch by double-clicking, with no additional arguments. Startup and runtime logs are saved directly beside the executable as stirling-*.log; only Stirling logs are rotated. Settings and caches remain separate under LOCALAPPDATA/StirlingPrototype. The upstream release notification is disabled. Hardware selection filters DXGI adapters by NVIDIA vendor ID, disallows fallback to a different device, and checks the Intel CPU vendor on runtime launch. No physical GPU or title is needed for the CI build, but they are required for gameplay validation.

## First live experimental change

The independent texture-prefetch budget is always active. The policy limits speculative transfer growth as outstanding staging approaches a high-water mark, preserves a small budget under pressure, and never raises the upstream request. There is no runtime policy selection switch. This is a testable hypothesis, not an established FPS improvement. The policy is not a replacement for the whole graphics backend.

## Performance monitoring

The built-in overlay is visible on startup and toggles with F3, using the existing focused-window key handler. The panel's half-second update cadence is retained. Its FPS measures title presents, separately from the frame-generation row. P99 and the reciprocal of the mean of the slowest one percent of rendered-frame intervals are computed from the existing sorted periodic meter samples, published atomically, and included in the normal log even when the overlay is hidden. No additional configuration or external overlay is required.

## Migration gates

1. Launch the integrated build with the actual user-supplied title; measure genuine rendered FPS, frametime percentiles, CPU submission and GPU idle time, committed RAM, VRAM and transfer volume.
2. Capture guest resource identities, access ranges, fences, lifetime and independent observations at the API boundary. Extend the existing versioned trace contract; do not derive the reference from the candidate backend.
3. Replace transfer ownership by resource class, initially linear buffers. Preserve alias identities, concurrent guest CPU writes, and queue completion. Retain fallback for unsupported classes and compare traces before enabling each class.
4. Migrate descriptors, textures, render targets, indirect commands and graphics queues to the independent backend after correctness and performance gates. Keep shader translation initially, then optimize it with shader-specific tests.
5. Compare identical save, route, shader-cache state, resolution, console profile and frame-generation settings. Gate every default change on correctness and measured performance. No benchmark or real-title result is claimed by the CI smoke test.

## Experimental renderer branch

The baseline remains main at c389b2f9c068a2fe2884cd5f74b4989d40b9d75c. The combined experimental profile is automatic on this branch. It deliberately tests a smaller dynamic descriptor reserve (262,144; 737,855 title slots), direct dynamic CBVs, cached list views, split submission without a separate present queue, GPU texture detiling and fill-ahead, coherent writes for noncoherent graphics memory, blocking texture remap reads, a longer upload-order wait, the existing exact wave64 lowering for the previously rejected compute program, the previously skipped face pass, and level-2 invariant shader handle hoisting. The existing write-combined no-back path remains because disabling it wholesale has a documented fault in the no-RT path. The heat-haze skip remains. Ray tracing remains at the user's existing setting.

Descriptor capacity is still bounded by the host heap; this is not a general bindless descriptor virtualization implementation. New overflow counts distinguish missing descriptors from mere declared heap capacity. Split submission, list view reuse, and the newly enabled wave64 shader may regress picture correctness; the baseline run used 606,265 title descriptors and did not establish actual overflow. GPU detiling may trade CPU time for GPU time. Test with identical save and resolution before judging performance. No claim of correctness or faster FPS until measured.

Preload marker identity is based on translator, GPU, driver, executable path and effective settings rather than executable bytes. This retains path-dependent NVIDIA driver cache semantics; replacing the executable in place without changing shader inputs should avoid unnecessary warmup, while changed settings may require a new preparation pass. This does not guarantee the driver retains its own cache. Existing content-based per-pipeline marks and resume are enabled. Cost-bounded worker chunks reduce process churn while prioritizing recorded expensive work; compile memory protections remain. Preload logs now go beside the executable. The new shader settings can require recompilation on the first experimental run.

## Regression-guided experimental changes

Indexed alias references and hash address lookup replace linear release scans in the independent C++ memory model; this is not yet the live ownership backend. The live runtime enables adjacent title copy joining, dirty journal batching, rehash run deduplication, parallel merge where supported, asynchronous preparation of the scatter pass and an independent upload queue for immutable sends of at least 8 MiB. The latter can increase VRAM and transfer volume. The snapshot recording path coalesces only adjacent source/destination ranges of a single resource, with telemetry of commands eliminated. No reordering or gap merging. Texture admission now uses cached memory headroom and current commit estimates, proportional limits and gradual staging penalties, retaining independent allocation failure and growth gates. It is not yet a completion-rate feedback controller. Critical admission remains bounded. These experiments require gameplay and actual hardware validation.
