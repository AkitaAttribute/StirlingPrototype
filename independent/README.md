# Independent memory runtime

This is a native execution subsystem, not a renamed Darner build. The hot path is explicit CPU-store and GPU-operation events. Memory is physical-page indexed; guest mapping and alias resolution must occur before the event API. The application owns event serialization; there are no speculative worker threads or maintenance timers.

- The CPU journals the first write to each physical page. Further writes update its authoritative shadow, without adding another transfer record.
- Flush produces one record per distinct dirty page. A GPU compute shader copies the packed records to the persistent default-heap arena, up to 2048 pages per dispatch.
- Three persistently mapped staging slots own their contents until native fence completion. Queue ordering handles GPU-to-GPU dependencies; CPU waits occur only on staging reuse or explicit readback.
- GPU-written pages become GPU-owned. Their CPU shadows are discarded. CPU reads and partial CPU overwrites acquire exactly the affected page; a full overwrite does not need a readback. CPU changes are not widened across GPU-owned data without first acquiring the page.
- There is no full-heap iteration on flush, idle scan, per-range D3D12 upload command, descriptor creation for transfer operations, or routine GPU-to-CPU copyback.

The synthetic workload models the count of 262,117 ranges seen in the user log, using 32-byte stores spread over 8192 pages. This is not the actual game's memory trace. It reduces the initial transfer records to 8192 (32x fewer) and native scatter dispatches to 4; it increases transfer payload to 32 MiB, which must be measured against real data locality. A randomized byte-array oracle and native D3D12 readback verify correctness. Native timings include validation work, not only rendering and not whole-process game CPU use.

Limitations: 32-bit physical arena addresses, serialized producer interface, whole-page GPU XOR contract only, no guest VM or write interception, no Xbox shader/graphics/HLE path, no persistent title descriptor directory, and no real game workload trace. Production integration requires these components and correct CPU/GPU access interception. It is unsafe to assume unobserved guest stores are clean. WARP cannot establish performance on RTX hardware. No gameplay build is produced by this commit.
