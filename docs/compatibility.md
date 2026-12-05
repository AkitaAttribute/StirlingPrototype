# Compatibility contract

Observable bytes, physical-page identity, guest address mappings, resource lifetime and explicit synchronization order are the contract. Host pointer values and allocation layout are not. The canonical byte-array model is independent of the ownership implementation.

## Current validation

- CPU and GPU partial/full writes, ownership transitions, no eager return and no redundant synchronization.
- Aliases, remapping, page reuse, failed accesses, overflow and a deterministic three-queue dependency model.
- 100,000 seeded differential operations and 12,000-page / 60,000-write synthetic stress workload.
- Versioned guest-operation capture/replay with explicit observation records and bounded decoding.
- Native Windows write-watch detection for controlled, CPU-owned allocations.
- NVIDIA D3D12 hardware checks: physical aliasing, default-heap arenas, triple-buffered upload batches, GPU-side cross-queue fences, compute shader dispatch, indirect dispatch, UAV descriptors, texture writes, indexed rasterization, mip selection, depth and scissor golden-image comparison. The same D3D12 contract is also tested in CI using WARP. That verifies API behavior, not NVIDIA performance or compatibility.

## Trace integration

src/capture.hpp exposes a producer API. The producer is expected to call it before the guest graphics API decides how to implement the operation, and capture independent observations from the reference runtime. STIRTRC1 is little-endian: eight ASCII signature bytes, a uint64 event count, then events consisting of a uint8 opcode, three uint64 operands, uint64 payload length and payload bytes. The numeric opcode definitions live in src/trace.hpp. Trace files are external to the repository. The current event set covers canonical memory, aliasing, bound linear views and a deterministic XOR dispatch. It does not represent the full Xbox command vocabulary.

## Native memory engine

The hardware smoke path suballocates 4 KiB slots from 16 MiB default-heap buffers. Uploads record into a ring of three 4 MiB upload contexts. Each context owns an allocator and fence ticket; reuse waits only when its own ticket is incomplete. Reads submit outstanding writes before copying to a readback buffer. GPU read operations in the software suite are simulated observations, not native shader operations. The independent native compute test issues a copy, compute and copy submission with queue waits instead of CPU waits.

The write-watch adapter is only suitable for controlled CPU-owned allocations; its current implementation is not safe for mixed CPU/GPU writes to the same page or arbitrary concurrently executing guest code. Guest trace XOR dispatch now runs on the native arena with byte-granular shader masks; the broader compute/texture test remains separate. Other trace GPU operations still use diagnostic transport rather than a complete native command translation backend. The trace interpreter is synchronous and its barrier currently marks an observation boundary rather than generating a native resource barrier.

## Integration gates

- Integrate a guest API capture producer with an existing working runtime. Real reference captures, the actual title ABI and a complete shader translation path are not included.
- Extend the trace vocabulary to real command lists, indirect arguments, descriptor heaps, texture formats, mips, tiling, pipeline state, ray tracing and queue fences.
- Connect native execution with ownership and enforce versioned resource lifetime, safe concurrent guest-memory faults, GPU-side dependencies, batched readback and eviction.
- Compare both backends against representative gameplay captures and independent expected outputs for known defects. Measure CPU submission, GPU idle time, PCIe traffic and low-percentile frame rates.
- Require hardware and real-title validation before claiming a playable runtime.

The reference game runtime, its loader and its source are not distributed with StirlingPrototype.
