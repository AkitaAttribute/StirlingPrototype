#include "contracts.hpp"
#include <windows.h>
#include <d3d12.h>
#include <d3dcompiler.h>
#include <dxgi1_4.h>
#include <wrl/client.h>
#include <string_view>
#include <fstream>
#include <iterator>
namespace stirling::native {
using Microsoft::WRL::ComPtr;
static void check(HRESULT hr,const char* message) {
    if(FAILED(hr))throw std::runtime_error(std::string(message)+" HRESULT "+std::to_string(uint32_t(hr)));
}
static ComPtr<ID3D12Device> device(bool warp) {
    ComPtr<IDXGIFactory4> factory;check(CreateDXGIFactory1(IID_PPV_ARGS(&factory)),"DXGI factory");
    ComPtr<ID3D12Device> d;
    if(warp){
        ComPtr<IDXGIAdapter> a;check(factory->EnumWarpAdapter(IID_PPV_ARGS(&a)),"WARP adapter");
        check(D3D12CreateDevice(a.Get(),D3D_FEATURE_LEVEL_12_0,IID_PPV_ARGS(&d)),"WARP device");
    }else{
        for(UINT i=0;;++i){
            ComPtr<IDXGIAdapter1> a;
            auto hr=factory->EnumAdapters1(i,&a);
            if(hr==DXGI_ERROR_NOT_FOUND)break;
            check(hr,"enumerate adapters");DXGI_ADAPTER_DESC1 desc{};check(a->GetDesc1(&desc),"adapter info");
            if(desc.Flags&DXGI_ADAPTER_FLAG_SOFTWARE)continue;
            if(SUCCEEDED(D3D12CreateDevice(a.Get(),D3D_FEATURE_LEVEL_12_0,IID_PPV_ARGS(&d))))break;
        }
        if(!d)throw std::runtime_error("No D3D12 hardware device");
    }
    return d;
}
static ComPtr<ID3D12Resource> buffer(ID3D12Device* d,uint64_t size,D3D12_HEAP_TYPE heap,
                                    D3D12_RESOURCE_STATES state,D3D12_RESOURCE_FLAGS flags=D3D12_RESOURCE_FLAG_NONE){
    D3D12_HEAP_PROPERTIES props{};props.Type=heap;props.CreationNodeMask=1;props.VisibleNodeMask=1;
    D3D12_RESOURCE_DESC desc{};desc.Dimension=D3D12_RESOURCE_DIMENSION_BUFFER;desc.Width=size;desc.Height=1;
    desc.DepthOrArraySize=1;desc.MipLevels=1;desc.SampleDesc.Count=1;desc.Layout=D3D12_TEXTURE_LAYOUT_ROW_MAJOR;desc.Flags=flags;
    ComPtr<ID3D12Resource> r;
    check(d->CreateCommittedResource(&props,D3D12_HEAP_FLAG_NONE,&desc,state,nullptr,IID_PPV_ARGS(&r)),"buffer");
    return r;
}
// One thread group handles one dirty physical page. CPU provides page index
// and authoritative bytes once; GPU performs scatter to the persistent arena.
// The XOR operation stands in for a GPU producer and never maps the arena.
static constexpr char shader[]=R"(
ByteAddressBuffer packets : register(t0);
RWByteAddressBuffer arena : register(u0);
cbuffer Control : register(b0){ uint mode; uint mask; };
[numthreads(256,1,1)]
void main(uint3 g:SV_GroupID,uint3 t:SV_GroupThreadID){
    uint record=g.x*(mode==0 ? 4100 : 4);
    uint dst=packets.Load(record)*4096+t.x*16;
    if(mode==0)arena.Store4(dst,packets.Load4(record+4+t.x*16));
    else arena.Store4(dst,arena.Load4(dst)^uint4(mask,mask,mask,mask));
}
)";
class D3DMemory final : public Device {
    static constexpr uint32_t batch_pages=2048;
    struct Slot {
        ComPtr<ID3D12CommandAllocator> allocator;
        ComPtr<ID3D12GraphicsCommandList> list;
        ComPtr<ID3D12Resource> upload;
        uint8_t* mapped=nullptr;
        uint64_t fence=0;
        ~Slot(){if(mapped&&upload)upload->Unmap(0,nullptr);}
    };
    struct Event {
        HANDLE handle=CreateEventW(nullptr,FALSE,FALSE,nullptr);
        Event(){if(!handle)throw std::runtime_error("CreateEvent");}
        ~Event(){CloseHandle(handle);}
    };
    uint32_t pages_;
    ComPtr<ID3D12Device> device_;
    ComPtr<ID3D12CommandQueue> queue_;
    ComPtr<ID3D12Fence> fence_;
    ComPtr<ID3D12Resource> arena_,readback_;
    ComPtr<ID3D12RootSignature> root_;
    ComPtr<ID3D12PipelineState> pipeline_;
    Event event_;
    std::array<Slot,3> ring_;
    uint64_t issued_=0;
    size_t next_=0;
    uint64_t submits_=0, waits_=0, dispatches_=0;
    void wait(uint64_t value){
        auto completed=fence_->GetCompletedValue();
        if(completed==UINT64_MAX)throw std::runtime_error("device removed");
        if(completed>=value)return;
        ++waits_;check(fence_->SetEventOnCompletion(value,event_.handle),"fence event");
        if(WaitForSingleObject(event_.handle,60000)!=WAIT_OBJECT_0)throw std::runtime_error("GPU fence timeout");
        if(fence_->GetCompletedValue()==UINT64_MAX)throw std::runtime_error("device removed");
    }
    Slot& begin(){
        auto& s=ring_[next_++%ring_.size()];wait(s.fence);
        check(s.allocator->Reset(),"allocator reset");check(s.list->Reset(s.allocator.Get(),pipeline_.Get()),"list reset");
        return s;
    }
    void end(Slot& s){
        check(s.list->Close(),"list close");ID3D12CommandList* lists[]={s.list.Get()};
        queue_->ExecuteCommandLists(1,lists);
        s.fence=++issued_;check(queue_->Signal(fence_.Get(),issued_),"queue signal");++submits_;
    }
    void dispatch(Slot& s,uint32_t count,uint32_t mode,uint8_t mask){
        const uint32_t constants[]{mode,uint32_t(mask)*0x01010101u};
        s.list->SetComputeRootSignature(root_.Get());
        s.list->SetComputeRootShaderResourceView(0,s.upload->GetGPUVirtualAddress());
        s.list->SetComputeRootUnorderedAccessView(1,arena_->GetGPUVirtualAddress());
        s.list->SetComputeRoot32BitConstants(2,2,constants,0);
        s.list->Dispatch(count,1,1);++dispatches_;
        D3D12_RESOURCE_BARRIER b{};b.Type=D3D12_RESOURCE_BARRIER_TYPE_UAV;b.UAV.pResource=arena_.Get();
        s.list->ResourceBarrier(1,&b);end(s);
    }
    void transition(Slot& s,D3D12_RESOURCE_STATES before,D3D12_RESOURCE_STATES after){
        D3D12_RESOURCE_BARRIER b{};b.Type=D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
        b.Transition={arena_.Get(),D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,before,after};
        s.list->ResourceBarrier(1,&b);
    }
public:
    D3DMemory(uint32_t pages,bool warp):pages_(pages),device_(device(warp)){
        if(!pages || uint64_t(pages)*page_bytes>UINT32_MAX)throw std::invalid_argument("arena exceeds shader address range");
        auto* d=device_.Get();
        D3D12_COMMAND_QUEUE_DESC q{};q.Type=D3D12_COMMAND_LIST_TYPE_DIRECT;
        check(d->CreateCommandQueue(&q,IID_PPV_ARGS(&queue_)),"queue");
        check(d->CreateFence(0,D3D12_FENCE_FLAG_NONE,IID_PPV_ARGS(&fence_)),"fence");
        arena_=buffer(d,uint64_t(pages)*page_bytes,D3D12_HEAP_TYPE_DEFAULT,D3D12_RESOURCE_STATE_UNORDERED_ACCESS,D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
        readback_=buffer(d,page_bytes,D3D12_HEAP_TYPE_READBACK,D3D12_RESOURCE_STATE_COPY_DEST);
        D3D12_ROOT_PARAMETER p[3]{};
        p[0].ParameterType=D3D12_ROOT_PARAMETER_TYPE_SRV;p[0].Descriptor.ShaderRegister=0;
        p[1].ParameterType=D3D12_ROOT_PARAMETER_TYPE_UAV;p[1].Descriptor.ShaderRegister=0;
        p[2].ParameterType=D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS;p[2].Constants={0,0,2};
        for(auto& a:p)a.ShaderVisibility=D3D12_SHADER_VISIBILITY_ALL;
        D3D12_ROOT_SIGNATURE_DESC rs{};rs.NumParameters=3;rs.pParameters=p;
        ComPtr<ID3DBlob> serialized,errors,code;
        check(D3D12SerializeRootSignature(&rs,D3D_ROOT_SIGNATURE_VERSION_1,&serialized,&errors),"root signature");
        check(d->CreateRootSignature(0,serialized->GetBufferPointer(),serialized->GetBufferSize(),IID_PPV_ARGS(&root_)),"create root signature");
        auto hr=D3DCompile(shader,sizeof(shader)-1,nullptr,nullptr,nullptr,"main","cs_5_1",D3DCOMPILE_OPTIMIZATION_LEVEL3,0,&code,&errors);
        if(FAILED(hr)&&errors)std::cerr<<static_cast<const char*>(errors->GetBufferPointer())<<'\n';
        check(hr,"scatter shader");
        D3D12_COMPUTE_PIPELINE_STATE_DESC ps{};ps.pRootSignature=root_.Get();ps.CS={code->GetBufferPointer(),code->GetBufferSize()};
        check(d->CreateComputePipelineState(&ps,IID_PPV_ARGS(&pipeline_)),"scatter PSO");
        for(auto& s:ring_){
            check(d->CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT,IID_PPV_ARGS(&s.allocator)),"allocator");
            check(d->CreateCommandList(0,D3D12_COMMAND_LIST_TYPE_DIRECT,s.allocator.Get(),pipeline_.Get(),IID_PPV_ARGS(&s.list)),"list");
            check(s.list->Close(),"initial list close");
            s.upload=buffer(d,uint64_t(batch_pages)*(page_bytes+4),D3D12_HEAP_TYPE_UPLOAD,D3D12_RESOURCE_STATE_GENERIC_READ);
            void* ptr=nullptr;D3D12_RANGE no_read{0,0};check(s.upload->Map(0,&no_read,&ptr),"persistent upload map");s.mapped=static_cast<uint8_t*>(ptr);
        }
    }
    ~D3DMemory() override {try{wait(issued_);}catch(...){}}
    uint32_t capacity() const override{return pages_;}
    void upload(std::span<const Update> updates) override{
        while(!updates.empty()){
            auto batch=updates.first(std::min<size_t>(batch_pages,updates.size()));
            auto& s=begin();
            for(size_t i=0;i<batch.size();++i){
                auto* p=s.mapped+i*(page_bytes+4);
                std::memcpy(p,&batch[i].page,4);std::memcpy(p+4,batch[i].data->data(),page_bytes);
            }
            dispatch(s,uint32_t(batch.size()),0,0);updates=updates.subspan(batch.size());
        }
    }
    void xor_pages(std::span<const uint32_t> ids,uint8_t mask) override{
        while(!ids.empty()){
            auto batch=ids.first(std::min<size_t>(batch_pages,ids.size()));
            auto& s=begin();std::memcpy(s.mapped,batch.data(),batch.size_bytes());
            dispatch(s,uint32_t(batch.size()),1,mask);ids=ids.subspan(batch.size());
        }
    }
    void read(uint32_t id,Page& out) override{
        if(id>=pages_)throw std::out_of_range("readback page");
        auto& s=begin();transition(s,D3D12_RESOURCE_STATE_UNORDERED_ACCESS,D3D12_RESOURCE_STATE_COPY_SOURCE);
        s.list->CopyBufferRegion(readback_.Get(),0,arena_.Get(),uint64_t(id)*page_bytes,page_bytes);
        transition(s,D3D12_RESOURCE_STATE_COPY_SOURCE,D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
        end(s);wait(s.fence);
        void* p=nullptr;D3D12_RANGE bytes{0,page_bytes};check(readback_->Map(0,&bytes,&p),"readback map");
        std::memcpy(out.data(),p,page_bytes);D3D12_RANGE no_write{0,0};readback_->Unmap(0,&no_write);
    }
    void validate_live_scatter(const char* file){
        std::ifstream f(file,std::ios::binary);
        if(!f)throw std::runtime_error("cannot open live scatter shader");
        std::string code_text((std::istreambuf_iterator<char>(f)),std::istreambuf_iterator<char>());
        ComPtr<ID3DBlob> code,errors;
        auto hr=D3DCompile(code_text.data(),code_text.size(),file,nullptr,nullptr,"main","cs_5_1",D3DCOMPILE_OPTIMIZATION_LEVEL3,0,&code,&errors);
        if(FAILED(hr)&&errors)std::cerr<<static_cast<const char*>(errors->GetBufferPointer())<<'\n';
        check(hr,"live scatter compile");
        ComPtr<ID3D12RootSignature> root;
        check(device_->CreateRootSignature(0,code->GetBufferPointer(),code->GetBufferSize(),IID_PPV_ARGS(&root)),"live scatter root");
        D3D12_COMPUTE_PIPELINE_STATE_DESC ps{};
        ps.pRootSignature=root.Get();ps.CS={code->GetBufferPointer(),code->GetBufferSize()};
        ComPtr<ID3D12PipelineState> pipeline;
        check(device_->CreateComputePipelineState(&ps,IID_PPV_ARGS(&pipeline)),"live scatter pipeline");
        Page initial{};initial.fill(0xA5);
        std::vector<Update> zero;
        for(uint32_t i=0;i<pages_;++i)zero.push_back({i,&initial});
        upload(zero);
        std::vector<uint8_t> expected(size_t(pages_)*page_bytes,0xA5);
        constexpr uint32_t count=1500,header_at=16;
        uint32_t payload=header_at+count*8, dest=4;
        auto& slot=begin();
        auto store=[&](uint32_t at,uint32_t x){std::memcpy(slot.mapped+at,&x,4);};
        for(uint32_t i=0;i<count;++i){
            uint32_t words=i%64+1,n=words*4;
            require(size_t(dest)+n<=expected.size(),"scatter test destination");
            for(uint32_t j=0;j<n;++j)expected[dest+j]=uint8_t(i*13+j*71);
            if(words==1){
                uint32_t value=0;std::memcpy(&value,expected.data()+dest,4);
                store(header_at+i*8,dest|1);store(header_at+i*8+4,value);
            }else{
                store(header_at+i*8,dest);store(header_at+i*8+4,(payload/4)|((words-1)<<26));
                std::memcpy(slot.mapped+payload,expected.data()+dest,n);payload+=n;
            }
            dest+=n+4;
        }
        auto run=[&](Slot& s,uint32_t at,uint32_t records,bool compact){
            uint32_t c[]={at,records|(compact?0x80000000u:0)};
            s.list->SetComputeRootSignature(root.Get());
            s.list->SetPipelineState(pipeline.Get());
            s.list->SetComputeRoot32BitConstants(0,2,c,0);
            s.list->SetComputeRootShaderResourceView(1,s.upload->GetGPUVirtualAddress());
            s.list->SetComputeRootUnorderedAccessView(2,arena_->GetGPUVirtualAddress());
            s.list->Dispatch((records+63)/64,1,1);
            D3D12_RESOURCE_BARRIER b{};b.Type=D3D12_RESOURCE_BARRIER_TYPE_UAV;b.UAV.pResource=arena_.Get();
            s.list->ResourceBarrier(1,&b);end(s);
        };
        // Nonzero header offset, partial last workgroup, then legacy pairs.
        // Both submissions are fence-owned and ordered on the same queue.
        run(slot,header_at,count,true);
        auto& old=begin();
        const uint32_t legacy_offsets[]={0,4,12};
        for(uint32_t i=0;i<3;++i){
            uint32_t value=0x78563412u+i;
            std::memcpy(old.mapped+i*8,&legacy_offsets[i],4);
            std::memcpy(old.mapped+i*8+4,&value,4);
            std::memcpy(expected.data()+legacy_offsets[i],&value,4);
        }
        run(old,0,3,false);
        for(uint32_t id=0;id<pages_;++id){
            Page actual{};read(id,actual);
            require(std::equal(actual.begin(),actual.end(),expected.begin()+size_t(id)*page_bytes),"live scatter byte divergence");
        }
        std::cout<<"PASS actual live scatter shader: "<<count<<" compact packets, 3 legacy pairs, all 64 widths and unchanged guard bytes\n";
    }
    void report(){wait(issued_);std::cout<<"Native queue submissions="<<submits_<<" GPU dispatches="<<dispatches_<<" blocking fence waits="<<waits_<<'\n';}
};
}
int main(int argc,char** argv){
    using namespace stirling::native;
    try{
        if(argc==3 && std::string_view(argv[1])=="--warp-scatter"){
            D3DMemory gpu(64,true);gpu.validate_live_scatter(argv[2]);return 0;
        }
        if(argc!=2 || (std::string_view(argv[1])!="--warp" && std::string_view(argv[1])!="--hardware")){
            std::cout<<"Independent Stirling memory runtime. Guest title execution is not implemented.\nUsage: --warp | --hardware\n";
            return argc==1?0:2;
        }
        const bool warp=std::string_view(argv[1])=="--warp";
        boundary_tests();
        {D3DMemory tiny_device(64,warp);differential(tiny_device);tiny_device.report();}
        {D3DMemory large(8192,warp);observed_workload(large);large.report();}
        return 0;
    }catch(const std::exception& e){std::cerr<<"FAIL: "<<e.what()<<'\n';return 1;}
}
