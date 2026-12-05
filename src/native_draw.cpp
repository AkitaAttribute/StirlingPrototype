#include "trace.hpp"
#include <windows.h>
#include <d3d12.h>
#include <d3dcompiler.h>
#include <dxgi1_4.h>
#include <wrl/client.h>
#include <bit>
#include <iostream>
#include <string>
namespace stirling {
namespace {
using Microsoft::WRL::ComPtr;
void verify_draw(HRESULT hr,const char* what){if(FAILED(hr))throw std::runtime_error(std::string(what)+" HRESULT "+std::to_string(static_cast<unsigned long>(hr)));}
ComPtr<ID3D12Device> device_for_draw(bool software) {
    ComPtr<IDXGIFactory4> factory;verify_draw(CreateDXGIFactory1(IID_PPV_ARGS(&factory)),"draw factory");
    if(software) {
        ComPtr<IDXGIAdapter> adapter;verify_draw(factory->EnumWarpAdapter(IID_PPV_ARGS(&adapter)),"draw WARP");
        ComPtr<ID3D12Device> d;verify_draw(D3D12CreateDevice(adapter.Get(),D3D_FEATURE_LEVEL_12_0,IID_PPV_ARGS(&d)),"draw WARP device");return d;
    }
    for(UINT i=0;;++i) {
        ComPtr<IDXGIAdapter1> adapter;auto hr=factory->EnumAdapters1(i,&adapter);
        if(hr==DXGI_ERROR_NOT_FOUND)break;verify_draw(hr,"draw adapter");
        DXGI_ADAPTER_DESC1 desc{};verify_draw(adapter->GetDesc1(&desc),"draw adapter description");
        if(desc.VendorId!=0x10DE||(desc.Flags&DXGI_ADAPTER_FLAG_SOFTWARE))continue;
        ComPtr<ID3D12Device> d;if(SUCCEEDED(D3D12CreateDevice(adapter.Get(),D3D_FEATURE_LEVEL_12_0,IID_PPV_ARGS(&d))))return d;
    }
    throw std::runtime_error("NVIDIA graphics device unavailable");
}
ComPtr<ID3D12Resource> resource(ID3D12Device* d,D3D12_HEAP_TYPE type,const D3D12_RESOURCE_DESC& desc,D3D12_RESOURCE_STATES state,const D3D12_CLEAR_VALUE* clear=nullptr) {
    D3D12_HEAP_PROPERTIES heap{};heap.Type=type;heap.CreationNodeMask=1;heap.VisibleNodeMask=1;
    ComPtr<ID3D12Resource> r;verify_draw(d->CreateCommittedResource(&heap,D3D12_HEAP_FLAG_NONE,&desc,state,clear,IID_PPV_ARGS(&r)),"draw resource");return r;
}
ComPtr<ID3D12Resource> buf(ID3D12Device* d,UINT64 bytes,D3D12_HEAP_TYPE type,D3D12_RESOURCE_STATES state) {
    D3D12_RESOURCE_DESC desc{};desc.Dimension=D3D12_RESOURCE_DIMENSION_BUFFER;desc.Width=bytes;desc.Height=1;desc.DepthOrArraySize=1;desc.MipLevels=1;desc.SampleDesc.Count=1;desc.Layout=D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
    return resource(d,type,desc,state);
}
D3D12_RESOURCE_DESC tex(UINT width,UINT height,DXGI_FORMAT format,UINT16 mips,D3D12_RESOURCE_FLAGS flags) {
    D3D12_RESOURCE_DESC d{};d.Dimension=D3D12_RESOURCE_DIMENSION_TEXTURE2D;d.Width=width;d.Height=height;d.DepthOrArraySize=1;d.MipLevels=mips;d.Format=format;d.SampleDesc.Count=1;d.Flags=flags;return d;
}
ComPtr<ID3D12DescriptorHeap> descriptors(ID3D12Device* d,D3D12_DESCRIPTOR_HEAP_TYPE type,bool visible=false) {
    D3D12_DESCRIPTOR_HEAP_DESC h{};h.Type=type;h.NumDescriptors=1;h.Flags=visible?D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE:D3D12_DESCRIPTOR_HEAP_FLAG_NONE;
    ComPtr<ID3D12DescriptorHeap> heap;verify_draw(d->CreateDescriptorHeap(&h,IID_PPV_ARGS(&heap)),"draw descriptors");return heap;
}
void transition_draw(ID3D12GraphicsCommandList* l,ID3D12Resource* r,D3D12_RESOURCE_STATES before,D3D12_RESOURCE_STATES after) {
    D3D12_RESOURCE_BARRIER b{};b.Type=D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;b.Transition={r,D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,before,after};l->ResourceBarrier(1,&b);
}
ComPtr<ID3DBlob> compile_shader(const char* source,std::size_t n,const char* entry,const char* target) {
    ComPtr<ID3DBlob> blob,error;auto hr=D3DCompile(source,n,nullptr,nullptr,nullptr,entry,target,D3DCOMPILE_OPTIMIZATION_LEVEL3,0,&blob,&error);
    if(FAILED(hr)&&error)throw std::runtime_error(std::string(static_cast<const char*>(error->GetBufferPointer()),error->GetBufferSize()));
    verify_draw(hr,"draw shader");return blob;
}
}
int native_draw_test(bool software) {
    auto device=device_for_draw(software);auto* d=device.Get();
    constexpr UINT width=32,height=24;
    auto td=tex(2,2,DXGI_FORMAT_R8G8B8A8_UNORM,2,D3D12_RESOURCE_FLAG_NONE);
    auto texture=resource(d,D3D12_HEAP_TYPE_DEFAULT,td,D3D12_RESOURCE_STATE_COPY_DEST);
    D3D12_PLACED_SUBRESOURCE_FOOTPRINT footprints[2]{};UINT rows[2]{};UINT64 row_bytes[2]{},size=0;
    d->GetCopyableFootprints(&td,0,2,0,footprints,rows,row_bytes,&size);
    auto upload=buf(d,size,D3D12_HEAP_TYPE_UPLOAD,D3D12_RESOURCE_STATE_GENERIC_READ);
    void* u=nullptr;D3D12_RANGE empty{0,0};verify_draw(upload->Map(0,&empty,&u),"texture upload map");
    const std::array<Byte,4> green{0,255,0,255},red{255,0,0,255};
    for(UINT mip=0;mip<2;++mip)for(UINT y=0;y<rows[mip];++y)for(UINT64 x=0;x<row_bytes[mip];x+=4)
        std::memcpy(static_cast<Byte*>(u)+footprints[mip].Offset+y*footprints[mip].Footprint.RowPitch+x,(mip?red:green).data(),4);
    D3D12_RANGE upload_range{0,static_cast<SIZE_T>(size)};upload->Unmap(0,&upload_range);
    auto rt_desc=tex(width,height,DXGI_FORMAT_R8G8B8A8_UNORM,1,D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET);
    auto depth_desc=tex(width,height,DXGI_FORMAT_D32_FLOAT,1,D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL);
    D3D12_CLEAR_VALUE rc{};rc.Format=rt_desc.Format;rc.Color[3]=1;
    D3D12_CLEAR_VALUE dc{};dc.Format=depth_desc.Format;dc.DepthStencil.Depth=1;
    auto rt=resource(d,D3D12_HEAP_TYPE_DEFAULT,rt_desc,D3D12_RESOURCE_STATE_RENDER_TARGET,&rc);
    auto depth=resource(d,D3D12_HEAP_TYPE_DEFAULT,depth_desc,D3D12_RESOURCE_STATE_DEPTH_WRITE,&dc);
    auto srv=descriptors(d,D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,true);
    auto rtv=descriptors(d,D3D12_DESCRIPTOR_HEAP_TYPE_RTV);auto dsv=descriptors(d,D3D12_DESCRIPTOR_HEAP_TYPE_DSV);
    D3D12_SHADER_RESOURCE_VIEW_DESC sv{};sv.Format=td.Format;sv.ViewDimension=D3D12_SRV_DIMENSION_TEXTURE2D;sv.Shader4ComponentMapping=D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;sv.Texture2D.MipLevels=2;
    d->CreateShaderResourceView(texture.Get(),&sv,srv->GetCPUDescriptorHandleForHeapStart());
    auto rh=rtv->GetCPUDescriptorHandleForHeapStart(),dh=dsv->GetCPUDescriptorHandleForHeapStart();
    d->CreateRenderTargetView(rt.Get(),nullptr,rh);d->CreateDepthStencilView(depth.Get(),nullptr,dh);
    D3D12_DESCRIPTOR_RANGE range{};range.RangeType=D3D12_DESCRIPTOR_RANGE_TYPE_SRV;range.NumDescriptors=1;
    D3D12_ROOT_PARAMETER params[2]{};params[0].ParameterType=D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS;params[0].Constants={0,0,2};params[0].ShaderVisibility=D3D12_SHADER_VISIBILITY_ALL;
    params[1].ParameterType=D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;params[1].DescriptorTable={1,&range};params[1].ShaderVisibility=D3D12_SHADER_VISIBILITY_PIXEL;
    D3D12_ROOT_SIGNATURE_DESC root_desc{};root_desc.NumParameters=2;root_desc.pParameters=params;root_desc.Flags=D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT;
    ComPtr<ID3DBlob> blob,error;verify_draw(D3D12SerializeRootSignature(&root_desc,D3D_ROOT_SIGNATURE_VERSION_1,&blob,&error),"draw root signature serialization");
    ComPtr<ID3D12RootSignature> root;verify_draw(d->CreateRootSignature(0,blob->GetBufferPointer(),blob->GetBufferSize(),IID_PPV_ARGS(&root)),"draw root");
    constexpr char shader[]=R"(
cbuffer Parameters : register(b0) { uint mip; float z; };
Texture2D<float4> image : register(t0);
float4 vs(uint vertex : SV_VertexID) : SV_Position {
    float2 positions[3]={float2(-1,-1),float2(-1,3),float2(3,-1)};
    return float4(positions[vertex],z,1);
}
float4 ps() : SV_Target { return image.Load(int3(0,0,mip)); }
)";
    auto vs=compile_shader(shader,sizeof(shader)-1,"vs","vs_5_1"),ps=compile_shader(shader,sizeof(shader)-1,"ps","ps_5_1");
    D3D12_GRAPHICS_PIPELINE_STATE_DESC pd{};pd.pRootSignature=root.Get();pd.VS={vs->GetBufferPointer(),vs->GetBufferSize()};pd.PS={ps->GetBufferPointer(),ps->GetBufferSize()};
    auto& blend=pd.BlendState.RenderTarget[0];blend.SrcBlend=D3D12_BLEND_ONE;blend.DestBlend=D3D12_BLEND_ZERO;blend.BlendOp=D3D12_BLEND_OP_ADD;blend.SrcBlendAlpha=D3D12_BLEND_ONE;blend.DestBlendAlpha=D3D12_BLEND_ZERO;blend.BlendOpAlpha=D3D12_BLEND_OP_ADD;blend.LogicOp=D3D12_LOGIC_OP_NOOP;blend.RenderTargetWriteMask=D3D12_COLOR_WRITE_ENABLE_ALL;
    pd.SampleMask=UINT_MAX;pd.RasterizerState.FillMode=D3D12_FILL_MODE_SOLID;pd.RasterizerState.CullMode=D3D12_CULL_MODE_NONE;pd.RasterizerState.DepthClipEnable=TRUE;
    pd.DepthStencilState.DepthEnable=TRUE;pd.DepthStencilState.DepthWriteMask=D3D12_DEPTH_WRITE_MASK_ALL;pd.DepthStencilState.DepthFunc=D3D12_COMPARISON_FUNC_LESS;
    pd.DepthStencilState.StencilReadMask=D3D12_DEFAULT_STENCIL_READ_MASK;pd.DepthStencilState.StencilWriteMask=D3D12_DEFAULT_STENCIL_WRITE_MASK;
    pd.DepthStencilState.FrontFace={D3D12_STENCIL_OP_KEEP,D3D12_STENCIL_OP_KEEP,D3D12_STENCIL_OP_KEEP,D3D12_COMPARISON_FUNC_ALWAYS};pd.DepthStencilState.BackFace=pd.DepthStencilState.FrontFace;
    pd.PrimitiveTopologyType=D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE;pd.NumRenderTargets=1;pd.RTVFormats[0]=rt_desc.Format;pd.DSVFormat=depth_desc.Format;pd.SampleDesc.Count=1;
    ComPtr<ID3D12PipelineState> pipeline;verify_draw(d->CreateGraphicsPipelineState(&pd,IID_PPV_ARGS(&pipeline)),"draw pipeline");
    auto index=buf(d,6,D3D12_HEAP_TYPE_UPLOAD,D3D12_RESOURCE_STATE_GENERIC_READ);
    void* ix=nullptr;verify_draw(index->Map(0,&empty,&ix),"index map");const UINT16 indices[3]={0,1,2};std::memcpy(ix,indices,6);D3D12_RANGE written{0,6};index->Unmap(0,&written);
    D3D12_INDEX_BUFFER_VIEW iv{index->GetGPUVirtualAddress(),6,DXGI_FORMAT_R16_UINT};
    D3D12_PLACED_SUBRESOURCE_FOOTPRINT rf{};UINT64 rb=0;d->GetCopyableFootprints(&rt_desc,0,1,0,&rf,nullptr,nullptr,&rb);
    auto readback=buf(d,rb,D3D12_HEAP_TYPE_READBACK,D3D12_RESOURCE_STATE_COPY_DEST);
    D3D12_COMMAND_QUEUE_DESC qd{};qd.Type=D3D12_COMMAND_LIST_TYPE_DIRECT;
    ComPtr<ID3D12CommandQueue> q;ComPtr<ID3D12CommandAllocator> alloc;ComPtr<ID3D12GraphicsCommandList> l;ComPtr<ID3D12Fence> fence;
    verify_draw(d->CreateCommandQueue(&qd,IID_PPV_ARGS(&q)),"draw queue");verify_draw(d->CreateCommandAllocator(qd.Type,IID_PPV_ARGS(&alloc)),"draw allocator");
    verify_draw(d->CreateCommandList(0,qd.Type,alloc.Get(),pipeline.Get(),IID_PPV_ARGS(&l)),"draw list");verify_draw(d->CreateFence(0,D3D12_FENCE_FLAG_NONE,IID_PPV_ARGS(&fence)),"draw fence");
    for(UINT mip=0;mip<2;++mip) {
        D3D12_TEXTURE_COPY_LOCATION a{},b{};a.pResource=texture.Get();a.Type=D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX;a.SubresourceIndex=mip;
        b.pResource=upload.Get();b.Type=D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;b.PlacedFootprint=footprints[mip];l->CopyTextureRegion(&a,0,0,0,&b,nullptr);
    }
    transition_draw(l.Get(),texture.Get(),D3D12_RESOURCE_STATE_COPY_DEST,D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE);
    l->SetGraphicsRootSignature(root.Get());ID3D12DescriptorHeap* heaps[]={srv.Get()};l->SetDescriptorHeaps(1,heaps);l->SetGraphicsRootDescriptorTable(1,srv->GetGPUDescriptorHandleForHeapStart());
    l->OMSetRenderTargets(1,&rh,FALSE,&dh);l->ClearRenderTargetView(rh,rc.Color,0,nullptr);l->ClearDepthStencilView(dh,D3D12_CLEAR_FLAG_DEPTH,1,0,0,nullptr);
    D3D12_VIEWPORT vp{0,0,static_cast<float>(width),static_cast<float>(height),0,1};D3D12_RECT full{0,0,width,height},half{0,0,width/2,height};
    l->RSSetViewports(1,&vp);l->RSSetScissorRects(1,&full);l->IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);l->IASetIndexBuffer(&iv);
    auto draw=[&](UINT mip,float z){UINT constants[2]={mip,std::bit_cast<UINT>(z)};l->SetGraphicsRoot32BitConstants(0,2,constants,0);l->DrawIndexedInstanced(3,1,0,0,0);};
    draw(1,0.25f);draw(0,0.75f);l->RSSetScissorRects(1,&half);draw(0,0.125f);
    transition_draw(l.Get(),rt.Get(),D3D12_RESOURCE_STATE_RENDER_TARGET,D3D12_RESOURCE_STATE_COPY_SOURCE);
    D3D12_TEXTURE_COPY_LOCATION dst{},src{};dst.pResource=readback.Get();dst.Type=D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;dst.PlacedFootprint=rf;src.pResource=rt.Get();src.Type=D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX;
    l->CopyTextureRegion(&dst,0,0,0,&src,nullptr);verify_draw(l->Close(),"draw list close");ID3D12CommandList* lists[]={l.Get()};q->ExecuteCommandLists(1,lists);verify_draw(q->Signal(fence.Get(),1),"draw signal");
    HANDLE event=CreateEventW(nullptr,FALSE,FALSE,nullptr);if(!event)throw std::runtime_error("draw event");
    auto hr=fence->SetEventOnCompletion(1,event);auto status=SUCCEEDED(hr)?WaitForSingleObject(event,30000):WAIT_FAILED;CloseHandle(event);verify_draw(hr,"draw event fence");
    if(status!=WAIT_OBJECT_0)throw std::runtime_error("draw timeout");verify_draw(d->GetDeviceRemovedReason(),"draw device");
    void* p=nullptr;D3D12_RANGE read{0,static_cast<SIZE_T>(rb)};verify_draw(readback->Map(0,&read,&p),"draw readback");
    bool equal=true;for(UINT y=0;y<height;++y)for(UINT x=0;x<width;++x)
        if(std::memcmp(static_cast<Byte*>(p)+rf.Offset+y*rf.Footprint.RowPitch+x*4,(x<width/2?green:red).data(),4))equal=false;
    readback->Unmap(0,&empty);if(!equal)throw std::runtime_error("raster/depth/mip golden image mismatch");
    std::cout<<"PASS indexed rasterization, texture mips, descriptor sampling, depth and scissor golden image\n";return 0;
}
}
