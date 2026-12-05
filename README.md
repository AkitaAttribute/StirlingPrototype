# StirlingPrototype

Independent graphics-memory compatibility research for Windows x64, Intel CPUs and NVIDIA GPUs.

The release workflow now integrates a pinned Darner runtime dependency with an independently maintained source overlay. Existing Stirling C++ memory and native Direct3D 12 validation remain separate compatibility gates while the live renderer is migrated. The first experimental live feature is adaptive transfer pacing; the default rendering path is still the upstream baseline.

Download the single executable from a successful Actions build. Place it alongside the executable in your own game directory. Runtime execution has not been verified with a title or physical NVIDIA hardware. Identify the integration with:

    StirlingPrototype.exe --stirling-version

For an experimental run in PowerShell:

    $env:STIRLING_TRANSFER_POLICY = 'adaptive'
    .\StirlingPrototype.exe

Remove the variable to return to the baseline. Use the same title settings and save when comparing.

For independent C++ prototype tests:

    cmake -S . -B build -A x64
    cmake --build build --config Release
    ctest --test-dir build -C Release --output-on-failure

The CMake output is a diagnostic executable, not the game runtime. The Actions artifact is the integrated runtime only.

See [runtime integration](docs/runtime-integration.md) and [compatibility contract](docs/compatibility.md).
