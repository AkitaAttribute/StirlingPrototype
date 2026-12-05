#pragma once
#include "memory.hpp"
#include <filesystem>
namespace stirling {
enum class Op : std::uint8_t { allocate=1, release, map, unmap, cpu_write, gpu_write, cpu_expect, gpu_expect, copy, xor_bytes, view, bind, dispatch, destroy_view, barrier };
struct Event {
    Op op;
    std::uint64_t a=0,b=0,c=0;
    std::vector<Byte> bytes;
};
using Trace=std::vector<Event>;
void save_trace(const std::filesystem::path&,const Trace&);
Trace load_trace(const std::filesystem::path&);
void replay_trace(const Trace&);
void replay_trace(const Trace&,GpuStorage&);
int native_replay(const Trace&);
Trace sample_trace();
int trace_test();
int native_watch_test();
int native_compute_test(bool software_test=false);
int native_draw_test(bool software_test=false);
}
