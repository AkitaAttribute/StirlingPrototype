//! Low-volume causal telemetry. GPU timestamps are owned by pooled command
//! slots and read only after the existing completion fence. No extra queue
//! submission, blocking wait, per-event log, or game memory capture.
use std::sync::atomic::{AtomicU64,Ordering::Relaxed};
use std::time::Instant;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
pub(crate) fn on()->bool{
    static ON:std::sync::OnceLock<bool>=std::sync::OnceLock::new();
    *ON.get_or_init(||std::env::var_os("STIRLING_CAUSAL_LOG").is_none_or(|v|v!="0"))
}
pub(crate) fn now()->Option<Instant>{on().then(Instant::now)}
pub(crate) fn sampled(piece:bool)->Option<Instant>{
    if !on(){return None;}
    // Separate streams: nested piece calls must not bias the gate sample.
    thread_local!{static N:std::cell::Cell<[u32;2]>=const{std::cell::Cell::new([0;2])};}
    N.with(|n|{let mut v=n.get();let i=usize::from(piece);v[i]=v[i].wrapping_add(1);n.set(v);(v[i]%64==1).then(Instant::now)})
}
#[repr(usize)]
#[derive(Clone,Copy)]
pub(crate) enum C{
    ProducerSamples, ProducerGateSamples, ProducerShardSamples, ProducerGateNs, ProducerShardNs, ProducerCopyNs, ProducerJournalNs, ProducerFenceNs,
    CutGateNs, CutEmpty, SenderLockNs, SenderBackpressureNs, SenderBackpressureCount,
    SenderRetireNs, SenderAllocNs, SenderPackNs, SenderCopyHandoffNs, SenderRecordNs, SenderExecuteNs,
    PagesNew, PagesReuse, PagesRefused, PagesBytes, PageAllocateNs, CopyLockNs, CopyAllocNs, CopyRecordNs, CopyExecuteNs,
    CopyWaitApiNs, CopyCpuFallbackNs, CopyPendingAtWait, CopyQueueDepthMax, CopyCommands, CopyBytes,
    DirectSamples, DirectNativeNs, DirectScatterNs, DirectAliasNs, DirectTotalNs, DirectRetireAgeNs,
    CopySamples, CopyGpuNs, CopyRetireAgeNs, ProducerCopySamples, ProducerCopyGpuNs, ProducerCopyCommands, ProducerCopyBytes, QueryUnavailable, QueryInvalid,
    FedReadbacks, FedReadbackBytes, FedInternalCopies, FedInternalBytes, FedIncomingCopies, FedIncomingBytes,
    FedOutgoingCopies, FedOutgoingBytes, GlobalCopyBarriers, FedAliasBarriers, Count
}
const N:usize=C::Count as usize;
static VALUES:[AtomicU64;N]=[const{AtomicU64::new(0)};N];
pub(crate) fn add(c:C,v:u64){if on(){VALUES[c as usize].fetch_add(v,Relaxed);}}
pub(crate) fn elapsed(c:C,t:Option<Instant>){if let Some(t)=t{add(c,t.elapsed().as_nanos().min(u64::MAX as u128)as u64);}}
pub(crate) fn max(c:C,v:u64){if on(){VALUES[c as usize].fetch_max(v,Relaxed);}}
const SOURCES:usize=9;
static EVENTS:[AtomicU64;SOURCES]=[const{AtomicU64::new(0)};SOURCES];
static BYTES:[AtomicU64;SOURCES]=[const{AtomicU64::new(0)};SOURCES];
pub(crate) fn event(kind:usize,n:usize){if on(){EVENTS[kind].fetch_add(1,Relaxed);BYTES[kind].fetch_add(n as u64,Relaxed);}}
/// Fixed query set for a reusable slot; never read until its existing fence
/// completes. The copy queue can decline timestamp support without affecting
/// transfers. GPU interval sums are not a frame critical path or utilization.
pub(crate) struct GpuTimes{
    heap:ID3D12QueryHeap,back:ID3D12Resource,mapped:usize,count:u32,frequency:u64,
    submitted:Option<Instant>,
}
unsafe impl Send for GpuTimes{}
impl GpuTimes{
    pub(crate) fn new(device:&ID3D12Device,queue:&ID3D12CommandQueue,copy:bool)->Option<Self>{
        if !on(){return None;}
        if copy{
            static SUPPORTED:std::sync::OnceLock<bool>=std::sync::OnceLock::new();
            if !*SUPPORTED.get_or_init(||{
                let mut options=D3D12_FEATURE_DATA_D3D12_OPTIONS3::default();
                let supported=unsafe{device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS3,(&raw mut options).cast(),std::mem::size_of_val(&options)as u32)}.is_ok()&&options.CopyQueueTimestampQueriesSupported.as_bool();
                if !supported{tracing::info!(target:"stirling::causal_gpu","COPY timestamp queries unsupported on this device");}
                supported
            }){add(C::QueryUnavailable,1);return None;}
        }
        let count=if copy{2}else{4};
        let made=(||unsafe{
            let frequency=queue.GetTimestampFrequency().ok()?;
            if frequency==0{return None;}
            let mut heap=None;
            device.CreateQueryHeap(&D3D12_QUERY_HEAP_DESC{
                Type:if copy{D3D12_QUERY_HEAP_TYPE_COPY_QUEUE_TIMESTAMP}else{D3D12_QUERY_HEAP_TYPE_TIMESTAMP},
                Count:count,NodeMask:0},&mut heap).ok()?;
            let mut back:Option<ID3D12Resource>=None;
            let props=D3D12_HEAP_PROPERTIES{Type:D3D12_HEAP_TYPE_READBACK,..Default::default()};
            let desc=D3D12_RESOURCE_DESC{Dimension:D3D12_RESOURCE_DIMENSION_BUFFER,Width:u64::from(count)*8,Height:1,DepthOrArraySize:1,MipLevels:1,SampleDesc:DXGI_SAMPLE_DESC{Count:1,Quality:0},Layout:D3D12_TEXTURE_LAYOUT_ROW_MAJOR,..Default::default()};
            device.CreateCommittedResource(&props,D3D12_HEAP_FLAG_NONE,&desc,D3D12_RESOURCE_STATE_COPY_DEST,None,&mut back).ok()?;
            let back=back?;let mut mapped=std::ptr::null_mut();
            back.Map(0,None,Some(&mut mapped)).ok()?;
            if mapped.is_null(){return None;}
            Some(Self{heap:heap?,back,mapped:mapped as usize,count,frequency,submitted:None})
        })();
        if made.is_none(){add(C::QueryUnavailable,1);}
        made
    }
    pub(crate) fn mark(&self,list:&ID3D12GraphicsCommandList,index:u32){unsafe{list.EndQuery(&self.heap,D3D12_QUERY_TYPE_TIMESTAMP,index);}}
    pub(crate) fn resolve(&mut self,list:&ID3D12GraphicsCommandList){
        unsafe{list.ResolveQueryData(&self.heap,D3D12_QUERY_TYPE_TIMESTAMP,0,self.count,&self.back,0);}
        self.submitted=Some(Instant::now());
    }
    pub(crate) fn retire(&mut self)->Option<u64>{
        let t=self.submitted.take()?;
        let mut ticks=[0u64;4];
        for (i,v) in ticks[..self.count as usize].iter_mut().enumerate(){*v=unsafe{std::ptr::read_volatile((self.mapped as *const u64).add(i))};}
        let v=&ticks[..self.count as usize];
        if v[0]==0||v.windows(2).any(|a|a[1]<a[0]){add(C::QueryInvalid,1);return None;}
        let ns=|a:usize,b:usize|ticks_ns(v[b]-v[a],self.frequency);
        if self.count==2{
            add(C::CopySamples,1);add(C::CopyGpuNs,ns(0,1));elapsed(C::CopyRetireAgeNs,Some(t));
        }else{
            add(C::DirectSamples,1);add(C::DirectNativeNs,ns(0,1));add(C::DirectScatterNs,ns(1,2));
            add(C::DirectAliasNs,ns(2,3));add(C::DirectTotalNs,ns(0,3));elapsed(C::DirectRetireAgeNs,Some(t));
        }
        Some(ns(0,v.len()-1))
    }
}
fn ticks_ns(ticks:u64,frequency:u64)->u64{
    ((u128::from(ticks)*1_000_000_000)/u128::from(frequency)).min(u64::MAX as u128)as u64
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn timestamps_use_queue_frequency_without_overflow(){
        assert_eq!(ticks_ns(1000,1_000_000),1_000_000);
        assert_eq!(ticks_ns(1,100_000_000),10);
        assert_eq!(ticks_ns(u64::MAX,1),u64::MAX);
    }
    #[test]fn real_direct_timestamps_resolve_after_existing_fence(){
        use windows::core::Interface;
        let _turn=crate::indirect::tests::warp_turn();
        let device=crate::inplace::tests::warp().expect("WARP device");
        unsafe{
            let queue:ID3D12CommandQueue=device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC{Type:D3D12_COMMAND_LIST_TYPE_DIRECT,..Default::default()}).unwrap();
            let allocator:ID3D12CommandAllocator=device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
            let list:ID3D12GraphicsCommandList=device.CreateCommandList(0,D3D12_COMMAND_LIST_TYPE_DIRECT,&allocator,None).unwrap();
            let mut meter=GpuTimes::new(&device,&queue,false).expect("DIRECT timestamp support");
            for index in 0..4{meter.mark(&list,index);}
            meter.resolve(&list);list.Close().unwrap();
            let native:ID3D12CommandList=list.cast().unwrap();
            let fence:ID3D12Fence=device.CreateFence(0,D3D12_FENCE_FLAG_NONE).unwrap();
            queue.ExecuteCommandLists(&[Some(native)]);queue.Signal(&fence,1).unwrap();
            fence.SetEventOnCompletion(1,Default::default()).unwrap();
            assert!(meter.retire().is_some());assert!(meter.retire().is_none());
        }
    }
}
pub(crate) fn line(frames:f64){
    if !on(){return;}
    let v:[u64;N]=std::array::from_fn(|i|VALUES[i].swap(0,Relaxed));
    let c=|k:C|v[k as usize];
    let ms=|k:C|c(k)as f64/1e6;
    let e:[u64;SOURCES]=std::array::from_fn(|i|EVENTS[i].swap(0,Relaxed));
    let b:[u64;SOURCES]=std::array::from_fn(|i|BYTES[i].swap(0,Relaxed));
    let present=crate::queue::presented();
    tracing::info!(target:"stirling::causal_producer",present,frames,source_order="writeback,flip,transient_retired,transient_release,transient_kick,material,record_pool,instance_lists,layer",
        events=?e,bytes=?b,sample_every=64,piece_samples=c(C::ProducerSamples),gate_samples=c(C::ProducerGateSamples),shard_samples=c(C::ProducerShardSamples),
        sampled_gate_ms=ms(C::ProducerGateNs),sampled_shard_ms=ms(C::ProducerShardNs),sampled_copy_ms=ms(C::ProducerCopyNs),sampled_journal_ms=ms(C::ProducerJournalNs),sampled_wc_fence_ms=ms(C::ProducerFenceNs),
        pages_new=c(C::PagesNew),pages_reused=c(C::PagesReuse),pages_refused=c(C::PagesRefused),allocated_bytes=c(C::PagesBytes),page_allocate_ms=ms(C::PageAllocateNs),"producer costs by source and sampled stage");
    tracing::info!(target:"stirling::causal_sender",present,frames,cut_gate_ms=ms(C::CutGateNs),empty_cuts=c(C::CutEmpty),
        lock_ms=ms(C::SenderLockNs),backpressure_ms=ms(C::SenderBackpressureNs),backpressure_waits=c(C::SenderBackpressureCount),retirement_ms=ms(C::SenderRetireNs),
        allocation_ms=ms(C::SenderAllocNs),packing_ms=ms(C::SenderPackNs),copy_handoff_ms=ms(C::SenderCopyHandoffNs),record_ms=ms(C::SenderRecordNs),execute_ms=ms(C::SenderExecuteNs),"ordered heap sender CPU stage totals");
    tracing::info!(target:"stirling::causal_gpu",present,frames,direct_retired=c(C::DirectSamples),direct_native_ms=ms(C::DirectNativeNs),direct_scatter_and_transition_ms=ms(C::DirectScatterNs),direct_alias_ms=ms(C::DirectAliasNs),direct_total_ms=ms(C::DirectTotalNs),direct_retirement_age_ms=ms(C::DirectRetireAgeNs),
        copy_retired=c(C::CopySamples),copy_gpu_ms=ms(C::CopyGpuNs),producer_copy_retired=c(C::ProducerCopySamples),producer_copy_gpu_ms=ms(C::ProducerCopyGpuNs),copy_retirement_age_ms=ms(C::CopyRetireAgeNs),query_unavailable=c(C::QueryUnavailable),query_invalid=c(C::QueryInvalid),"fence-retired GPU intervals; totals may overlap or belong to earlier frames");
    tracing::info!(target:"stirling::causal_copy_queue",present,frames,lock_ms=ms(C::CopyLockNs),allocation_ms=ms(C::CopyAllocNs),record_ms=ms(C::CopyRecordNs),execute_ms=ms(C::CopyExecuteNs),wait_api_ms=ms(C::CopyWaitApiNs),cpu_fallback_wait_ms=ms(C::CopyCpuFallbackNs),pending_at_wait=c(C::CopyPendingAtWait),max_fence_backlog=c(C::CopyQueueDepthMax),commands=c(C::CopyCommands),bytes=c(C::CopyBytes),producer_commands=c(C::ProducerCopyCommands),producer_bytes=c(C::ProducerCopyBytes),"COPY handoffs; wait API time is not GPU stall time");
    tracing::info!(target:"stirling::causal_guest_copy",present,frames,readbacks=c(C::FedReadbacks),readback_bytes=c(C::FedReadbackBytes),internal=c(C::FedInternalCopies),internal_bytes=c(C::FedInternalBytes),
        incoming=c(C::FedIncomingCopies),incoming_bytes=c(C::FedIncomingBytes),outgoing=c(C::FedOutgoingCopies),outgoing_bytes=c(C::FedOutgoingBytes),global_copy_barriers=c(C::GlobalCopyBarriers),heap_alias_barriers=c(C::FedAliasBarriers),"guest copies and broad synchronization counts");
}
