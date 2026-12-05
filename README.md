# StirlingPrototype

Independent Windows x64 graphics-memory compatibility research targeting Intel CPUs and NVIDIA discrete GPUs. A guest-level trace contract, byte-array reference model, ownership-based backend and native Direct3D 12 validation are implemented. This is not yet a game launcher.

## Build

    cmake -S . -B build -A x64
    cmake --build build --config Release
    ctest --test-dir build -C Release --output-on-failure

The single distributable is build/Release/StirlingPrototype.exe.

    StirlingPrototype.exe --self-test
    StirlingPrototype.exe --generate-trace compatibility.stir
    StirlingPrototype.exe --replay compatibility.stir
    StirlingPrototype.exe --native-replay compatibility.stir
    StirlingPrototype.exe --hardware-test

The hardware mode requires Intel and NVIDIA. It exercises real DMA, GPU-local arenas, batched uploads, compute shaders, indirect dispatch, a texture UAV, GPU-side cross-queue dependencies, and a golden-image raster/depth/mip test. The software gate and D3D12 WARP validation run without a discrete GPU. WARP is used only as a test adapter in the same executable, not as a supported game target. A hosted CI pass is not evidence of hardware or game compatibility.

See docs/compatibility.md for the implemented contract and integration boundaries.
