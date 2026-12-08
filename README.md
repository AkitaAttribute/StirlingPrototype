# StirlingPrototype — independent renderer development

The event-driven-renderer branch no longer builds Darner or applies its source overlay. The previous integrated game executable is retained in Git history, not advertised as the new runtime. The independent target is native C++20 and Direct3D 12.

The first independently executable subsystem is explicit physical page ownership with dirty-event accumulation, native GPU scatter updates, fence-owned persistent staging, and readback only for explicit CPU access to GPU-owned pages. The native executable runs real D3D12 compute and validates output; it is **not a game launcher**. No guest executable loader, Xbox ABI/HLE, guest shader translator, or general title graphics command translation is integrated yet. Consequently no game FPS or CPU-use improvement is claimed.

Build:
    cmake -S independent -B build -A x64
    cmake --build build --config Release
    ctest --test-dir build -C Release --verbose
    build/Release/StirlingNative.exe --hardware

The Windows build also supports --warp for the software D3D12 contract. The portable core test builds on Linux. See [independent memory architecture](independent/README.md). Legacy source and test infrastructure are retained for historical comparison; the active branch does not ship their executable as a new independent game runtime.
