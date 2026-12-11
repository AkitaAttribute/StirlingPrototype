#pragma once
#include <algorithm>
#include <array>
#include <cstddef>
#include <cstdint>
#include <cstring>
#include <memory>
#include <span>
#include <stdexcept>
#include <vector>

namespace stirling::native {
constexpr uint32_t page_bytes = 4096;
using Page = std::array<uint8_t, page_bytes>;
struct Update { uint32_t page; const Page* data; };
struct Metrics {
    uint64_t cpu_writes=0, dirty_pages=0, uploaded_pages=0, upload_batches=0;
    uint64_t cpu_reads=0, demanded_readbacks=0, gpu_pages=0, gpu_batches=0;
};
class Device {
public:
    virtual ~Device()=default;
    virtual uint32_t capacity() const=0;
    // Accept all updates before returning, in queue order. Borrowed bytes
    // must be copied into fence-owned staging before this call returns.
    virtual void upload(std::span<const Update>)=0;
    virtual void xor_pages(std::span<const uint32_t>, uint8_t)=0;
    virtual void read(uint32_t, Page&)=0;
};
// Single guest-event owner. Producers must serialize through this interface.
// No per-frame resource scan or periodic readback. Pages are physical IDs,
// so guest virtual aliases must be resolved by the guest address-space layer.
class Memory {
    enum class Owner : uint8_t { zero, cpu, shared, gpu };
    struct State {
        Owner owner=Owner::zero;
        bool queued=false;
        std::unique_ptr<Page> data;
    };
    Device& device_;
    std::vector<State> pages_;
    std::vector<uint32_t> dirty_;
    std::vector<Update> updates_;
    std::vector<uint32_t> seen_;
    uint32_t generation_=0;
    Metrics metrics_;
    void range(uint64_t address, size_t n) const {
        const auto end=uint64_t(pages_.size())*page_bytes;
        if(address>end || n>end-address) throw std::out_of_range("physical address");
    }
    Page& shadow(uint32_t id, bool preserve) {
        auto& p=pages_.at(id);
        if(!p.data) p.data=std::make_unique<Page>();
        if(p.owner==Owner::gpu && preserve) {
            device_.read(id,*p.data);
            ++metrics_.demanded_readbacks;
            p.owner=Owner::shared;
        }
        return *p.data;
    }
    void dirty(uint32_t id) {
        auto& p=pages_[id];
        if(!p.queued) {
            dirty_.push_back(id); p.queued=true; ++metrics_.dirty_pages;
        }
        p.owner=Owner::cpu;
    }
public:
    explicit Memory(Device& device):device_(device),pages_(device.capacity()),seen_(device.capacity()) {
        dirty_.reserve(pages_.size()); updates_.reserve(pages_.size());
    }
    const Metrics& metrics() const { return metrics_; }
    size_t pending() const { return dirty_.size(); }
    // Exact CPU stores, including byte-unaligned and page-crossing writes.
    // Full-page overwrite never reads back GPU data it will discard.
    void write(uint64_t address, std::span<const uint8_t> bytes) {
        range(address,bytes.size());
        if(bytes.empty()) return;
        ++metrics_.cpu_writes;
        while(!bytes.empty()) {
            const auto id=uint32_t(address/page_bytes);
            const auto offset=size_t(address%page_bytes);
            const auto n=std::min(bytes.size(),page_bytes-offset);
            auto& data=shadow(id,offset!=0 || n!=page_bytes);
            std::memcpy(data.data()+offset,bytes.data(),n);
            dirty(id); address+=n; bytes=bytes.subspan(n);
        }
    }
    void flush() {
        if(dirty_.empty()) return;
        updates_.clear();
        for(auto id:dirty_) updates_.push_back({id,pages_[id].data.get()});
        device_.upload(updates_);
        ++metrics_.upload_batches; metrics_.uploaded_pages+=updates_.size();
        for(auto id:dirty_) { auto& p=pages_[id]; p.queued=false; p.owner=Owner::shared; }
        dirty_.clear(); updates_.clear();
    }
    // A real GPU operation, not a CPU read/modify/write. Validate the entire
    // set before recording work. Duplicate physical pages are rejected.
    void xor_pages(std::span<const uint32_t> ids,uint8_t mask) {
        if(ids.empty()) return;
        if(++generation_==0) { std::fill(seen_.begin(),seen_.end(),0); ++generation_; }
        for(auto id:ids) {
            if(id>=pages_.size() || seen_[id]==generation_) throw std::invalid_argument("invalid or duplicate GPU page");
            seen_[id]=generation_;
        }
        for(auto id:ids) if(pages_[id].owner==Owner::zero) { shadow(id,false); dirty(id); }
        flush();
        device_.xor_pages(ids,mask);
        ++metrics_.gpu_batches; metrics_.gpu_pages+=ids.size();
        for(auto id:ids) {
            auto& p=pages_[id]; p.owner=Owner::gpu; p.data.reset();
        }
    }
    // Read only what the CPU explicitly requests. Unrelated GPU-owned pages
    // remain on the GPU. Multiple reads of an unchanged page reuse its shadow.
    void read(uint64_t address,std::span<uint8_t> bytes) {
        range(address,bytes.size());
        if(bytes.empty()) return;
        ++metrics_.cpu_reads;
        while(!bytes.empty()) {
            const auto id=uint32_t(address/page_bytes);
            const auto offset=size_t(address%page_bytes);
            const auto n=std::min(bytes.size(),page_bytes-offset);
            auto& p=pages_[id];
            if(p.owner==Owner::zero) std::fill_n(bytes.data(),n,uint8_t(0));
            else std::memcpy(bytes.data(),shadow(id,true).data()+offset,n);
            address+=n; bytes=bytes.subspan(n);
        }
    }
};
} // namespace stirling::native
