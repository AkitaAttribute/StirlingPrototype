#pragma once
#include "event_memory.hpp"
#include <chrono>
#include <iostream>
#include <random>
#include <ctime>
namespace stirling::native {
inline void require(bool ok,const char* what){if(!ok)throw std::runtime_error(what);}
class ReferenceDevice final : public Device {
    std::vector<Page> gpu_;
public:
    explicit ReferenceDevice(uint32_t pages):gpu_(pages){}
    uint32_t capacity() const override{return uint32_t(gpu_.size());}
    void upload(std::span<const Update> updates) override {
        for(auto u:updates) gpu_.at(u.page)=*u.data;
    }
    void xor_pages(std::span<const uint32_t> ids,uint8_t mask) override {
        for(auto id:ids)for(auto& b:gpu_.at(id))b^=mask;
    }
    void read(uint32_t id,Page& dst) override{dst=gpu_.at(id);}
};
// Differential oracle owns one canonical byte array, independent of ownership
// states and native transfer batching.
inline void differential(Device& backend) {
    Memory mem(backend);
    std::vector<uint8_t> canonical(size_t(backend.capacity())*page_bytes);
    std::mt19937 rng(0x53544952);
    for(unsigned i=0;i<3000;++i) {
        const uint32_t id=rng()%backend.capacity();
        const size_t address=size_t(id)*page_bytes+rng()%page_bytes;
        const size_t n=std::min<size_t>(1+rng()%193,canonical.size()-address);
        switch(i%7) {
        case 0: case 1: case 2: {
            std::vector<uint8_t> b(n);
            for(auto& v:b)v=uint8_t(rng());
            mem.write(address,b); std::copy(b.begin(),b.end(),canonical.begin()+address);
            break;
        }
        case 3: {
            const uint8_t mask=uint8_t(rng()); const std::array ids{id};
            mem.xor_pages(ids,mask);
            for(size_t j=size_t(id)*page_bytes;j<size_t(id+1)*page_bytes;++j)canonical[j]^=mask;
            break;
        }
        case 4: mem.flush();break;
        case 5: {
            std::vector<uint8_t> b(n);mem.read(address,b);
            require(std::equal(b.begin(),b.end(),canonical.begin()+address),"partial read divergence");
            break;
        }
        case 6: {
            Page p{};p.fill(uint8_t(rng()));
            mem.write(uint64_t(id)*page_bytes,p);
            std::copy(p.begin(),p.end(),canonical.begin()+size_t(id)*page_bytes);
            break;
        }
        }
    }
    // Explicit GPU validation, including zero initialization and all pending data.
    std::vector<uint32_t> all(backend.capacity());
    for(uint32_t i=0;i<backend.capacity();++i) all[i]=i;
    mem.xor_pages(all,0);
    for(auto id:all){
        Page actual{};backend.read(id,actual);
        require(std::equal(actual.begin(),actual.end(),canonical.begin()+size_t(id)*page_bytes),"native GPU divergence");
    }
    std::cout<<"PASS randomized ownership/partial-write/GPU differential\n";
}
inline void observed_workload(Device& backend) {
    require(backend.capacity()>=8192,"workload capacity");
    Memory mem(backend);
    const auto cpu_begin=std::clock();
    const auto wall_begin=std::chrono::steady_clock::now();
    // Reproduce observed range count, not a capture of the game's addresses.
    // Deterministic locality: 262117 32-byte stores across 8192 physical pages.
    std::array<uint8_t,32> bytes{};
    for(uint32_t i=0;i<262117;++i){
        const uint32_t page=i%8192, offset=((i/8192)*32)%page_bytes;
        bytes.fill(uint8_t(i/8192+1));
        mem.write(uint64_t(page)*page_bytes+offset,bytes);
    }
    require(mem.pending()==8192,"dirty deduplication");
    mem.flush();mem.flush();
    const auto a=mem.metrics();
    require(a.uploaded_pages==8192 && a.upload_batches==1 && a.demanded_readbacks==0,"event accounting");
    const std::array ids{0u,17u,8191u};
    mem.xor_pages(ids,0xff);
    require(mem.metrics().demanded_readbacks==0,"eager readback");
    std::array<uint8_t,32> out{};
    mem.read(0,out);
    require(out[0]==uint8_t(1^255),"GPU output");
    mem.read(0,out);
    require(mem.metrics().demanded_readbacks==1,"duplicate readback");
    Page overwrite{};overwrite.fill(0x37);
    mem.write(uint64_t(17)*page_bytes,overwrite);
    require(mem.metrics().demanded_readbacks==1,"discarded full-page readback");
    mem.write(uint64_t(8191)*page_bytes+1,std::span<const uint8_t>(bytes).first(3));
    require(mem.metrics().demanded_readbacks==2,"partial GPU-owned store");
    mem.flush();
    Page actual{};backend.read(17,actual);
    require(actual==overwrite,"full overwrite divergence");
    const auto& m=mem.metrics();
    std::cout<<"PASS observed-count synthetic workload: "<<m.cpu_writes<<" CPU write events, "
             <<m.uploaded_pages<<" pages uploaded, "<<m.upload_batches<<" logical batches, "
             <<m.demanded_readbacks<<" demand readbacks; initial upload bytes="
             <<a.uploaded_pages*page_bytes<<"; CPU ms="
             <<1000.0*(std::clock()-cpu_begin)/CLOCKS_PER_SEC<<"; wall ms="
             <<std::chrono::duration<double,std::milli>(std::chrono::steady_clock::now()-wall_begin).count()<<"\n";
}
inline void boundary_tests(){
    ReferenceDevice device(4);Memory mem(device);
    const std::array<uint8_t,4> bytes{1,2,3,4};
    mem.write(page_bytes-2,bytes);mem.flush();
    std::array<uint8_t,4> out{};mem.read(page_bytes-2,out);
    require(out==bytes,"cross-page");
    const std::array duplicate{0u,0u};bool rejected=false;
    try{mem.xor_pages(duplicate,255);}catch(const std::invalid_argument&){rejected=true;}
    require(rejected,"duplicate GPU page accepted");
    rejected=false;try{mem.write(4ull*page_bytes-1,bytes);}catch(const std::out_of_range&){rejected=true;}
    require(rejected,"out-of-range store accepted");
    mem.read(page_bytes-2,out);require(out==bytes,"invalid operation changed bytes");
}
}
