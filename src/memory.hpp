#pragma once
#include <algorithm>
#include <array>
#include <cstdint>
#include <cstring>
#include <limits>
#include <map>
#include <stdexcept>
#include <unordered_map>
#include <vector>

namespace stirling {
using Byte = std::uint8_t;
using Address = std::uint64_t;
using PageId = std::uint64_t;
constexpr std::size_t page_size = 4096;
using Page = std::array<Byte, page_size>;
enum class Side { cpu, gpu };
enum class Owner { cpu, gpu, shared };
struct Statistics {
    std::uint64_t uploads = 0, readbacks = 0, upload_bytes = 0, readback_bytes = 0;
};
class AddressSpace {
    std::unordered_map<Address, PageId> mappings_;
    std::unordered_map<PageId, std::size_t> references_;
public:
    void map(Address va, PageId id) {
        if (va % page_size || mappings_.contains(va)) throw std::invalid_argument("invalid map");
        auto [ref, fresh] = references_.try_emplace(id, 0);
        try { mappings_.emplace(va, id); }
        catch (...) { if (fresh) references_.erase(ref); throw; }
        ++ref->second;
    }
    void unmap(Address va) {
        auto it = mappings_.find(va);
        if (va % page_size || it == mappings_.end()) throw std::invalid_argument("invalid unmap");
        auto ref = references_.find(it->second);
        if (ref == references_.end() || !ref->second) throw std::logic_error("mapping index divergence");
        if (--ref->second == 0) references_.erase(ref);
        mappings_.erase(it);
    }
    bool references(PageId id) const { return references_.contains(id); }
    struct Span { PageId id; std::size_t offset, length; };
    std::vector<Span> resolve(Address va, std::size_t size) const {
        if (size && size - 1 > std::numeric_limits<Address>::max() - va)
            throw std::out_of_range("address overflow");
        std::vector<Span> result;
        while (size) {
            const auto offset = static_cast<std::size_t>(va % page_size);
            auto it = mappings_.find(va - offset);
            if (it == mappings_.end()) throw std::out_of_range("unmapped address");
            const auto n = std::min(size, page_size - offset);
            result.push_back({it->second, offset, n});
            size -= n;
            if (size) va += n;
        }
        return result;
    }
};
class GpuStorage {
public:
    virtual ~GpuStorage() = default;
    virtual void allocate(PageId) = 0;
    virtual void release(PageId) = 0;
    virtual void write(PageId, std::size_t, const Byte*, std::size_t) = 0;
    virtual void read(PageId, std::size_t, Byte*, std::size_t) = 0;
    virtual void xor_bytes(PageId id, std::size_t offset, std::size_t count, Byte mask) {
        std::vector<Byte> bytes(count); read(id,offset,bytes.data(),count);
        for(auto& b:bytes)b^=mask;
        write(id,offset,bytes.data(),count);
    }
};
class SoftwareStorage final : public GpuStorage {
    std::unordered_map<PageId, Page> pages_;
public:
    void allocate(PageId id) override {
        if (!pages_.try_emplace(id, Page{}).second) throw std::invalid_argument("duplicate GPU allocation");
    }
    void release(PageId id) override { pages_.erase(id); }
    void write(PageId id, std::size_t offset, const Byte* data, std::size_t count) override {
        if (offset > page_size || count > page_size-offset) throw std::out_of_range("GPU write");
        std::memcpy(pages_.at(id).data()+offset, data, count);
    }
    void read(PageId id, std::size_t offset, Byte* data, std::size_t count) override {
        if (offset > page_size || count > page_size-offset) throw std::out_of_range("GPU read");
        std::memcpy(data, pages_.at(id).data()+offset, count);
    }
};

class OwnedMemory {
    struct State { Page cpu{}; Owner owner = Owner::cpu; bool gpu_allocated = false; };
    AddressSpace space_;
    std::unordered_map<PageId, State> pages_;
    GpuStorage& gpu_;
    Statistics stats_;
    void ensure_gpu(PageId id, State& p) {
        if (!p.gpu_allocated) { gpu_.allocate(id); p.gpu_allocated = true; }
    }
    void make_visible(PageId id, State& p, Side side) {
        if (side == Side::gpu && p.owner == Owner::cpu) {
            ensure_gpu(id,p);
            gpu_.write(id,0,p.cpu.data(),page_size);
            ++stats_.uploads; stats_.upload_bytes += page_size;
            p.owner = Owner::shared;
        } else if (side == Side::cpu && p.owner == Owner::gpu) {
            gpu_.read(id,0,p.cpu.data(),page_size);
            ++stats_.readbacks; stats_.readback_bytes += page_size;
            p.owner = Owner::shared;
        }
    }
public:
    explicit OwnedMemory(GpuStorage& gpu) : gpu_(gpu) {}
    OwnedMemory(const OwnedMemory&) = delete;
    OwnedMemory& operator=(const OwnedMemory&) = delete;
    void allocate(PageId id) {
        if (!pages_.try_emplace(id).second) throw std::invalid_argument("duplicate physical page");
    }
    void release(PageId id) {
        if (space_.references(id)) throw std::invalid_argument("page still mapped");
        auto& p=pages_.at(id);
        if (p.gpu_allocated) gpu_.release(id);
        pages_.erase(id);
    }
    void map(Address va, PageId id) { pages_.at(id); space_.map(va,id); }
    void unmap(Address va) { space_.unmap(va); }
    Owner owner(PageId id) const { return pages_.at(id).owner; }
    Statistics statistics() const { return stats_; }
    std::vector<Byte> read(Side side, Address va, std::size_t count) {
        const auto spans=space_.resolve(va,count);
        std::vector<Byte> out(count);
        std::size_t at=0;
        for (auto s:spans) {
            auto& p=pages_.at(s.id);
            make_visible(s.id,p,side);
            if (side==Side::cpu) std::memcpy(out.data()+at,p.cpu.data()+s.offset,s.length);
            else gpu_.read(s.id,s.offset,out.data()+at,s.length);
            at+=s.length;
        }
        return out;
    }
    void xor_bytes(Address va,std::size_t n,Byte mask) {
        const auto spans=space_.resolve(va,n);
        for(auto s:spans) {
            auto& p=pages_.at(s.id);make_visible(s.id,p,Side::gpu);
            gpu_.xor_bytes(s.id,s.offset,s.length,mask);p.owner=Owner::gpu;
        }
    }
    void write(Side side, Address va, const std::vector<Byte>& bytes) {
        const auto spans=space_.resolve(va,bytes.size());
        std::size_t at=0;
        for (auto s:spans) {
            auto& p=pages_.at(s.id);
            if (side==Side::gpu) ensure_gpu(s.id,p);
            if (s.offset || s.length!=page_size) make_visible(s.id,p,side);
            if (side==Side::cpu) {
                std::memcpy(p.cpu.data()+s.offset,bytes.data()+at,s.length);
                p.owner=Owner::cpu;
            } else {
                gpu_.write(s.id,s.offset,bytes.data()+at,s.length);
                p.owner=Owner::gpu;
            }
            at+=s.length;
        }
    }
};

// The oracle uses only a canonical byte array and an independent address table.
class ReferenceMemory {
    std::map<PageId, Page> pages_;
    std::map<Address, PageId> map_;
    std::pair<PageId,std::size_t> translate(Address va) const {
        auto off=static_cast<std::size_t>(va%page_size);
        return {map_.at(va-off),off};
    }
public:
    void allocate(PageId id) {
        if (!pages_.try_emplace(id,Page{}).second) throw std::invalid_argument("duplicate page");
    }
    void map(Address va,PageId id) {
        pages_.at(id);
        if (va%page_size || !map_.emplace(va,id).second) throw std::invalid_argument("invalid map");
    }
    void unmap(Address va) {
        if (va%page_size || !map_.erase(va)) throw std::invalid_argument("invalid unmap");
    }
    void release(PageId id) {
        for (auto [va,p]:map_) if (p==id) throw std::invalid_argument("mapped");
        if (!pages_.erase(id)) throw std::out_of_range("unknown page");
    }
    std::vector<Byte> read(Side,Address va,std::size_t n) const {
        if (n && n-1>std::numeric_limits<Address>::max()-va) throw std::out_of_range("overflow");
        std::vector<Byte> result;
        result.reserve(n);
        for (std::size_t i=0;i<n;++i) {
            auto [id,off]=translate(va+i);
            result.push_back(pages_.at(id)[off]);
        }
        return result;
    }
    void xor_bytes(Address va,std::size_t n,Byte mask) {
        if(n && n-1>std::numeric_limits<Address>::max()-va)throw std::out_of_range("overflow");
        for(std::size_t i=0;i<n;++i)translate(va+i);
        for(std::size_t i=0;i<n;++i){auto [id,off]=translate(va+i);pages_.at(id)[off]^=mask;}
    }
    void write(Side,Address va,const std::vector<Byte>& data) {
        if (data.size() && data.size()-1>std::numeric_limits<Address>::max()-va) throw std::out_of_range("overflow");
        for (std::size_t i=0;i<data.size();++i) translate(va+i);
        for (std::size_t i=0;i<data.size();++i) {
            auto [id,off]=translate(va+i);
            pages_.at(id)[off]=data[i];
        }
    }
};
}
