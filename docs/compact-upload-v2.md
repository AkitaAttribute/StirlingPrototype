# Compact upload v2

This replaces the 16-byte header/one-workgroup-per-range version with an eight-byte tagged record. Single dwords remain inline. Longer contiguous ranges have a packed offset/length pointing at immutable payload bytes. One GPU lane handles each record; four-word loads/stores accelerate contiguous runs. Unaligned or larger runs continue through the exact legacy byte-copy path. No page widening, guest shader ABI change, or unconditional GPU ownership is introduced. The 256 MiB limit falls back to the original chunked transfer implementation.

The same shader source is included in the live Rust runtime and the independent D3D12 validation executable. The portable ABI test exercises every legal record length, mixed widths, guard bytes and 262117 deterministic synthetic ranges. Native validation must check both tagged and old pair modes. This is a transfer encoding change, not a claim that the game's total CPU usage has improved.
