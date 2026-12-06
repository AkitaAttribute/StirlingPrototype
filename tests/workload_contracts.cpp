#include "memory.hpp"
#include "scheduler.hpp"
#include <algorithm>
#include <iostream>
#include <random>
#include <stdexcept>
using namespace stirling;
static void require(bool ok,const char* why){if(!ok)throw std::runtime_error(why);}
static void frame_workload(unsigned count,unsigned commands) {
    SoftwareStorage gpu;OwnedMemory m(gpu);ReferenceMemory ref;
    for(unsigned i=0;i<count;++i){m.allocate(i);ref.allocate(i);m.map(Address(i)*page_size,i);ref.map(Address(i)*page_size,i);m.map(Address(count+i)*page_size,i);ref.map(Address(count+i)*page_size,i);}
    std::mt19937 random(20261206+commands);
    for(unsigned i=0;i<commands;++i){
        unsigned id=random()%count;Address a=Address(id)*page_size;Address alias=Address(count+id)*page_size;
        if(i%19==0){std::vector<Byte> b(page_size,Byte(i));m.write(Side::cpu,a,b);ref.write(Side::cpu,a,b);}
        else if(i%7==0){std::vector<Byte> b(32,Byte(i));m.write(Side::gpu,alias+64,b);ref.write(Side::gpu,alias+64,b);}
        else if(i%11==0){m.xor_bytes(alias+32,32,Byte(i));ref.xor_bytes(alias+32,32,Byte(i));}
        else {auto side=i%5?Side::gpu:Side::cpu;require(m.read(side,alias+32,64)==ref.read(side,a+32,64),"alias/coherence divergence");}
        if(i%127==0){unsigned new_id=random()%count;m.unmap(alias);ref.unmap(alias);m.map(alias,new_id);ref.map(alias,new_id);require(m.read(Side::gpu,alias,128)==ref.read(Side::cpu,Address(new_id)*page_size,128),"remap divergence");m.unmap(alias);ref.unmap(alias);m.map(alias,id);ref.map(alias,id);}
    }
    for(unsigned i=0;i<count;++i)require(m.read(Side::cpu,Address(i)*page_size,page_size)==ref.read(Side::cpu,Address(i)*page_size,page_size),"final mismatch");
    auto s=m.statistics();std::cout<<"commands="<<commands<<" resources="<<count<<" uploads="<<s.uploads<<" readbacks="<<s.readbacks<<" bytes_up="<<s.upload_bytes<<" bytes_back="<<s.readback_bytes<<"\n";
}
static void queue_order(){
    SoftwareStorage gpu;OwnedMemory m(gpu);m.allocate(0);m.map(0,0);Scheduler q(3);
    Scheduler::Ticket last{};bool have=false;
    for(unsigned frame=0;frame<256;++frame){
        std::vector<Scheduler::Ticket> dep;if(have)dep.push_back(last);
        auto up=q.submit(0,dep,[&,frame]{m.write(Side::cpu,0,{Byte(frame),0});});
        auto compute=q.submit(1,{up},[&,frame]{require(m.read(Side::gpu,0,2)==std::vector<Byte>({Byte(frame),0}),"missing upload");m.write(Side::gpu,1,{Byte(frame^255)});});
        last=q.submit(2,{compute},[&,frame]{require(m.read(Side::cpu,0,2)==std::vector<Byte>({Byte(frame),Byte(frame^255)}),"lost compute write");});have=true;
    }
    require(!q.step(2),"readback retired before upload and compute");
    q.drain();require(q.complete(last),"missing final fence");
}
int main()try{
    frame_workload(5091,41760);frame_workload(14434,63388);frame_workload(33855,98293);
    queue_order();std::cout<<"PASS observed-scale independent memory and queue contracts\n";return 0;
}catch(const std::exception& e){std::cerr<<"FAIL "<<e.what()<<"\n";return 1;}
