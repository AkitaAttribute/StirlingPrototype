#include <windows.h>
#include <d3d12.h>
#include <dxgi1_4.h>
#include <d3dcompiler.h>
#include <wrl/client.h>
#include <algorithm>
#include <chrono>
#include <cstdint>
#include <cstring>
#include <iostream>
#include <stdexcept>
#include <string>
#include <vector>
#include <intrin.h>
using Microsoft::WRL::ComPtr;
using Clock = std::chrono::steady_clock;
static double ms(Clock::time_point a, Clock::time_point b) { return std::chrono::duration<double,std::milli>(b-a).count(); }
static void check(HRESULT h,const char* where) { if(FAILED(h)) throw std::runtime_error(std::string(where)+": "+std::to_string(static_cast<unsigned long>(h))); }
static void expect(bool b,const char* where) { if(!b) throw std::runtime_error(where); }
static ComPtr<ID3D12Resource> buffer(ID3D12Device* d,UINT64 bytes,D3D12_HEAP_TYPE heap,D3D12_RESOURCE_STATES state,D3D12_RESOURCE_FLAGS flags=D3D12_RESOURCE_FLAG_NONE) {
    D3D12_HEAP_PROPERTIES p{};p.Type=heap;p.CreationNodeMask=p.VisibleNodeMask=1;
    D3D12_RESOURCE_DESC r{};r.Dimension=D3D12_RESOURCE_DIMENSION_BUFFER;r.Width=bytes;r.Height=1;r.DepthOrArraySize=1;r.MipLevels=1;r.SampleDesc.Count=1;r.Layout=D3D12_TEXTURE_LAYOUT_ROW_MAJOR;r.Flags=flags;
    ComPtr<ID3D12Resource> out;check(d->CreateCommittedResource(&p,D3D12_HEAP_FLAG_NONE,&r,state,nullptr,IID_PPV_ARGS(&out)),"buffer");return out;
}
static void transition(ID3D12GraphicsCommandList* l,ID3D12Resource* r,D3D12_RESOURCE_STATES a,D3D12_RESOURCE_STATES b) {
    D3D12_RESOURCE_BARRIER x{};x.Type=D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;x.Transition={r,D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,a,b};l->ResourceBarrier(1,&x);
}
struct Workload { const char* name; UINT jobs,calls,lists,upload_mib,readback_kib; };
static constexpr Workload workloads[]={{"steady",5229,41760,228,49,1127},{"heavy",8860,63388,248,84,1741},{"streaming_burst",12892,98293,269,410,2356}};
static const char shader[]=R"(
ByteAddressBuffer src : register(t0);
RWByteAddressBuffer dst : register(u0);
cbuffer Params : register(b0) { uint job; uint unused; };
groupshared uint lanes[64];
[numthreads(64,1,1)]
void main(uint i:SV_GroupIndex) {
    lanes[i]=src.Load((job*64+i)*4);
    GroupMemoryBarrierWithGroupSync();
    for(uint step=32;step>0;step>>=1) {
        if(i<step) lanes[i]+=lanes[i+step];
        GroupMemoryBarrierWithGroupSync();
    }
    if(i==0) dst.Store(job*4,lanes[0]);
}
)";
struct Handle { HANDLE value=CreateEventW(nullptr,FALSE,FALSE,nullptr); ~Handle(){if(value)CloseHandle(value);} };
int main(int argc,char** argv) try {
    const bool full_warp=argc==2 && std::string(argv[1])=="--warp-full";
    const bool warp=full_warp || (argc==2 && std::string(argv[1])=="--warp");
    if(argc!=1&&!warp) throw std::runtime_error("usage: StirlingWorkload [--warp|--warp-full]");
    ComPtr<IDXGIFactory4> factory;check(CreateDXGIFactory1(IID_PPV_ARGS(&factory)),"factory");
    ComPtr<IDXGIAdapter1> adapter;
    if(warp) check(factory->EnumWarpAdapter(IID_PPV_ARGS(&adapter)),"WARP adapter");
    else {
        int id[4];__cpuid(id,0);expect(id[1]==0x756e6547&&id[3]==0x49656e69&&id[2]==0x6c65746e,"Intel CPU required");
        for(UINT i=0;;++i) {
            ComPtr<IDXGIAdapter1> candidate;
            HRESULT hr=factory->EnumAdapters1(i,&candidate);
            if(hr==DXGI_ERROR_NOT_FOUND)break;check(hr,"enumerate adapter");
            DXGI_ADAPTER_DESC1 desc{};check(candidate->GetDesc1(&desc),"adapter desc");
            if(desc.VendorId==0x10de&&!(desc.Flags&DXGI_ADAPTER_FLAG_SOFTWARE)&&SUCCEEDED(D3D12CreateDevice(candidate.Get(),D3D_FEATURE_LEVEL_12_0,__uuidof(ID3D12Device),nullptr))) {adapter=candidate;break;}
        }
        expect(adapter.Get()!=nullptr,"NVIDIA adapter required; no software fallback");
    }
    DXGI_ADAPTER_DESC1 desc{};check(adapter->GetDesc1(&desc),"adapter desc");
    std::wcout<<L"adapter="<<desc.Description<<L" vram_bytes="<<desc.DedicatedVideoMemory<<L" warp="<<warp<<L"\n";
    ComPtr<ID3D12Device> d;check(D3D12CreateDevice(adapter.Get(),D3D_FEATURE_LEVEL_12_0,IID_PPV_ARGS(&d)),"device");
    D3D12_FEATURE_DATA_D3D12_OPTIONS options{};check(d->CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS,&options,sizeof(options)),"binding tier");
    if(!warp) expect(options.ResourceBindingTier>=D3D12_RESOURCE_BINDING_TIER_2,"large descriptor heap unsupported");
    D3D12_COMMAND_QUEUE_DESC qdesc{};qdesc.Type=D3D12_COMMAND_LIST_TYPE_DIRECT;
    ComPtr<ID3D12CommandQueue> q;check(d->CreateCommandQueue(&qdesc,IID_PPV_ARGS(&q)),"queue");
    ComPtr<ID3D12Fence> fence;check(d->CreateFence(0,D3D12_FENCE_FLAG_NONE,IID_PPV_ARGS(&fence)),"fence");
    Handle event;expect(event.value!=nullptr,"event");UINT64 fence_value=0,frequency=0;
    const bool gpu_clock=SUCCEEDED(q->GetTimestampFrequency(&frequency))&&frequency>0;
    D3D12_QUERY_HEAP_DESC query_desc{};query_desc.Type=D3D12_QUERY_HEAP_TYPE_TIMESTAMP;query_desc.Count=2;
    ComPtr<ID3D12QueryHeap> query;
    if(gpu_clock) check(d->CreateQueryHeap(&query_desc,IID_PPV_ARGS(&query)),"timestamp heap");
    auto timestamps=buffer(d.Get(),16,D3D12_HEAP_TYPE_READBACK,D3D12_RESOURCE_STATE_COPY_DEST);
    D3D12_DESCRIPTOR_RANGE ranges[2]{};
    ranges[0]={D3D12_DESCRIPTOR_RANGE_TYPE_SRV,1,0,0,0};ranges[1]={D3D12_DESCRIPTOR_RANGE_TYPE_UAV,1,0,0,1};
    D3D12_ROOT_PARAMETER params[2]{};params[0].ParameterType=D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;params[0].DescriptorTable={2,ranges};
    params[1].ParameterType=D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS;params[1].Constants={0,0,2};
    D3D12_ROOT_SIGNATURE_DESC rsdesc{};rsdesc.NumParameters=2;rsdesc.pParameters=params;
    ComPtr<ID3DBlob> sig,error,code;check(D3D12SerializeRootSignature(&rsdesc,D3D_ROOT_SIGNATURE_VERSION_1,&sig,&error),"serialize root signature");
    ComPtr<ID3D12RootSignature> rs;check(d->CreateRootSignature(0,sig->GetBufferPointer(),sig->GetBufferSize(),IID_PPV_ARGS(&rs)),"root signature");
    auto began=Clock::now();
    check(D3DCompile(shader,sizeof(shader)-1,nullptr,nullptr,nullptr,"main","cs_5_1",D3DCOMPILE_OPTIMIZATION_LEVEL3,0,&code,&error),"compile shader");
    auto compiled=Clock::now();
    D3D12_COMPUTE_PIPELINE_STATE_DESC pd{};pd.pRootSignature=rs.Get();pd.CS={code->GetBufferPointer(),code->GetBufferSize()};
    ComPtr<ID3D12PipelineState> pso;check(d->CreateComputePipelineState(&pd,IID_PPV_ARGS(&pso)),"pipeline");
    std::cout<<"compile_ms="<<ms(began,compiled)<<" pso_ms="<<ms(compiled,Clock::now())<<"\n";
    for(auto w:workloads) {
        if(warp&&!full_warp){w.jobs=64;w.calls=512;w.lists=8;w.upload_mib=2;w.readback_kib=64;}
        UINT64 upload_bytes=UINT64(w.upload_mib)*1024*1024, read_bytes=UINT64(w.readback_kib)*1024;
        auto upload=buffer(d.Get(),upload_bytes,D3D12_HEAP_TYPE_UPLOAD,D3D12_RESOURCE_STATE_GENERIC_READ);
        auto source=buffer(d.Get(),upload_bytes,D3D12_HEAP_TYPE_DEFAULT,D3D12_RESOURCE_STATE_COPY_DEST);
        auto result=buffer(d.Get(),UINT64(w.jobs)*4,D3D12_HEAP_TYPE_DEFAULT,D3D12_RESOURCE_STATE_UNORDERED_ACCESS,D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
        auto readback=buffer(d.Get(),read_bytes+UINT64(w.jobs)*4,D3D12_HEAP_TYPE_READBACK,D3D12_RESOURCE_STATE_COPY_DEST);
        void* mapped=nullptr;D3D12_RANGE none{0,0};check(upload->Map(0,&none,&mapped),"map upload");
        auto input=static_cast<UINT*>(mapped);
        for(UINT64 i=0;i<upload_bytes/4;++i)input[i]=static_cast<UINT>(i%251);
        upload->Unmap(0,nullptr);
        D3D12_DESCRIPTOR_HEAP_DESC hd{};hd.Type=D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;hd.NumDescriptors=warp&&!full_warp?128:1000000;hd.Flags=D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE;
        ComPtr<ID3D12DescriptorHeap> heap;check(d->CreateDescriptorHeap(&hd,IID_PPV_ARGS(&heap)),"descriptor heap");
        UINT increment=d->GetDescriptorHandleIncrementSize(hd.Type);
        auto cpu=[&](UINT i){auto h=heap->GetCPUDescriptorHandleForHeapStart();h.ptr+=SIZE_T(i)*increment;return h;};
        auto gpu=[&](UINT i){auto h=heap->GetGPUDescriptorHandleForHeapStart();h.ptr+=UINT64(i)*increment;return h;};
        const UINT slots[3]={0,warp&&!full_warp?62u:606265u,warp&&!full_warp?124u:737853u};
        D3D12_SHADER_RESOURCE_VIEW_DESC srv{};srv.Format=DXGI_FORMAT_R32_TYPELESS;srv.ViewDimension=D3D12_SRV_DIMENSION_BUFFER;srv.Shader4ComponentMapping=D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;srv.Buffer.NumElements=static_cast<UINT>(upload_bytes/4);srv.Buffer.Flags=D3D12_BUFFER_SRV_FLAG_RAW;
        D3D12_UNORDERED_ACCESS_VIEW_DESC uav{};uav.Format=DXGI_FORMAT_R32_TYPELESS;uav.ViewDimension=D3D12_UAV_DIMENSION_BUFFER;uav.Buffer.NumElements=w.jobs;uav.Buffer.Flags=D3D12_BUFFER_UAV_FLAG_RAW;
        for(auto i:slots){d->CreateShaderResourceView(source.Get(),&srv,cpu(i));d->CreateUnorderedAccessView(result.Get(),nullptr,&uav,cpu(i+1));}
        std::vector<ComPtr<ID3D12CommandAllocator>> alloc(w.lists);
        std::vector<ComPtr<ID3D12GraphicsCommandList>> lists(w.lists);
        std::vector<ID3D12CommandList*> submit;
        for(UINT i=0;i<w.lists;++i){
            check(d->CreateCommandAllocator(qdesc.Type,IID_PPV_ARGS(&alloc[i])),"allocator");
            check(d->CreateCommandList(0,qdesc.Type,alloc[i].Get(),nullptr,IID_PPV_ARGS(&lists[i])),"list");
            check(lists[i]->Close(),"close initial");submit.push_back(lists[i].Get());
        }
        for(UINT iteration=0;iteration<(warp&&!full_warp?2u:6u);++iteration) {
            // Change every dispatch input each iteration to catch stale copies or replay.
            check(upload->Map(0,&none,&mapped),"map upload iteration");
            input=static_cast<UINT*>(mapped);
            for(UINT64 i=0;i<std::max<UINT64>(UINT64(w.jobs)*64,read_bytes/4);++i)input[i]=static_cast<UINT>((i+iteration*13)%251);
            upload->Unmap(0,nullptr);
            auto t0=Clock::now();
            UINT dispatches=0,state_calls=0;
            for(UINT i=0;i<w.lists;++i){
                check(alloc[i]->Reset(),"allocator reset");auto* l=lists[i].Get();check(l->Reset(alloc[i].Get(),pso.Get()),"list reset");
                if(i==0){
                    if(gpu_clock)l->EndQuery(query.Get(),D3D12_QUERY_TYPE_TIMESTAMP,0);
                    if(iteration)transition(l,source.Get(),D3D12_RESOURCE_STATE_COPY_SOURCE,D3D12_RESOURCE_STATE_COPY_DEST);
                    if(iteration)transition(l,result.Get(),D3D12_RESOURCE_STATE_COPY_SOURCE,D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
                    // Alternate bulk and fragmented copies of the exact same byte count.
                    const UINT64 chunk=(iteration%2)?65536ull:upload_bytes;
                    for(UINT64 at=0;at<upload_bytes;at+=chunk)
                        l->CopyBufferRegion(source.Get(),at,upload.Get(),at,std::min(chunk,upload_bytes-at));
                    transition(l,source.Get(),D3D12_RESOURCE_STATE_COPY_DEST,D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
                }
                ID3D12DescriptorHeap* heaps[]={heap.Get()};l->SetDescriptorHeaps(1,heaps);
                l->SetComputeRootSignature(rs.Get());l->SetComputeRootDescriptorTable(0,gpu(slots[i%3]));
                UINT end=static_cast<UINT>(UINT64(i+1)*w.jobs/w.lists);
                for(;dispatches<end;++dispatches){
                    // Spread requested state calls across dispatches without changing shader output.
                    UINT target=static_cast<UINT>(UINT64(dispatches+1)*(w.calls-w.jobs)/w.jobs);
                    l->SetComputeRoot32BitConstant(1,dispatches,0);++state_calls;
                    while(state_calls<target){l->SetComputeRoot32BitConstant(1,state_calls,1);++state_calls;}
                    l->Dispatch(1,1,1);
                }
                if(i+1==w.lists){
                    transition(l,result.Get(),D3D12_RESOURCE_STATE_UNORDERED_ACCESS,D3D12_RESOURCE_STATE_COPY_SOURCE);
                    transition(l,source.Get(),D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,D3D12_RESOURCE_STATE_COPY_SOURCE);
                    l->CopyBufferRegion(readback.Get(),0,result.Get(),0,UINT64(w.jobs)*4);
                    l->CopyBufferRegion(readback.Get(),UINT64(w.jobs)*4,source.Get(),0,read_bytes);
                    if(gpu_clock){l->EndQuery(query.Get(),D3D12_QUERY_TYPE_TIMESTAMP,1);l->ResolveQueryData(query.Get(),D3D12_QUERY_TYPE_TIMESTAMP,0,2,timestamps.Get(),0);}
                }
                check(l->Close(),"close list");
            }
            auto t1=Clock::now();q->ExecuteCommandLists(static_cast<UINT>(submit.size()),submit.data());
            check(q->Signal(fence.Get(),++fence_value),"signal");auto t2=Clock::now();
            check(fence->SetEventOnCompletion(fence_value,event.value),"event fence");
            expect(WaitForSingleObject(event.value,120000)==WAIT_OBJECT_0,"GPU fence timeout");
            auto t3=Clock::now();check(d->GetDeviceRemovedReason(),"device removed");
            D3D12_RANGE range{0,static_cast<SIZE_T>(read_bytes+UINT64(w.jobs)*4)};
            check(readback->Map(0,&range,&mapped),"readback map");auto actual=static_cast<const UINT*>(mapped);
            for(UINT j=0;j<w.jobs;++j){UINT expected=0;for(UINT k=0;k<64;++k)expected+=(j*64+k+iteration*13)%251;expect(actual[j]==expected,"wave64 reduction / descriptor / ordering mismatch");}
            for(UINT64 k=0;k<read_bytes/4;++k)expect(actual[w.jobs+k]==(k+iteration*13)%251,"upload/readback data mismatch");
            readback->Unmap(0,&none);double gpu_ms=-1;
            if(gpu_clock){D3D12_RANGE tr{0,16};check(timestamps->Map(0,&tr,&mapped),"timestamp map");auto ticks=static_cast<UINT64*>(mapped);expect(ticks[1]>=ticks[0],"timestamp order");gpu_ms=double(ticks[1]-ticks[0])*1000.0/double(frequency);timestamps->Unmap(0,&none);}
            std::cout<<"scenario="<<w.name<<" iteration="<<iteration<<" copy_mode="<<(iteration%2?"fragmented":"bulk")<<" copy_calls="<<((iteration%2)?(upload_bytes+65535)/65536:1)<<" warmup="<<(iteration<2)<<" jobs="<<dispatches<<" state_calls="<<state_calls<<" lists="<<w.lists<<" upload_bytes="<<upload_bytes<<" readback_bytes="<<read_bytes<<" record_ms="<<ms(t0,t1)<<" submit_ms="<<ms(t1,t2)<<" fence_ms="<<ms(t2,t3)<<" elapsed_ms="<<ms(t0,t3)<<" gpu_ms="<<gpu_ms<<" correctness=PASS\n";
        }
    }
    return 0;
} catch(const std::exception& e){std::cerr<<"FAIL "<<e.what()<<"\n";return 1;}
