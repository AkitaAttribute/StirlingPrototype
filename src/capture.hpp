#pragma once
#include "trace.hpp"
namespace stirling {
// A producer supplies guest-visible operations and observations before host translation.
// The capture is serialized in the same format used by the replay executable.
class Capture {
    Trace events_;
public:
    void allocate(PageId p){events_.push_back({Op::allocate,p});}
    void release(PageId p){events_.push_back({Op::release,p});}
    void map(Address address,PageId p){events_.push_back({Op::map,address,p});}
    void unmap(Address address){events_.push_back({Op::unmap,address});}
    void write(Side side,Address address,const std::vector<Byte>& bytes){
        events_.push_back({side==Side::cpu?Op::cpu_write:Op::gpu_write,address,0,0,bytes});
    }
    void observe(Side side,Address address,const std::vector<Byte>& expected){
        events_.push_back({side==Side::cpu?Op::cpu_expect:Op::gpu_expect,address,0,0,expected});
    }
    void view(std::uint64_t id,Address address,std::uint64_t size){events_.push_back({Op::view,id,address,size});}
    void bind(std::uint64_t slot,std::uint64_t id){events_.push_back({Op::bind,slot,id});}
    void dispatch_xor(std::uint64_t slot,std::uint64_t size,Byte mask){events_.push_back({Op::dispatch,slot,size,mask});}
    void copy(Address destination,Address source,std::uint64_t size){events_.push_back({Op::copy,destination,source,size});}
    void barrier(){events_.push_back({Op::barrier});}
    void destroy_view(std::uint64_t id){events_.push_back({Op::destroy_view,id});}
    const Trace& events() const{return events_;}
    void save(const std::filesystem::path& path) const{save_trace(path,events_);}
};
}
