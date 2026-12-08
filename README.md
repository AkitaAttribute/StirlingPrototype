# StirlingPrototype — direct-source renderer development

**Development handoff:** [Working history](WORKING_HISTORY.md) · [ChatGPT instructions](CHATGPT_INSTRUCTIONS.md)

The active event-driven-renderer branch targets a playable Windows x64 build while replacing high-CPU rendering mechanisms. A one-time source import preserves the working guest loader, HLE, shader translator and rendering compatibility from the previous runtime; subsequent builds use checked-in source in native-runtime/ rather than an upstream checkout or source overlay. The inherited renderer is **not yet fully replaced**. Its provenance remains documented in native-runtime/STIRLING_SOURCE_ORIGIN.

The live compact transfer implementation copies exact contiguous changed words as payloads, with GPU-side address expansion rather than CPU per-word address/value assembly. It uses the existing queue and resource transitions, avoids changing guest shader ABI, falls back for incompatible layouts and leaves unaligned bytes exact. Log target: stirling::native_transfer. Actual title CPU savings require gameplay measurements.

The independent C++20 D3D12 event-owned memory subsystem remains a separately tested research component; it is not the title launcher and is not wired into guest address interception. The title build workflow produces StirlingPrototype.exe, while the separate independent workflow produces a clearly marked non-game test executable. Windows compilation does not establish gameplay compatibility.
