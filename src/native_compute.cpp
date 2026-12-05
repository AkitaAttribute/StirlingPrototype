#include "trace.hpp"
#include <windows.h>
#include <d3d12.h>
#include <d3dcompiler.h>
#include <dxgi1_4.h>
#include <wrl/client.h>
#include <iostream>
namespace stirling {
namespace {
using Microsoft::WRL::ComPtr;
void ok(HRESULT hr,const char* operation) {
    if(FAILED(hr))throw std::runtime_error(std::string(operation)+" HRESULT "+std::to_string(static_cast<unsigned long>(hr)));
}
ComPtr<ID3D12Device> select_device(bool software_test) {
    ComPtr<IDXGIFactory1> factory;ok(CreateDXGIFactory1(IID_PPV_ARGS(&factory)),"factory");
    if(software_test) {
        ComPtr<IDXGIFactory4> modern;ok(factory.As(&modern),"WARP factory");
        ComPtr<IDXGIAdapter> warp;ok(modern->EnumWarpAdapter(IID_PPV_ARGS(&warp)),"WARP adapter");
        ComPtr<ID3D12Device> d;ok(D3D12CreateDevice(warp.Get(),D3D_FEATURE_LEVEL_12_0,IID_PPV_ARGS(&d)),"WARP device");return d;
    }
    for(UINT i=0;;++i) {
        ComPtr<IDXGIAdapter1> a;
        auto hr=factory->EnumAdapters1(i,&a);
        if(hr==DXGI_ERROR_NOT_FOUND)break;
        ok(hr,"adapter");
        DXGI_ADAPTER_DESC1 desc{};ok(a->GetDesc1(&desc),"adapter desc");
        if(desc.VendorId!=0x10DE||(desc.Flags&DXGI_ADAPTER_FLAG_SOFTWARE))continue;
        ComPtr<ID3D12Device> d;
        if(SUCCEEDED(D3D12CreateDevice(a.Get(),D3D_FEATURE_LEVEL_12_0,IID_PPV_ARGS(&d))))return d;
    }
    throw std::runtime_error("NVIDIA adapter not available");
}
ComPtr<ID3D12Resource> make_resource(ID3D12Device* d,D3D12_HEAP_TYPE heap,D3D12_RESOURCE_DESC desc,D3D12_RESOURCE_STATES state) {
    D3D12_HEAP_PROPERTIES properties{};properties.Type=heap;properties.CreationNodeMask=1;properties.VisibleNodeMask=1;
    ComPtr<ID3D12Resource> r;ok(d->CreateCommittedResource(&properties,D3D12_HEAP_FLAG_NONE,&desc,state,nullptr,IID_PPV_ARGS(&r)),"resource");
    return r;
}
ComPtr<ID3D12Resource> buffer(ID3D12Device* d,UINT64 n,D3D12_HEAP_TYPE heap,D3D12_RESOURCE_STATES state,D3D12_RESOURCE_FLAGS flags=D3D12_RESOURCE_FLAG_NONE) {
    D3D12_RESOURCE_DESC desc{};desc.Dimension=D3D12_RESOURCE_DIMENSION_BUFFER;desc.Width=n;desc.Height=1;
    desc.DepthOrArraySize=1;desc.MipLevels=1;desc.SampleDesc.Count=1;desc.Layout=D3D12_TEXTURE_LAYOUT_ROW_MAJOR;desc.Flags=flags;
    return make_resource(d,heap,desc,state);
}
void store(ID3D12Resource* r,const void* data,std::size_t n) {
    void* p=nullptr;D3D12_RANGE empty{0,0};ok(r->Map(0,&empty,&p),"upload map");std::memcpy(p,data,n);
    D3D12_RANGE range{0,n};r->Unmap(0,&range);
}
struct Queue {
    ComPtr<ID3D12CommandQueue> queue;ComPtr<ID3D12Fence> fence;
    ComPtr<ID3D12CommandAllocator> allocator;ComPtr<ID3D12GraphicsCommandList> list;
    UINT64 issued=0;
    Queue(ID3D12Device* d,D3D12_COMMAND_LIST_TYPE type) {
        D3D12_COMMAND_QUEUE_DESC desc{};desc.Type=type;
        ok(d->CreateCommandQueue(&desc,IID_PPV_ARGS(&queue)),"queue");
        ok(d->CreateFence(0,D3D12_FENCE_FLAG_NONE,IID_PPV_ARGS(&fence)),"fence");
        ok(d->CreateCommandAllocator(type,IID_PPV_ARGS(&allocator)),"allocator");
        ok(d->CreateCommandList(0,type,allocator.Get(),nullptr,IID_PPV_ARGS(&list)),"list");
    }
    UINT64 submit() {
        ok(list->Close(),"close");ID3D12CommandList* lists[]={list.Get()};queue->ExecuteCommandLists(1,lists);
        ok(queue->Signal(fence.Get(),++issued),"signal");return issued;
    }
    void wait_gpu(const Queue& other,UINT64 value){ok(queue->Wait(other.fence.Get(),value),"GPU dependency");}
    void reset() {
        if(fence->GetCompletedValue()<issued)throw std::runtime_error("allocator still in use");
        ok(allocator->Reset(),"allocator reset");ok(list->Reset(allocator.Get(),nullptr),"list reset");
    }
    void wait_cpu(UINT64 value) {
        HANDLE e=CreateEventW(nullptr,FALSE,FALSE,nullptr);
        if(!e)throw std::runtime_error("event");
        auto hr=fence->SetEventOnCompletion(value,e);
        auto status=SUCCEEDED(hr)?WaitForSingleObject(e,30000):WAIT_FAILED;
        CloseHandle(e);ok(hr,"event completion");
        if(status!=WAIT_OBJECT_0)throw std::runtime_error("GPU timeout");
    }
};
void transition(ID3D12GraphicsCommandList* l,ID3D12Resource* r,D3D12_RESOURCE_STATES before,D3D12_RESOURCE_STATES after) {
    D3D12_RESOURCE_BARRIER b{};b.Type=D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;b.Transition={r,D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,before,after};
    l->ResourceBarrier(1,&b);
}
}
int native_compute_test(bool software_test) {
    auto device=select_device(software_test);auto* d=device.Get();
    constexpr UINT n=256, bytes=n*4;
    auto input=buffer(d,bytes,D3D12_HEAP_TYPE_DEFAULT,D3D12_RESOURCE_STATE_COMMON,D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
    auto upload=buffer(d,bytes,D3D12_HEAP_TYPE_UPLOAD,D3D12_RESOURCE_STATE_GENERIC_READ);
    auto args=buffer(d,12,D3D12_HEAP_TYPE_UPLOAD,D3D12_RESOURCE_STATE_GENERIC_READ);
    auto result=buffer(d,bytes,D3D12_HEAP_TYPE_READBACK,D3D12_RESOURCE_STATE_COPY_DEST);
    std::array<UINT,n> source{};for(UINT i=0;i<n;++i)source[i]=i*3;
    store(upload.Get(),source.data(),bytes);UINT groups[3]={4,1,1};store(args.Get(),groups,sizeof(groups));
    D3D12_RESOURCE_DESC td{};td.Dimension=D3D12_RESOURCE_DIMENSION_TEXTURE2D;td.Width=16;td.Height=16;
    td.DepthOrArraySize=1;td.MipLevels=1;td.Format=DXGI_FORMAT_R32_UINT;td.SampleDesc.Count=1;
    td.Layout=D3D12_TEXTURE_LAYOUT_UNKNOWN;td.Flags=D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
    auto texture=make_resource(d,D3D12_HEAP_TYPE_DEFAULT,td,D3D12_RESOURCE_STATE_COMMON);
    D3D12_PLACED_SUBRESOURCE_FOOTPRINT footprint{};UINT64 total=0;
    d->GetCopyableFootprints(&td,0,1,0,&footprint,nullptr,nullptr,&total);
    auto image=buffer(d,total,D3D12_HEAP_TYPE_READBACK,D3D12_RESOURCE_STATE_COPY_DEST);
    D3D12_DESCRIPTOR_HEAP_DESC hd{};hd.Type=D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;hd.NumDescriptors=1;hd.Flags=D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE;
    ComPtr<ID3D12DescriptorHeap> heap;ok(d->CreateDescriptorHeap(&hd,IID_PPV_ARGS(&heap)),"heap");
    D3D12_UNORDERED_ACCESS_VIEW_DESC uv{};uv.Format=DXGI_FORMAT_R32_UINT;uv.ViewDimension=D3D12_UAV_DIMENSION_TEXTURE2D;
    d->CreateUnorderedAccessView(texture.Get(),nullptr,&uv,heap->GetCPUDescriptorHandleForHeapStart());
    D3D12_DESCRIPTOR_RANGE range{};range.RangeType=D3D12_DESCRIPTOR_RANGE_TYPE_UAV;range.NumDescriptors=1;range.BaseShaderRegister=1;
    D3D12_ROOT_PARAMETER params[3]{};
    params[0].ParameterType=D3D12_ROOT_PARAMETER_TYPE_UAV;params[0].Descriptor.ShaderRegister=0;
    params[1].ParameterType=D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;params[1].DescriptorTable={1,&range};
    params[2].ParameterType=D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS;params[2].Constants={0,0,1};
    D3D12_ROOT_SIGNATURE_DESC rd{};rd.NumParameters=3;rd.pParameters=params;
    ComPtr<ID3DBlob> serialized,error;ok(D3D12SerializeRootSignature(&rd,D3D_ROOT_SIGNATURE_VERSION_1,&serialized,&error),"root serialization");
    ComPtr<ID3D12RootSignature> root;ok(d->CreateRootSignature(0,serialized->GetBufferPointer(),serialized->GetBufferSize(),IID_PPV_ARGS(&root)),"root signature");
    constexpr char shader[]=R"(
RWByteAddressBuffer values : register(u0);
RWTexture2D<uint> image : register(u1);
cbuffer Parameters : register(b0) { uint mask; };
[numthreads(64,1,1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint i=id.x;
    uint x=values.Load(i*4)^mask;
    values.Store(i*4,x);
    image[uint2(i%16,i/16)]=x;
}
)";
    ComPtr<ID3DBlob> bytecode,diagnostics;
    auto hr=D3DCompile(shader,sizeof(shader)-1,nullptr,nullptr,nullptr,"main","cs_5_1",D3DCOMPILE_OPTIMIZATION_LEVEL3,0,&bytecode,&diagnostics);
    if(FAILED(hr)&&diagnostics)throw std::runtime_error(std::string(static_cast<const char*>(diagnostics->GetBufferPointer()),diagnostics->GetBufferSize()));
    ok(hr,"shader compile");
    D3D12_COMPUTE_PIPELINE_STATE_DESC pd{};pd.pRootSignature=root.Get();pd.CS={bytecode->GetBufferPointer(),bytecode->GetBufferSize()};
    ComPtr<ID3D12PipelineState> pipeline;ok(d->CreateComputePipelineState(&pd,IID_PPV_ARGS(&pipeline)),"pipeline");
    D3D12_INDIRECT_ARGUMENT_DESC ia{};ia.Type=D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH;
    D3D12_COMMAND_SIGNATURE_DESC sd{};sd.ByteStride=12;sd.NumArgumentDescs=1;sd.pArgumentDescs=&ia;
    ComPtr<ID3D12CommandSignature> signature;ok(d->CreateCommandSignature(&sd,nullptr,IID_PPV_ARGS(&signature)),"indirect signature");
    Queue incoming(d,D3D12_COMMAND_LIST_TYPE_COPY),compute(d,D3D12_COMMAND_LIST_TYPE_COMPUTE),outgoing(d,D3D12_COMMAND_LIST_TYPE_COPY);
    incoming.list->CopyBufferRegion(input.Get(),0,upload.Get(),0,bytes);
    auto uploaded=incoming.submit();
    compute.wait_gpu(incoming,uploaded);
    auto* list=compute.list.Get();
    transition(list,input.Get(),D3D12_RESOURCE_STATE_COMMON,D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
    transition(list,texture.Get(),D3D12_RESOURCE_STATE_COMMON,D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
    list->SetPipelineState(pipeline.Get());list->SetComputeRootSignature(root.Get());
    ID3D12DescriptorHeap* heaps[]={heap.Get()};list->SetDescriptorHeaps(1,heaps);
    list->SetComputeRootUnorderedAccessView(0,input->GetGPUVirtualAddress());
    list->SetComputeRootDescriptorTable(1,heap->GetGPUDescriptorHandleForHeapStart());
    list->SetComputeRoot32BitConstant(2,0x55,0);list->Dispatch(4,1,1);
    D3D12_RESOURCE_BARRIER uav{};uav.Type=D3D12_RESOURCE_BARRIER_TYPE_UAV;uav.UAV.pResource=nullptr;list->ResourceBarrier(1,&uav);
    list->SetComputeRoot32BitConstant(2,0xAA,0);list->ExecuteIndirect(signature.Get(),1,args.Get(),0,nullptr,0);
    transition(list,input.Get(),D3D12_RESOURCE_STATE_UNORDERED_ACCESS,D3D12_RESOURCE_STATE_COMMON);
    transition(list,texture.Get(),D3D12_RESOURCE_STATE_UNORDERED_ACCESS,D3D12_RESOURCE_STATE_COMMON);
    auto computed=compute.submit();
    outgoing.wait_gpu(compute,computed);
    outgoing.list->CopyBufferRegion(result.Get(),0,input.Get(),0,bytes);
    D3D12_TEXTURE_COPY_LOCATION dst{};dst.pResource=image.Get();dst.Type=D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;dst.PlacedFootprint=footprint;
    D3D12_TEXTURE_COPY_LOCATION src{};src.pResource=texture.Get();src.Type=D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX;src.SubresourceIndex=0;
    outgoing.list->CopyTextureRegion(&dst,0,0,0,&src,nullptr);
    auto finished=outgoing.submit();outgoing.wait_cpu(finished);
    ok(d->GetDeviceRemovedReason(),"device status");
    void* rp=nullptr;void* ip=nullptr;D3D12_RANGE rr{0,bytes},ir{0,static_cast<SIZE_T>(total)};
    ok(result->Map(0,&rr,&rp),"buffer readback");ok(image->Map(0,&ir,&ip),"texture readback");
    bool matched=true;
    for(UINT i=0;i<n;++i) {
        UINT actual=0,pixel=0;
        std::memcpy(&actual,static_cast<Byte*>(rp)+i*4,4);
        std::memcpy(&pixel,static_cast<Byte*>(ip)+footprint.Offset+(i/16)*footprint.Footprint.RowPitch+(i%16)*4,4);
        if(actual!=(source[i]^255)||pixel!=actual)matched=false;
    }
    D3D12_RANGE no_write{0,0};result->Unmap(0,&no_write);image->Unmap(0,&no_write);
    if(!matched)throw std::runtime_error("native compute result divergence");
    std::cout<<"PASS real GPU shader, descriptor, texture, indirect dispatch, UAV barrier and asynchronous cross-queue fences\n";
    return 0;
}
}
