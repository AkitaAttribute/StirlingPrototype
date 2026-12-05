#include "memory.hpp"
#include <windows.h>
#include <d3d12.h>
#include <dxgi1_4.h>
#include <wrl/client.h>
#include <intrin.h>
#include <iostream>
#include <string>
#include <utility>
namespace stirling {
using Microsoft::WRL::ComPtr;
static void verify(HRESULT hr,const char* label) {
    if(FAILED(hr)) throw std::runtime_error(std::string(label)+" HRESULT "+std::to_string(static_cast<unsigned long>(hr)));
}
static bool intel_cpu() {
    int cpu[4]{};__cpuid(cpu,0);
    char vendor[13]{};
    std::memcpy(vendor,cpu+1,4);std::memcpy(vendor+4,cpu+3,4);std::memcpy(vendor+8,cpu+2,4);
    return std::string(vendor)=="GenuineIntel";
}
class NativeStorage final : public GpuStorage {
    static constexpr std::size_t arena_bytes=16*1024*1024;
    static constexpr std::size_t upload_bytes=4*1024*1024;
    static constexpr std::size_t slots=arena_bytes/page_size;
    struct Location {std::size_t arena,slot;};
    struct Flight {
        ComPtr<ID3D12CommandAllocator> allocator;
        ComPtr<ID3D12GraphicsCommandList> list;
        ComPtr<ID3D12Resource> upload;
        Byte* mapped=nullptr;
        std::size_t used=0;
        std::uint64_t fence=0;
        bool open=false,dirty=false;
    };
    ComPtr<ID3D12Device> device_;
    ComPtr<ID3D12CommandQueue> queue_;
    ComPtr<ID3D12Fence> fence_;
    ComPtr<ID3D12Resource> readback_;
    std::vector<ComPtr<ID3D12Resource>> arenas_;
    std::vector<Location> free_;
    std::unordered_map<PageId,Location> pages_;
    std::array<Flight,3> flights_{};
    std::uint64_t serial_=0,submissions_=0,waits_=0;
    std::size_t current_=0;
    HANDLE event_=nullptr;
    ComPtr<ID3D12Resource> buffer(D3D12_HEAP_TYPE type,D3D12_RESOURCE_STATES state,UINT64 bytes) {
        D3D12_HEAP_PROPERTIES heap{};
        heap.Type=type;heap.CreationNodeMask=1;heap.VisibleNodeMask=1;
        D3D12_RESOURCE_DESC desc{};
        desc.Dimension=D3D12_RESOURCE_DIMENSION_BUFFER;desc.Width=bytes;
        desc.Height=1;desc.DepthOrArraySize=1;desc.MipLevels=1;desc.SampleDesc.Count=1;
        desc.Layout=D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
        ComPtr<ID3D12Resource> resource;
        verify(device_->CreateCommittedResource(&heap,D3D12_HEAP_FLAG_NONE,&desc,state,nullptr,IID_PPV_ARGS(&resource)),"create buffer");
        return resource;
    }
    void wait(std::uint64_t value) {
        auto completed=fence_->GetCompletedValue();
        if(completed==UINT64_MAX)verify(device_->GetDeviceRemovedReason(),"device removed");
        if(completed>=value)return;
        ++waits_;
        verify(fence_->SetEventOnCompletion(value,event_),"fence event");
        if(WaitForSingleObject(event_,30000)!=WAIT_OBJECT_0)throw std::runtime_error("GPU fence timeout");
        verify(device_->GetDeviceRemovedReason(),"device state");
    }
    Flight& open() {
        auto& f=flights_[current_];
        if(!f.open) {
            wait(f.fence);verify(f.allocator->Reset(),"allocator reset");
            verify(f.list->Reset(f.allocator.Get(),nullptr),"list reset");
            f.used=0;f.dirty=false;f.open=true;
        }
        return f;
    }
    std::uint64_t submit() {
        auto& f=flights_[current_];
        if(!f.open||!f.dirty)return serial_;
        verify(f.list->Close(),"list close");
        ID3D12CommandList* lists[]={f.list.Get()};
        queue_->ExecuteCommandLists(1,lists);
        verify(queue_->Signal(fence_.Get(),++serial_),"signal");
        f.fence=serial_;f.open=false;f.dirty=false;
        ++submissions_;
        current_=(current_+1)%flights_.size();
        return serial_;
    }
    static void bounds(std::size_t offset,std::size_t n) {
        if(offset>page_size||n>page_size-offset)throw std::out_of_range("GPU range");
    }
public:
    NativeStorage() {
        if(!intel_cpu())throw std::runtime_error("hardware mode requires Intel CPU");
        ComPtr<IDXGIFactory1> factory;verify(CreateDXGIFactory1(IID_PPV_ARGS(&factory)),"DXGI factory");
        for(UINT i=0;;++i) {
            ComPtr<IDXGIAdapter1> adapter;HRESULT hr=factory->EnumAdapters1(i,&adapter);
            if(hr==DXGI_ERROR_NOT_FOUND)break;
            verify(hr,"enumerate adapter");
            DXGI_ADAPTER_DESC1 desc{};verify(adapter->GetDesc1(&desc),"adapter description");
            if(desc.VendorId!=0x10DE||(desc.Flags&DXGI_ADAPTER_FLAG_SOFTWARE))continue;
            if(SUCCEEDED(D3D12CreateDevice(adapter.Get(),D3D_FEATURE_LEVEL_12_0,IID_PPV_ARGS(&device_)))) {
                std::wcout<<L"NVIDIA adapter: "<<desc.Description<<L'\n';break;
            }
        }
        if(!device_)throw std::runtime_error("no supported NVIDIA D3D12 adapter");
        D3D12_COMMAND_QUEUE_DESC q{};q.Type=D3D12_COMMAND_LIST_TYPE_COPY;
        verify(device_->CreateCommandQueue(&q,IID_PPV_ARGS(&queue_)),"copy queue");
        verify(device_->CreateFence(0,D3D12_FENCE_FLAG_NONE,IID_PPV_ARGS(&fence_)),"create fence");
        readback_=buffer(D3D12_HEAP_TYPE_READBACK,D3D12_RESOURCE_STATE_COPY_DEST,page_size);
        for(auto& f:flights_) {
            verify(device_->CreateCommandAllocator(q.Type,IID_PPV_ARGS(&f.allocator)),"allocator");
            verify(device_->CreateCommandList(0,q.Type,f.allocator.Get(),nullptr,IID_PPV_ARGS(&f.list)),"list");
            verify(f.list->Close(),"initial close");
            f.upload=buffer(D3D12_HEAP_TYPE_UPLOAD,D3D12_RESOURCE_STATE_GENERIC_READ,upload_bytes);
            void* ptr=nullptr;D3D12_RANGE empty{0,0};
            verify(f.upload->Map(0,&empty,&ptr),"map upload");f.mapped=static_cast<Byte*>(ptr);
        }
        event_=CreateEventW(nullptr,FALSE,FALSE,nullptr);
        if(!event_)throw std::runtime_error("fence event creation failed");
    }
    ~NativeStorage() override {
        try{wait(submit());}catch(...){}
        for(auto& f:flights_)if(f.mapped)f.upload->Unmap(0,nullptr);
        if(event_)CloseHandle(event_);
    }
    void allocate(PageId id) override {
        if(pages_.contains(id))throw std::invalid_argument("duplicate GPU page");
        if(free_.empty()) {
            auto index=arenas_.size();
            arenas_.push_back(buffer(D3D12_HEAP_TYPE_DEFAULT,D3D12_RESOURCE_STATE_COMMON,arena_bytes));
            for(std::size_t i=slots;i>0;--i)free_.push_back({index,i-1});
        }
        pages_.emplace(id,free_.back());free_.pop_back();
    }
    void release(PageId id) override {
        free_.push_back(pages_.at(id));pages_.erase(id);
    }
    void write(PageId id,std::size_t offset,const Byte* data,std::size_t n) override {
        bounds(offset,n);if(!n)return;
        auto location=pages_.at(id);
        if(open().used+n>upload_bytes)submit();
        auto& f=open();
        std::memcpy(f.mapped+f.used,data,n);
        f.list->CopyBufferRegion(arenas_[location.arena].Get(),location.slot*page_size+offset,f.upload.Get(),f.used,n);
        f.used+=n;f.dirty=true;
    }
    void read(PageId id,std::size_t offset,Byte* data,std::size_t n) override {
        bounds(offset,n);if(!n)return;
        auto location=pages_.at(id);
        submit();
        auto& f=open();
        f.list->CopyBufferRegion(readback_.Get(),0,arenas_[location.arena].Get(),location.slot*page_size+offset,n);
        f.dirty=true;wait(submit());
        void* ptr=nullptr;D3D12_RANGE range{0,n};
        verify(readback_->Map(0,&range,&ptr),"map readback");
        std::memcpy(data,ptr,n);D3D12_RANGE no_write{0,0};readback_->Unmap(0,&no_write);
    }
    std::size_t arena_count() const{return arenas_.size();}
    std::uint64_t submissions() const{return submissions_;}
    std::uint64_t waits() const{return waits_;}
    void finish(){wait(submit());}
};
int hardware_test() {
    NativeStorage gpu;
    OwnedMemory m(gpu);
    m.allocate(1);m.map(0,1);m.map(page_size,1);
    m.write(Side::cpu,0,std::vector<Byte>(page_size,42));
    if(m.read(Side::gpu,page_size,8)!=std::vector<Byte>(8,42))throw std::runtime_error("native upload mismatch");
    m.write(Side::gpu,page_size+3,{7,8});
    if(m.read(Side::cpu,2,4)!=std::vector<Byte>({42,7,8,42}))throw std::runtime_error("native readback mismatch");
    m.unmap(0);m.unmap(page_size);m.release(1);
    auto before=gpu.submissions();
    constexpr unsigned n=2048;
    for(unsigned i=0;i<n;++i) {
        m.allocate(i);m.map(static_cast<Address>(i)*page_size,i);
        m.write(Side::gpu,static_cast<Address>(i)*page_size,std::vector<Byte>(page_size,static_cast<Byte>(i)));
    }
    gpu.finish();
    if(gpu.arena_count()!=1||gpu.submissions()-before>3)throw std::runtime_error("native batching regression");
    for(unsigned i=0;i<n;i+=127)
        if(m.read(Side::cpu,static_cast<Address>(i)*page_size,1)[0]!=static_cast<Byte>(i))throw std::runtime_error("arena content divergence");
    for(unsigned i=0;i<n;++i){m.unmap(static_cast<Address>(i)*page_size);m.release(i);}
    std::cout<<"PASS native D3D12 memory arena, alias and upload batching; submissions "<<gpu.submissions()<<", CPU waits "<<gpu.waits()<<"\n";
    return 0;
}
}
