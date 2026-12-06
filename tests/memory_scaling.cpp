#include "memory.hpp"
#include <chrono>
#include <iostream>
#include <random>
#include <stdexcept>
#include <vector>
using namespace stirling;
using Clock=std::chrono::steady_clock;
static double ms(Clock::time_point t){return std::chrono::duration<double,std::milli>(Clock::now()-t).count();}
static void check(bool ok,const char* s){if(!ok)throw std::runtime_error(s);}
struct Cmd {unsigned id,kind,offset;Byte value;};
static std::vector<Cmd> commands(unsigned resources,unsigned n){
    std::mt19937 rng(42);std::vector<Cmd> out;out.reserve(n);
    for(unsigned i=0;i<n;++i)out.push_back({unsigned(rng()%resources),unsigned(rng()%5),unsigned(rng()%(page_size-64)),Byte(rng())});
    return out;
}
template<class M> static void setup(M& m,unsigned count){
    for(unsigned i=0;i<count;++i){m.allocate(i);m.map(Address(i)*page_size,i);m.map(Address(count+i)*page_size,i);}
}
template<class M> static uint64_t execute(M& m,unsigned count,const std::vector<Cmd>& cmds){
    uint64_t hash=0;
    for(auto c:cmds){Address a=Address(c.id)*page_size+c.offset;Address alias=a+Address(count)*page_size;
        if(c.kind==0)m.write(Side::cpu,a,std::vector<Byte>(32,c.value));
        else if(c.kind==1)m.write(Side::gpu,alias,std::vector<Byte>(32,c.value));
        else if(c.kind==2)m.xor_bytes(alias,32,c.value);
        else {auto b=m.read(c.kind==3?Side::cpu:Side::gpu,alias,32);for(auto v:b)hash=hash*131+v;}
    }return hash;
}
template<class M> static uint64_t digest(M& m,unsigned count){
    uint64_t hash=0;
    for(unsigned i=0;i<count;++i)for(auto b:m.read(Side::cpu,Address(i)*page_size,page_size))hash=hash*131+b;
    return hash;
}
static void scale(const char* axis,unsigned count,unsigned n){
    const auto cmds=commands(count,n);
    for(unsigned trial=0;trial<4;++trial){
        SoftwareStorage gpu;OwnedMemory candidate(gpu);ReferenceMemory ref;
        auto t=Clock::now();setup(candidate,count);double setup_ms=ms(t);
        t=Clock::now();auto a=execute(candidate,count,cmds);double candidate_ms=ms(t);
        const auto s=candidate.statistics();
        t=Clock::now();setup(ref,count);double oracle_setup_ms=ms(t);
        t=Clock::now();auto b=execute(ref,count,cmds);double oracle_ms=ms(t);
        check(a==b,"read digest mismatch");
        t=Clock::now();auto da=digest(candidate,count);double validation_candidate_ms=ms(t);
        t=Clock::now();auto db=digest(ref,count);double validation_oracle_ms=ms(t);check(da==db,"final digest mismatch");
        std::cout<<"memory_bench="<<axis<<" resources="<<count<<" commands="<<n<<" iteration="<<trial<<" setup_ms="<<setup_ms<<" candidate_ms="<<candidate_ms<<" oracle_setup_ms="<<oracle_setup_ms<<" oracle_ms="<<oracle_ms<<" candidate_validation_ms="<<validation_candidate_ms<<" oracle_validation_ms="<<validation_oracle_ms<<" uploads="<<s.uploads<<" readbacks="<<s.readbacks<<" bytes_up="<<s.upload_bytes<<" bytes_back="<<s.readback_bytes<<"\n";
    }
}
static void release_scale(unsigned count){
    for(unsigned trial=0;trial<4;++trial){
        SoftwareStorage gpu;OwnedMemory m(gpu);setup(m,count);
        auto t=Clock::now();
        for(unsigned i=0;i<count;++i){m.unmap(Address(i)*page_size);m.unmap(Address(count+i)*page_size);m.release(i);}
        std::cout<<"memory_bench=release resources="<<count<<" iteration="<<trial<<" elapsed_ms="<<ms(t)<<"\n";
    }
}
static void transfer_contract(){
    SoftwareStorage gpu;OwnedMemory m(gpu);setup(m,1);
    m.write(Side::cpu,0,std::vector<Byte>(page_size,1));
    for(unsigned i=0;i<10000;++i)check(m.read(Side::gpu,page_size+10,1)[0]==1,"GPU stale");
    auto s=m.statistics();check(s.uploads==1&&s.readbacks==0,"repeated GPU reads transfer");
    m.write(Side::gpu,page_size+10,{5});
    for(unsigned i=0;i<10000;++i)check(m.read(Side::cpu,10,1)[0]==5,"CPU stale");
    s=m.statistics();check(s.uploads==1&&s.readbacks==1,"repeated CPU reads transfer");
    for(unsigned i=0;i<1000;++i)m.write(Side::gpu,page_size,std::vector<Byte>(page_size,Byte(i)));
    check(m.statistics().readbacks==1,"GPU full overwrites read back");
    m.write(Side::cpu,0,std::vector<Byte>(page_size,42));
    check(m.statistics().readbacks==1,"CPU full overwrite reads back");
    check(m.read(Side::gpu,page_size,1)[0]==42,"overwrite stale");
    check(m.statistics().uploads==2,"overwrite upload count");
    std::cout<<"transfer_contract=PASS repeated_reads=20000 gpu_full_overwrites=1000 uploads=2 readbacks=1\n";
}
int main()try{
    transfer_contract();
    for(unsigned n:{41760u,63388u,98293u})scale("fixed_resources",5091,n);
    for(unsigned n:{5091u,14434u,33855u})scale("fixed_commands",n,41760);
    for(unsigned n:{1024u,2048u,4096u,8192u,33855u})release_scale(n);
    return 0;
}catch(const std::exception& e){std::cerr<<"FAIL "<<e.what()<<"\n";return 1;}
