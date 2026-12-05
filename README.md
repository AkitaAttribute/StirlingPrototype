# StirlingPrototype

Experimental graphics-memory compatibility architecture for Windows x64, targeting Intel CPUs and NVIDIA discrete GPUs.

This initial implementation is a standalone compatibility harness, not a game launcher. It models guest physical memory independently of guest virtual addresses and host storage. The same test contract drives a canonical byte-array oracle and a page-owned implementation. An optional native D3D12 hardware check uses NVIDIA adapter selection and real default-heap, upload and readback buffers.

## Build
Open a Visual Studio developer terminal with CMake and the Windows SDK installed.

    cmake -S . -B build -A x64
    cmake --build build --config Release
    ctest --test-dir build -C Release --output-on-failure

The single distributable is build/Release/StirlingPrototype.exe.

    StirlingPrototype.exe --self-test
    StirlingPrototype.exe --hardware-test

The first command runs deterministic software tests without a GPU. The second requires an Intel x64 CPU and NVIDIA D3D12 adapter. GitHub Actions builds one Release executable and runs the software suite. Hosted runners do not establish hardware performance or compatibility.

See docs/compatibility.md for the contract and outstanding integration work.
