#include "memory.hpp"
#include <windows.h>
#include <d3d12.h>
#include <dxgi1_4.h>
#include <wrl/client.h>
#include <intrin.h>
#include <iostream>
#include <string>
namespace stirling {
using Microsoft::WRL::ComPtr;
static void verify(HRESULT hr,const char* label) {
    if(FAILED(hr)) throw std::runtime_error(std::string(label)+" HRESULT "+std::to_string(static_cast<unsigned long>(hr)));
}
static bool intel_cpu() {
    int cpu[4]{};
    __cpuid(cpu,0);
    char vendor[13]{};
    std::memcpy(vendor,cpu+1,4);std::memcpy(vendor+4,cpu+3,4);std::memcpy(vendor+8,cpu+2,4);
    return std::string(vendor)=="GenuineIntel";
}
class NativeStorage final : public GpuStorage {
    ComPtr<ID3D12Device> device_;
    ComPtr<ID3D12CommandQueue> queue_;
    ComPtr<ID3D12CommandAllocator> allocator_;
    ComPtr<ID3D12GraphicsCommandList> list_;
    ComPtr<ID3D12Fence> fence_;
    ComPtr<ID3D12Resource> upload_,readback_;
    std::unordered_map<PageId,ComPtr<ID3D12Resource>> pages_;
    std::uint64_t serial_=0;
    HANDLE event_=nullptr;
    ComPtr<ID3D12Resource> buffer(D3D12_HEAP_TYPE type,D3D12_RESOURCE_STATES state) {
        D3D12_HEAP_PROPERTIES heap{};
        heap.Type=type;heap.CreationNodeMask=1;heap.VisibleNodeMask=1;
        D3D12_RESOURCE_DESC desc{};
        desc.Dimension=D3D12_RESOURCE_DIMENSION_BUFFER;desc.Width=page_size;
        desc.Height=1;desc.DepthOrArraySize=1;desc.MipLevels=1;desc.SampleDesc.Count=1;
        desc.Layout=D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
        ComPtr<ID3D12Resource> resource;
        verify(device_->CreateCommittedResource(&heap,D3D12_HEAP_FLAG_NONE,&desc,state,nullptr,IID_PPV_ARGS(&resource)),"create buffer");
        return resource;
    }
    void copy(ID3D12Resource* dest,std::size_t dest_at,ID3D12Resource* source,std::size_t src_at,std::size_t n) {
        verify(allocator_->Reset(),"allocator reset");
        verify(list_->Reset(allocator_.Get(),nullptr),"list reset");
        list_->CopyBufferRegion(dest,dest_at,source,src_at,n);
        verify(list_->Close(),"list close");
        ID3D12CommandList* lists[]={list_.Get()};
        queue_->ExecuteCommandLists(1,lists);
        verify(queue_->Signal(fence_.Get(),++serial_),"signal");
        verify(fence_->SetEventOnCompletion(serial_,event_),"fence event");
        if(WaitForSingleObject(event_,30000)!=WAIT_OBJECT_0) throw std::runtime_error("GPU fence timeout");
        verify(device_->GetDeviceRemovedReason(),"device state");
    }
    static void bounds(std::size_t offset,std::size_t n) {
        if(offset>page_size||n>page_size-offset) throw std::out_of_range("GPU range");
    }
public:
    NativeStorage() {
        if(!intel_cpu()) throw std::runtime_error("hardware mode requires Intel CPU");
        ComPtr<IDXGIFactory1> factory;
        verify(CreateDXGIFactory1(IID_PPV_ARGS(&factory)),"DXGI factory");
        for(UINT i=0;;++i) {
            ComPtr<IDXGIAdapter1> adapter;
            HRESULT hr=factory->EnumAdapters1(i,&adapter);
            if(hr==DXGI_ERROR_NOT_FOUND) break;
            verify(hr,"enumerate adapter");
            DXGI_ADAPTER_DESC1 desc{};verify(adapter->GetDesc1(&desc),"adapter description");
            if(desc.VendorId!=0x10DE || (desc.Flags&DXGI_ADAPTER_FLAG_SOFTWARE)) continue;
            if(SUCCEEDED(D3D12CreateDevice(adapter.Get(),D3D_FEATURE_LEVEL_12_0,IID_PPV_ARGS(&device_)))) {
                std::wcout<<L"NVIDIA adapter: "<<desc.Description<<L'\n';break;
            }
        }
        if(!device_) throw std::runtime_error("no supported NVIDIA D3D12 adapter");
        D3D12_COMMAND_QUEUE_DESC q{};q.Type=D3D12_COMMAND_LIST_TYPE_COPY;
        verify(device_->CreateCommandQueue(&q,IID_PPV_ARGS(&queue_)),"copy queue");
        verify(device_->CreateCommandAllocator(q.Type,IID_PPV_ARGS(&allocator_)),"allocator");
        verify(device_->CreateCommandList(0,q.Type,allocator_.Get(),nullptr,IID_PPV_ARGS(&list_)),"list");
        verify(list_->Close(),"initial close");
        verify(device_->CreateFence(0,D3D12_FENCE_FLAG_NONE,IID_PPV_ARGS(&fence_)),"create fence");
        upload_=buffer(D3D12_HEAP_TYPE_UPLOAD,D3D12_RESOURCE_STATE_GENERIC_READ);
        readback_=buffer(D3D12_HEAP_TYPE_READBACK,D3D12_RESOURCE_STATE_COPY_DEST);
        event_=CreateEventW(nullptr,FALSE,FALSE,nullptr);
        if(!event_) throw std::runtime_error("fence event creation failed");
    }
    ~NativeStorage() override { if(event_) CloseHandle(event_); }
    void allocate(PageId id) override {
        if(pages_.contains(id)) throw std::invalid_argument("duplicate GPU page");
        pages_.emplace(id,buffer(D3D12_HEAP_TYPE_DEFAULT,D3D12_RESOURCE_STATE_COMMON));
    }
    void release(PageId id) override {pages_.erase(id);}
    void write(PageId id,std::size_t offset,const Byte* data,std::size_t n) override {
        bounds(offset,n);if(!n)return;
        void* ptr=nullptr;D3D12_RANGE no_read{0,0};
        verify(upload_->Map(0,&no_read,&ptr),"map upload");
        std::memcpy(ptr,data,n);
        D3D12_RANGE written{0,n};upload_->Unmap(0,&written);
        copy(pages_.at(id).Get(),offset,upload_.Get(),0,n);
    }
    void read(PageId id,std::size_t offset,Byte* data,std::size_t n) override {
        bounds(offset,n);if(!n)return;
        copy(readback_.Get(),0,pages_.at(id).Get(),offset,n);
        void* ptr=nullptr;D3D12_RANGE range{0,n};
        verify(readback_->Map(0,&range,&ptr),"map readback");
        std::memcpy(data,ptr,n);D3D12_RANGE no_write{0,0};readback_->Unmap(0,&no_write);
    }
};
int hardware_test() {
    NativeStorage gpu;
    OwnedMemory m(gpu);
    m.allocate(1);m.map(0,1);m.map(page_size,1);
    m.write(Side::cpu,0,std::vector<Byte>(page_size,42));
    if(m.read(Side::gpu,page_size,8)!=std::vector<Byte>(8,42)) throw std::runtime_error("native upload mismatch");
    m.write(Side::gpu,page_size+3,{7,8});
    if(m.read(Side::cpu,2,4)!=std::vector<Byte>({42,7,8,42})) throw std::runtime_error("native readback mismatch");
    m.unmap(0);m.unmap(page_size);m.release(1);
    std::cout<<"PASS native D3D12 transfer and physical alias check\n";
    return 0;
}
}
