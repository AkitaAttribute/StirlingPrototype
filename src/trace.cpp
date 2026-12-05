#include "trace.hpp"
#include "capture.hpp"
#include <fstream>
#include <iostream>
#include <random>
#include <string>
namespace stirling {
namespace {
constexpr std::uint64_t limit=64ull*1024*1024;
void put(std::ostream& f,std::uint64_t value,unsigned n) {
    for(unsigned i=0;i<n;++i) f.put(static_cast<char>((value>>(i*8))&255));
    if(!f) throw std::runtime_error("trace write failed");
}
std::uint64_t get(std::istream& f,unsigned n) {
    std::uint64_t value=0;
    for(unsigned i=0;i<n;++i) {
        int v=f.get();
        if(v==std::char_traits<char>::eof()) throw std::runtime_error("truncated trace");
        value|=static_cast<std::uint64_t>(v)<<(i*8);
    }
    return value;
}
struct View { Address address; std::size_t length; };
template<class M> class Interpreter {
    M& memory_;
    std::map<std::uint64_t,View> views_;
    std::map<std::uint64_t,std::uint64_t> bindings_;
public:
    explicit Interpreter(M& m):memory_(m){}
    std::vector<Byte> run(const Event& e) {
        auto size=[](std::uint64_t n){if(n>limit)throw std::invalid_argument("operation too large");return static_cast<std::size_t>(n);};
        switch(e.op) {
        case Op::allocate: memory_.allocate(e.a);break;
        case Op::release: memory_.release(e.a);break;
        case Op::map: memory_.map(e.a,e.b);break;
        case Op::unmap: memory_.unmap(e.a);break;
        case Op::cpu_write: memory_.write(Side::cpu,e.a,e.bytes);break;
        case Op::gpu_write: memory_.write(Side::gpu,e.a,e.bytes);break;
        case Op::cpu_expect: case Op::gpu_expect: {
            auto out=memory_.read(e.op==Op::cpu_expect?Side::cpu:Side::gpu,e.a,e.bytes.size());
            if(out!=e.bytes)throw std::runtime_error("expected bytes differ");
            return out;
        }
        case Op::copy: {
            auto data=memory_.read(Side::gpu,e.b,size(e.c));
            memory_.write(Side::gpu,e.a,data);break;
        }
        case Op::xor_bytes: {
            memory_.xor_bytes(e.a,size(e.b),static_cast<Byte>(e.c));break;
        }
        case Op::view:
            if(!e.c || !views_.emplace(e.a,View{e.b,size(e.c)}).second)throw std::invalid_argument("invalid view");
            break;
        case Op::bind:
            views_.at(e.b);bindings_[e.a]=e.b;break;
        case Op::dispatch: {
            auto v=views_.at(bindings_.at(e.a));
            auto n=size(e.b);
            if(n>v.length)throw std::out_of_range("dispatch exceeds view");
            memory_.xor_bytes(v.address,n,static_cast<Byte>(e.c));break;
        }
        case Op::destroy_view:
            if(!views_.erase(e.a))throw std::invalid_argument("unknown view");
            for(auto it=bindings_.begin();it!=bindings_.end();) {
                if(it->second==e.a)it=bindings_.erase(it);else ++it;
            }
            break;
        case Op::barrier: break;
        default: throw std::invalid_argument("unknown trace opcode");
        }
        return {};
    }
};
}
void save_trace(const std::filesystem::path& p,const Trace& trace) {
    if(trace.size()>1000000)throw std::invalid_argument("too many events");
    std::ofstream f(p,std::ios::binary|std::ios::trunc);
    if(!f)throw std::runtime_error("cannot create trace");
    f.write("STIRTRC1",8);
    put(f,trace.size(),8);
    for(auto& e:trace) {
        if(e.bytes.size()>limit)throw std::invalid_argument("event too large");
        put(f,static_cast<unsigned>(e.op),1);put(f,e.a,8);put(f,e.b,8);put(f,e.c,8);put(f,e.bytes.size(),8);
        f.write(reinterpret_cast<const char*>(e.bytes.data()),static_cast<std::streamsize>(e.bytes.size()));
    }
    if(!f)throw std::runtime_error("trace write failed");
}
Trace load_trace(const std::filesystem::path& p) {
    std::ifstream f(p,std::ios::binary);
    char header[8]{};
    if(!f.read(header,8)||std::memcmp(header,"STIRTRC1",8))throw std::runtime_error("invalid trace signature");
    auto count=get(f,8);
    if(count>1000000)throw std::runtime_error("trace event limit");
    Trace trace; trace.reserve(static_cast<std::size_t>(count));
    std::uint64_t total=0;
    for(std::uint64_t i=0;i<count;++i) {
        auto op=get(f,1);
        if(op<1||op>static_cast<unsigned>(Op::barrier))throw std::runtime_error("unknown trace opcode");
        Event e{static_cast<Op>(op),get(f,8),get(f,8),get(f,8),{}};
        auto n=get(f,8);
        if(n>limit || total+n>512ull*1024*1024)throw std::runtime_error("trace payload limit");
        total+=n;
        e.bytes.resize(static_cast<std::size_t>(n));
        if(n&&!f.read(reinterpret_cast<char*>(e.bytes.data()),static_cast<std::streamsize>(n)))throw std::runtime_error("truncated payload");
        trace.push_back(std::move(e));
    }
    if(f.peek()!=std::char_traits<char>::eof())throw std::runtime_error("unexpected trailing data");
    return trace;
}
void replay_trace(const Trace& trace,GpuStorage& storage) {
    ReferenceMemory reference;
    OwnedMemory candidate(storage);
    Interpreter<ReferenceMemory> r(reference);
    Interpreter<OwnedMemory> c(candidate);
    for(std::size_t i=0;i<trace.size();++i) {
        try {
            auto expected=r.run(trace[i]);
            auto observed=c.run(trace[i]);
            if(expected!=observed)throw std::runtime_error("backend divergence");
        } catch(const std::exception& e) {
            throw std::runtime_error("trace event "+std::to_string(i)+": "+e.what());
        }
    }
}
void replay_trace(const Trace& trace) { SoftwareStorage storage;replay_trace(trace,storage); }
Trace sample_trace() {
    return {
        {Op::allocate,1},{Op::allocate,2},{Op::map,0,1},{Op::map,4096,2},{Op::map,8192,1},
        {Op::cpu_write,4094,0,0,{1,2,3,4}},
        {Op::gpu_expect,8192+4094,0,0,{1,2}},
        {Op::view,11,8192+4094,2},{Op::bind,3,11},{Op::dispatch,3,2,255},
        {Op::barrier},{Op::cpu_expect,4094,0,0,{254,253,3,4}},
        {Op::copy,4096,4094,2},{Op::gpu_expect,4096,0,0,{254,253}},
        {Op::destroy_view,11},{Op::unmap,0},{Op::unmap,8192},{Op::release,1},
        {Op::allocate,1},{Op::map,0,1},{Op::cpu_expect,0,0,0,{0,0}},
        {Op::unmap,0},{Op::release,1},{Op::unmap,4096},{Op::release,2}
    };
}
int trace_test() {
    auto t=sample_trace();
    replay_trace(t);
    Capture capture;capture.allocate(3);capture.map(0,3);capture.map(4096,3);
    capture.write(Side::cpu,0,{0x12,0x23,0x34,0x45,0x56});
    capture.view(6,4096+1,3);capture.bind(0,6);capture.dispatch_xor(0,3,0xFF);
    capture.observe(Side::cpu,0,{0x12,0xDC,0xCB,0xBA,0x56});
    capture.destroy_view(6);capture.unmap(0);capture.unmap(4096);capture.release(3);
    replay_trace(capture.events());
    auto invalid=t;
    invalid[6].bytes[0]=99;
    bool rejected=false;
    try {replay_trace(invalid);}catch(const std::runtime_error&){rejected=true;}
    if(!rejected)throw std::runtime_error("bad observation not rejected");
    std::cout<<"PASS guest-event trace, aliases, descriptor dispatch and invalid observation\n";
    return 0;
}
}
