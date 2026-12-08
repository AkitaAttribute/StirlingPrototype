# Validation boundary

The game artifact is gated on the exact-run Rust packet differential tests and real D3D12 WARP execution of the identical HLSL shader used by the game runtime. The GPU test verifies 1500 packets spanning all supported lengths, nonzero header offsets, a partial workgroup, legacy pairs, and unchanged destination bytes. The independent ownership tests also remain enabled. The source-import workflow is no longer necessary: future builds read only the checked-in source.

Passing these tests and compiling the launcher are necessary but not sufficient. This does not measure title CPU time, verify title launch, or prove full resource ownership replacement. Test on the target title using identical gameplay and compare CPU milliseconds per rendered frame, process CPU time, frame timing, render errors and memory pressure. Do not call this a full replacement until these checks pass.
