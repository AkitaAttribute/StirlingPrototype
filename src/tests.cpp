#include "memory.hpp"
#include "scheduler.hpp"
#include <iostream>
#include <random>
#include <string>
namespace stirling {
static void check(bool condition,const char* message) {
    if(!condition) throw std::runtime_error(message);
}
template<class F> static void rejects(F f) {
    bool failed=false;
    try { f(); } catch(const std::logic_error&) { failed=true; }
    check(failed,"expected invalid operation to fail");
}
static void ownership() {
    SoftwareStorage gpu;
    OwnedMemory m(gpu);
    m.allocate(1); m.map(0,1); m.map(2*page_size,1);
    m.write(Side::cpu,0,{1,2,3});
    check(m.statistics().uploads==0,"CPU write uploaded eagerly");
    check(m.read(Side::gpu,2*page_size,3)==std::vector<Byte>({1,2,3}),"alias upload");
    check(m.statistics().uploads==1,"missing upload");
    m.read(Side::gpu,0,3);
    check(m.statistics().uploads==1,"redundant upload");
    m.write(Side::gpu,2*page_size+1,{9});
    check(m.owner(1)==Owner::gpu,"GPU ownership");
    check(m.statistics().readbacks==0,"eager readback");
    check(m.read(Side::gpu,0,3)==std::vector<Byte>({1,9,3}),"GPU alias");
    check(m.statistics().readbacks==0,"GPU alias readback");
    check(m.read(Side::cpu,0,3)==std::vector<Byte>({1,9,3}),"CPU visibility");
    check(m.statistics().readbacks==1,"missing readback");
    m.write(Side::gpu,0,std::vector<Byte>(page_size,7));
    m.write(Side::cpu,0,std::vector<Byte>(page_size,8));
    check(m.statistics().readbacks==1,"full overwrite readback");
    m.write(Side::gpu,0,std::vector<Byte>(page_size,5));
    m.write(Side::cpu,1,{6});
    check(m.read(Side::cpu,0,3)==std::vector<Byte>({5,6,5}),"partial CPU overwrite lost data");
    rejects([&]{m.release(1);});
    rejects([&]{m.write(Side::cpu,page_size-1,{1,2});});
    check(m.read(Side::cpu,page_size-1,1)[0]==5,"failed write modified memory");
    rejects([&]{m.read(Side::cpu,UINT64_MAX,2);});
    m.unmap(0); m.unmap(2*page_size); m.release(1);
    m.allocate(1); m.map(0,1);
    check(m.read(Side::gpu,0,4)==std::vector<Byte>(4,0),"stale page reuse");
}
static void differential() {
    constexpr std::size_t count=32, aliases=64;
    constexpr unsigned seeds=100, steps=1000;
    for(unsigned seed=0;seed<seeds;++seed) {
        std::mt19937 rng(seed);
        SoftwareStorage gpu;
        OwnedMemory m(gpu);
        ReferenceMemory r;
        for(PageId p=0;p<count;++p) {m.allocate(p);r.allocate(p);}
        for(Address a=0;a<aliases;++a) {m.map(a*page_size,a%count);r.map(a*page_size,a%count);}
        for(unsigned k=0;k<steps;++k) {
            const auto side=rng()%2?Side::cpu:Side::gpu;
            const auto address=static_cast<Address>(rng()%(aliases*page_size-256));
            const auto n=1+rng()%256;
            if(rng()%7==0) {
                const auto slot=static_cast<Address>(rng()%aliases)*page_size;
                const auto p=static_cast<PageId>(rng()%count);
                m.unmap(slot);r.unmap(slot);m.map(slot,p);r.map(slot,p);
            } else if(rng()%2) {
                std::vector<Byte> bytes(n);
                for(auto& b:bytes) b=static_cast<Byte>(rng());
                m.write(side,address,bytes);r.write(side,address,bytes);
            } else {
                check(m.read(side,address,n)==r.read(side,address,n),"random read divergence");
            }
        }
        for(Address a=0;a<aliases;++a)
            check(m.read(Side::cpu,a*page_size,page_size)==r.read(Side::cpu,a*page_size,page_size),"final page divergence");
    }
}
static void queues() {
    SoftwareStorage gpu;
    OwnedMemory m(gpu);
    m.allocate(0);m.map(0,0);
    Scheduler q(3);
    auto a=q.submit(0,{},[&]{m.write(Side::gpu,0,{4,5});});
    auto b=q.submit(1,{a},[&]{check(m.read(Side::gpu,0,2)==std::vector<Byte>({4,5}),"queue data hazard");m.write(Side::gpu,1,{9});});
    auto c=q.submit(2,{b},[&]{check(m.read(Side::cpu,0,2)==std::vector<Byte>({4,9}),"CPU fence hazard");});
    check(!q.step(1)&&!q.step(2),"dependency retired early");
    q.drain();
    check(q.complete(c),"missing fence completion");
    rejects([&]{q.submit(0,{{1,99}},[]{});});
}
static void scale() {
    SoftwareStorage gpu;
    OwnedMemory m(gpu);
    constexpr unsigned resources=12000, commands=60000;
    for(unsigned i=0;i<resources;++i) {m.allocate(i);m.map(static_cast<Address>(i)*page_size,i);}
    for(unsigned i=0;i<commands;++i) {
        Address a=static_cast<Address>(i%resources)*page_size;
        m.write(Side::gpu,a,std::vector<Byte>(page_size,static_cast<Byte>(i)));
    }
    check(m.statistics().uploads==0&&m.statistics().readbacks==0,"GPU-only churn copied to CPU");
    for(unsigned i=0;i<resources;++i) {
        auto expected=static_cast<Byte>(commands-resources+i);
        check(m.read(Side::cpu,static_cast<Address>(i)*page_size,1)[0]==expected,"scale data divergence");
    }
    check(m.statistics().readbacks==resources,"unexpected scale readbacks");
}
int self_test() {
    ownership();std::cout<<"PASS ownership, aliases, lifecycle, partial writes\n";
    differential();std::cout<<"PASS 100,000 seeded differential operations\n";
    queues();std::cout<<"PASS queue dependency ordering\n";
    scale();std::cout<<"PASS 12,000 pages / 60,000 GPU writes\n";
    return 0;
}
}
