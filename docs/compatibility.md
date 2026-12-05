# Compatibility contract, revision 1

Observable bytes, physical-page identity, guest address mappings, resource lifetime and explicit synchronization order are the contract. Host pointer values and allocation layout are not. The canonical model is deliberately independent of the ownership implementation. GPU-side reads in the software tests are observations; in the hardware smoke test they use a diagnostic readback. The ownership engine counts only transfers required for coherence, not diagnostic or simulated GPU operations.

## Existing gate

- CPU and GPU partial/full writes, ownership transitions, no eager return, no redundant synchronization.
- Aliases, remapping, page reuse, failed accesses and address overflow.
- Seeded 100,000-operation differential run and full final-page comparison.
- Three logical queues with fence dependencies and FIFO ordering.
- 12,000-page / 60,000-write synthetic stress workload.
- Optional NVIDIA hardware smoke test with a real D3D12 copy queue and Intel CPUID check.

## Scope

The current implementation is a memory contract prototype, not a guest API or renderer. Its software storage simulates shader writes. The hardware storage currently uses synchronous DMA copies, one default resource per physical page, and a single reusable staging pair. It is intended to prove data transport, not performance. The logical scheduler is not yet integrated with a native GPU command scheduler. The model assumes access is mediated by the API and is single-threaded; arbitrary native guest CPU accesses, concurrent fences, partial writes by shaders, and page faults are not yet implemented.

## Integration and release gates

1. Define a versioned guest-level trace format: physical allocations, alias mappings, CPU dirty data, resource views, descriptors, draw/dispatch inputs, barriers, queue fences and expected observation records.
2. Add a capture adapter at the guest API entry points and capture an existing known-working runtime; do not use translated host commands as the only reference.
3. Implement deterministic shader and descriptor tests, indirect arguments, texture views, tiled resources, GPU-generated geometry, and resource lifetimes; compare intermediate results as well as presented images. Floating-point and unordered atomic outcomes need semantic tolerances.
4. Replace per-page native allocations with suballocated arenas; batch transfers, track fence ownership per physical range, implement safe native CPU access detection and asynchronous GPU readback. Measure GPU idle time, CPU submission, PCIe traffic and 1% low frame rates.
5. Run the same trace against both working and candidate implementations, plus independent expected results for known defects. Do not promote the candidate based solely on the software oracle or hardware smoke test.
6. Validate actual gameplay captures and real hardware before claiming game compatibility.

Capture data should remain external to the repository; synthetic test inputs are generated in source.
