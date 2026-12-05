# StirlingPrototype

Independent graphics-memory compatibility research for Windows x64, Intel CPUs and NVIDIA GPUs.

Download the single executable from a successful Actions build, place it alongside the executable in your own game directory, and double-click it. No arguments, environment variables or alternate builds are required. Startup and runtime logs named stirling-*.log are written beside StirlingPrototype.exe automatically. The ten most recent Stirling logs are retained; logs from other programs are not rotated.

The performance overlay starts visible. Press F3 in the game window to hide or restore it. It shows rendered FPS, frame time, 99th-percentile frame time, 1% low FPS, CPU and GPU timing, memory usage, shader compilation, and frame-generation information. Tail metrics use the last completed reporting window; they are also written to the normal runtime log.

The runtime uses a pinned Darner dependency with an independent source overlay and automatic adaptive transfer pacing. Existing Stirling C++ memory and native Direct3D 12 validation remain separate compatibility gates while the live renderer is migrated. Runtime execution and performance have not yet been verified with a title or physical NVIDIA hardware.

For independent C++ prototype tests:

    cmake -S . -B build -A x64
    cmake --build build --config Release
    ctest --test-dir build -C Release --output-on-failure

The CMake output is a diagnostic executable, not the game runtime. The Actions artifact is the integrated runtime only.

See [runtime integration](docs/runtime-integration.md) and [compatibility contract](docs/compatibility.md).
