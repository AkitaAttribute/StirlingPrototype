//! Producer-fed graphics heap. One device-local buffer, exact immutable CPU
//! snapshots, ordered GPU uploads, and fence-retired staging allocations.
//! Only the verified title reservation uses this path.
use std::sync::{Arc,Mutex,OnceLock,RwLock};
use std::sync::atomic::{AtomicBool,AtomicU32,AtomicU64,Ordering};
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;
use crate::shadow::Shadow;
use crate::heapfeed_pending::{Pending,Batch,outside,scatterable};
static LAYOUT:OnceLock<(usize,usize,u32)>=OnceLock::new();
static RANGE:OnceLock<(usize,usize)>=OnceLock::new();
static HOOKED:AtomicBool=AtomicBool::new(false);
static REFUSED:AtomicBool=AtomicBool::new(false);
static ACTIVE:AtomicBool=AtomicBool::new(false);
static FED:OnceLock<Option<Arc<Shadow>>>=OnceLock::new();
static EVENTS:AtomicU64=AtomicU64::new(0);
static BYTES:AtomicU64=AtomicU64::new(0);
static COPIES:AtomicU64=AtomicU64::new(0);
static SENT:AtomicU64=AtomicU64::new(0);
static FLIPS:AtomicU64=AtomicU64::new(0);
static DISPATCHES:AtomicU64=AtomicU64::new(0);
static NATIVE_COPIES:AtomicU64=AtomicU64::new(0);
static SCATTER_RANGES:AtomicU64=AtomicU64::new(0);
static CUTS:AtomicU64=AtomicU64::new(0);
static SNAPSHOT_US:AtomicU64=AtomicU64::new(0);
static SEND_US:AtomicU64=AtomicU64::new(0);
static COPY_QUEUE_BATCHES:AtomicU64=AtomicU64::new(0);
static BAR_BATCHES:AtomicU64=AtomicU64::new(0);
const SHARDS:usize=16;
const STRIPE:usize=16<<20;
struct Feed {
    // Shared admission for ordinary producers; exclusive only at a submission
    // frontier, ownership change or cross-stripe announcement.
    ranges:RwLock<Vec<(usize,usize)>>,
    shards:[Mutex<Pending>;SHARDS],
    dirty:AtomicU32,
}
static FEED:OnceLock<Feed>=OnceLock::new();
fn feed()->&'static Feed {
    FEED.get_or_init(||Feed{ranges:RwLock::new(Vec::new()),shards:std::array::from_fn(|_|Mutex::new(Pending::default())),dirty:AtomicU32::new(0)})
}
fn shard(at:usize)->usize{(at/STRIPE)%SHARDS}
fn stripe_end(at:usize)->usize{(at/STRIPE+1)*STRIPE}
fn shard_lock(f:&Feed,at:usize)->std::sync::MutexGuard<'_,Pending>{
    f.shards[shard(at)].lock().unwrap_or_else(|e|e.into_inner())
}
pub enum Event { WriteBack, Flip, TransientRetired, TransientRelease, TransientKick, Material, RecordPool, InstanceLists }
pub struct Region { pub name:&'static str,pub from:usize,pub to:usize }
pub(crate) fn layout(total:usize,prefix:usize,kind:u32){let _=LAYOUT.set((total,prefix,kind));}
pub fn reservation(at:usize,len:usize,kind:u32){
    let Some(&(total,prefix,expected))=LAYOUT.get() else{return;};
    if len!=total||kind!=expected||prefix>=total{return;}
    if let (Some(start),Some(end))=(at.checked_add(prefix),at.checked_add(total)){let _=RANGE.set((start,end));}
}
pub fn hooked(){HOOKED.store(true,Ordering::Release);}
pub(crate) fn armed()->bool{HOOKED.load(Ordering::Acquire)&&!REFUSED.load(Ordering::Acquire)}
pub fn on()->bool{armed()&&RANGE.get().is_some()}
pub(crate) fn active()->bool{ACTIVE.load(Ordering::Acquire)}
fn clip(at:usize,len:usize,bounds:(usize,usize))->Option<(usize,usize)>{
    let end=at.checked_add(len)?.min(bounds.1);let start=at.max(bounds.0);(start<end).then(||(start,end-start))
}
fn contains(at:u64,len:u64)->bool {
    on()&&RANGE.get().is_some_and(|&(a,b)|at>=a as u64&&at.checked_add(len.max(1)).is_some_and(|end|end<=b as u64))
}
pub(crate) fn peek(at:u64,len:u64)->Option<Arc<Shadow>> {
    if !active()||!contains(at,len){return None;}FED.get()?.clone()
}
pub(crate) fn holding(at:u64,len:u64)->Option<Arc<Shadow>>{
    if !contains(at,len){return None;}
    FED.get_or_init(||{
        let made=make();
        if made.is_none(){REFUSED.store(true,Ordering::Release);tracing::warn!("producer-fed heap refused before publication; retaining ordinary copies");}
        made
    }).clone()
}
fn make()->Option<Arc<Shadow>>{
    let &(start,end)=RANGE.get()?;let len=end-start;
    let host=crate::host::host_made()?;
    let desc=D3D12_HEAP_DESC{
        SizeInBytes:len as u64,Properties:D3D12_HEAP_PROPERTIES{Type:D3D12_HEAP_TYPE_DEFAULT,..Default::default()},
        Alignment:0,Flags:D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
    };
    let mut heap:Option<ID3D12Heap>=None;
    // SAFETY: ordinary device-local buffer creation; no title data is accessed here.
    unsafe{host.device.CreateHeap(&desc,&mut heap)}.ok()?;
    let heap=heap?;
    let buffer=crate::heap_twin::place_plain(&host.device,&heap,0,len as u64).ok()?;
    let gpu=unsafe{buffer.GetGPUVirtualAddress()};
    // Serialize first fill and producer notifications. A producer completing
    // after the snapshot will publish a later immutable range.
    let f=feed();
    let gate=f.ranges.write().unwrap_or_else(|e|e.into_inner());
    let mut at=0;
    while at<len {
        let end=stripe_end(at).min(len);
        let mut first=vec![0u8;end-at];
        if !crate::host::read_into((start+at) as *const u8,&mut first){return None;}
        let mut p=shard_lock(f,at);
        let source=p.bytes.len();
        if source==0 {p.bytes=first;}else{p.bytes.extend_from_slice(&first);}
        p.replace(at,end,source);
        f.dirty.fetch_or(1u32<<shard(at),Ordering::Relaxed);
        at=end;
    }
    let shadow=Shadow::fed(crate::inplace::Placed{buffer,heap,backing:crate::inplace::PlacementBacking::HeapTwin,gpu,bias:0,keep:None},start as u64,len as u64);
    ACTIVE.store(true,Ordering::Release);
    drop(gate);
    crate::residency::placed(&shadow.buffer,len as u64);
    crate::cardledger::made(&host.device,&shadow.buffer,crate::cardledger::Kind::OtherLocal);
    tracing::info!(start,bytes=len,"producer-fed graphics heap: one GPU buffer, no per-resource refresh or readback");
    Some(shadow)
}
fn snapshot_piece(p:&mut Pending,start:usize,a:usize,b:usize){
    let n=b-a;
    let offset=p.bytes.len();
    p.bytes.reserve(n);
    let dst=unsafe{p.bytes.as_mut_ptr().add(offset)};
    // The protected copy fills spare capacity completely before it is
    // published. On the rare fallback, initialize the slice first.
    let copied=crate::safecopy::on()&&unsafe{crate::safecopy::copy(dst,a as *const u8,n)};
    if copied {unsafe{p.bytes.set_len(offset+n);}}
    else {
        p.bytes.resize(offset+n,0);
        if !crate::host::read_into(a as *const u8,&mut p.bytes[offset..offset+n]){
            crate::host::fail(format_args!("producer-fed heap unreadable at {a:#x}+{n:#x}"));
        }
    }
    let empty=p.is_empty();
    p.replace(a-start,b-start,offset);
    if empty{feed().dirty.fetch_or(1u32<<shard(a-start),Ordering::Relaxed);}
    EVENTS.fetch_add(1,Ordering::Relaxed);BYTES.fetch_add(n as u64,Ordering::Relaxed);
    // Cap stale snapshots per shard instead of walking the global journal.
    if p.bytes.len()>16<<20 && p.bytes.len()>p.len().saturating_mul(2){p.compact();}
}
fn snapshot(at:usize,len:usize) {
    if !on(){return;}
    let Some((at,len))=RANGE.get().and_then(|&bounds|clip(at,len,bounds))else{return;};
    let start=RANGE.get().unwrap().0;
    let f=feed();
    let rel=at-start;
    if rel/STRIPE==(rel+len-1)/STRIPE {
        let ranges=f.ranges.read().unwrap_or_else(|e|e.into_inner());
        if !active(){return;}
        let mut p=shard_lock(f,rel);
        if ranges.iter().all(|&(a,b)|b<=at||a>=at+len) {
            snapshot_piece(&mut p,start,at,at+len);
        }else{
            for (a,b) in outside(at,at+len,&ranges){snapshot_piece(&mut p,start,a,b);}
        }
    }else{
        // Cross-stripe events are indivisible at the submission frontier
        // and relative to overlapping producers.
        let ranges=f.ranges.write().unwrap_or_else(|e|e.into_inner());
        if !active(){return;}
        for (mut a,b) in outside(at,at+len,&ranges){
            while a<b {
                let end=(start+stripe_end(a-start)).min(b);
                snapshot_piece(&mut shard_lock(f,a-start),start,a,end);
                a=end;
            }
        }
    }
}
pub fn written(at:usize,len:usize,_event:Event){snapshot(at,len);}
pub(crate) fn layer_wrote(at:usize,len:usize){if active(){snapshot(at,len);}}
pub fn cards_own(ranges:&[(usize,usize)]){
    if !on(){return;}
    let mut state=feed().ranges.write().unwrap_or_else(|e|e.into_inner());
    state.clear();
    state.extend(ranges.iter().copied().filter(|&(a,b)|a<b));
    state.sort_unstable();
}
pub fn transient_pool(_range:(usize,usize)){}
pub fn regions(_regions:&[Region]){}
pub fn flipped(){
    let n=FLIPS.fetch_add(1,Ordering::Relaxed)+1;
    if n%300==0{tracing::info!(events=EVENTS.swap(0,Ordering::Relaxed),announced_bytes=BYTES.swap(0,Ordering::Relaxed),
        copies=COPIES.swap(0,Ordering::Relaxed),uploaded_bytes=SENT.swap(0,Ordering::Relaxed),
        scatter_ranges=SCATTER_RANGES.swap(0,Ordering::Relaxed),dispatches=DISPATCHES.swap(0,Ordering::Relaxed),
        native_copies=NATIVE_COPIES.swap(0,Ordering::Relaxed),cuts=CUTS.swap(0,Ordering::Relaxed),
        cut_us=SNAPSHOT_US.swap(0,Ordering::Relaxed),send_us=SEND_US.swap(0,Ordering::Relaxed),
        copy_queue_batches=COPY_QUEUE_BATCHES.swap(0,Ordering::Relaxed),bar_batches=BAR_BATCHES.swap(0,Ordering::Relaxed),"producer-fed graphics heap statistics");}
}
/// Taken under Host's ordered submission lock and retained by a split handoff.
/// Producers publishing after this cut cannot mutate the batch.
pub(crate) fn cut()->Batch{
    if !active(){return Batch::default();}
    let began=std::time::Instant::now();
    let f=feed();
    let _gate=f.ranges.write().unwrap_or_else(|e|e.into_inner());
    let dirty=f.dirty.swap(0,Ordering::Relaxed);
    if dirty==0{return Batch::default();}
    let shards=f.shards.iter().enumerate().filter(|(i,_)|dirty&(1u32<<i)!=0).map(|(_,p)|std::mem::take(&mut *p.lock().unwrap_or_else(|e|e.into_inner()))).collect();
    CUTS.fetch_add(1,Ordering::Relaxed);
    SNAPSHOT_US.fetch_add(began.elapsed().as_micros() as u64,Ordering::Relaxed);
    Batch{shards}
}
struct Upload{resource:ID3D12Resource,mapped:usize,capacity:usize,allocator:ID3D12CommandAllocator,list:ID3D12GraphicsCommandList,bar:bool,bounce:Option<crate::host::upq::Slot>}
// SAFETY: COM objects are free-threaded; CPU mapping and allocator/list are
// exclusively used by the sender and never reused before their fence.
unsafe impl Send for Upload{}
struct Transfers{
    fence:ID3D12Fence,next:u64,flights:Vec<(u64,Upload)>,free:Vec<Upload>
}
unsafe impl Send for Transfers{}
static TRANSFERS:OnceLock<Mutex<Transfers>>=OnceLock::new();
impl Upload{
    fn new(host:&crate::host::Host,n:usize)->Option<Self>{
        let capacity=n.max(64<<10).checked_next_power_of_two()?;
        static BAR:OnceLock<bool>=OnceLock::new();
        let card=capacity<=16<<20 && *BAR.get_or_init(||std::env::var_os("STIRLING_HEAP_BAR").is_none_or(|v|v!="0")) && host.video_memory().is_some_and(|v|v[0].saturating_sub(v[1])>=2<<30);
        let mapped_card=if card{host.mapped_card_buffer(capacity as u64,false)}else{None};
        let bar=mapped_card.is_some();
        let (resource,mapped)=mapped_card.or_else(||host.upload_buffer_own(capacity as u64))?;
        // SAFETY: ordinary direct-queue allocator and command list creation.
        let allocator:ID3D12CommandAllocator=unsafe{host.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)}.ok()?;
        let list:ID3D12GraphicsCommandList=unsafe{host.device.CreateCommandList(0,D3D12_COMMAND_LIST_TYPE_DIRECT,&allocator,None)}.ok()?;
        unsafe{list.Close()}.ok()?;
        Some(Self{resource,mapped:mapped as usize,capacity,allocator,list,bar,bounce:None})
    }
}
/// Runs ahead of the consuming lists on their ordered direct queue. The
/// native compute lane waits on that queue before running and joins it after.
pub(crate) fn send(host:&crate::host::Host,batch:Batch){
    if batch.is_empty(){return;}
    let began=std::time::Instant::now();
    let Some(shadow)=FED.wait().as_ref()else{crate::host::fail(format_args!("producer batch without GPU heap"));};
    let lock=TRANSFERS.get_or_init(||{
        let fence:ID3D12Fence=unsafe{host.device.CreateFence(0,D3D12_FENCE_FLAG_NONE)}.unwrap_or_else(|e|crate::host::fail(format_args!("heap feed fence: {e}")));
        Mutex::new(Transfers{fence,next:0,flights:Vec::new(),free:Vec::new()})
    });
    let mut t=lock.lock().unwrap_or_else(|e|e.into_inner());
    let mut completed=unsafe{t.fence.GetCompletedValue()};
    // Bound staging pressure even if the host gets far ahead of the card.
    while t.flights.iter().filter(|(v,_)|*v>completed).count()>=16 || t.flights.iter().filter(|(v,_)|*v>completed).map(|(_,u)|u.capacity).sum::<usize>()>256<<20 {
        let Some(oldest)=t.flights.iter().map(|(v,_)|*v).filter(|v|*v>completed).min() else{break;};
        // A null event is a synchronous fence wait (only under backpressure).
        unsafe{t.fence.SetEventOnCompletion(oldest,Default::default())}.unwrap_or_else(|e|crate::host::fail(format_args!("heap feed staging wait: {e}")));
        completed=unsafe{t.fence.GetCompletedValue()};
        if completed==u64::MAX||completed<oldest{crate::host::fail(format_args!("heap feed staging fence did not complete"));}
    }
    if completed==u64::MAX{crate::host::fail(format_args!("heap feed fence device removed"));}
    let mut i=0;while i<t.flights.len(){
        if t.flights[i].0<=completed {
            let (_,mut upload)=t.flights.swap_remove(i);
            if let Some(slot)=upload.bounce.take(){crate::host::upq::give_back(slot);}
            if t.free.len()<4&&upload.capacity<=64<<20{t.free.push(upload);}
        }else{i+=1;}
    }
    let n=batch.len();
    static SCATTER_ON:OnceLock<bool>=OnceLock::new();
    let pass=if batch.spans()>=16 && *SCATTER_ON.get_or_init(||std::env::var_os("STIRLING_HEAP_SCATTER").is_none_or(|v|v!="0")){
        scatter_pass(&host.device)
    }else{None};
    let header=if pass.is_some(){batch.spans().checked_mul(16).expect("heap feed headers")}else{0};
    let capacity=batch.capacity(header);
    let mut upload=t.free.iter().enumerate().filter(|(_,u)|u.capacity>=capacity).min_by_key(|(_,u)|u.capacity).map(|(i,_)|i)
        .map(|i|t.free.swap_remove(i)).or_else(||Upload::new(host,capacity)).unwrap_or_else(||crate::host::fail(format_args!("heap feed staging allocation {capacity} bytes")));
    let copies=batch.pack(header,|at,bytes|unsafe{std::ptr::copy_nonoverlapping(bytes.as_ptr(),(upload.mapped+at) as *mut u8,bytes.len());});
    let plan=UploadPlan::new(&copies,pass.is_some());
    plan.headers(upload.mapped);
    let written=plan.scatter.len()*16;
    if written<header{unsafe{std::ptr::write_bytes((upload.mapped+written) as *mut u8,0,header-written);}}
    let used=copies.iter().map(|&(_,src,len)|src+len).max().unwrap_or(0);
    static COPY_QUEUE:OnceLock<bool>=OnceLock::new();
    // Only independent staging data moves on COPY; actual guest-buffer
    // writes remain at their ordered DIRECT position. Retain the bounce
    // through the consumer fence, including fallback on pressure.
    std::sync::atomic::fence(Ordering::SeqCst);
    if upload.bar{BAR_BATCHES.fetch_add(1,Ordering::Relaxed);}
    else if !plan.scatter.is_empty() && used>=256<<10 && *COPY_QUEUE.get_or_init(||std::env::var_os("STIRLING_HEAP_COPY_QUEUE").is_none_or(|v|v!="0")){
        upload.bounce=unsafe{crate::host::upq::send(host,host.queue(),&upload.resource,used as u64)};
        if upload.bounce.is_some(){COPY_QUEUE_BATCHES.fetch_add(1,Ordering::Relaxed);}
    }
    // SAFETY: staging is exclusive; destinations are disjoint. Buffers
    // promote from COMMON for copy and decay at the ExecuteCommandLists cut.
    unsafe{
        upload.allocator.Reset().and_then(|()|upload.list.Reset(&upload.allocator,None)).unwrap_or_else(|e|crate::host::fail(format_args!("heap feed reset: {e}")));
        let source=upload.bounce.as_ref().and_then(crate::host::upq::Slot::bounce).unwrap_or(&upload.resource);
        let dispatches=record_uploads(&upload.list,&shadow.buffer,source,&plan,pass);
        DISPATCHES.fetch_add(dispatches,Ordering::Relaxed);
        NATIVE_COPIES.fetch_add(plan.native.len() as u64,Ordering::Relaxed);
        SCATTER_RANGES.fetch_add(plan.scatter.len() as u64,Ordering::Relaxed);
        // Publish the copied bytes to any alternate placed element grids
        // before the consuming lists. A global aliasing barrier names all
        // placements without holding per-view references on the upload list.
        let alias=D3D12_RESOURCE_BARRIER{
            Type:D3D12_RESOURCE_BARRIER_TYPE_ALIASING,Flags:D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous:D3D12_RESOURCE_BARRIER_0{Aliasing:std::mem::ManuallyDrop::new(D3D12_RESOURCE_ALIASING_BARRIER{
                pResourceBefore:std::mem::ManuallyDrop::new(None),pResourceAfter:std::mem::ManuallyDrop::new(None)
            })}
        };
        crate::barstat::rb(&upload.list,&[alias]);
        upload.list.Close().unwrap_or_else(|e|crate::host::fail(format_args!("heap feed close: {e}")));
        let list:ID3D12CommandList=upload.list.cast().unwrap_or_else(|e|crate::host::fail(format_args!("heap feed list: {e}")));
        std::sync::atomic::fence(Ordering::SeqCst);
        host.queue().ExecuteCommandLists(&[Some(list)]);
        t.next+=1;
        let value=t.next;
        host.queue().Signal(&t.fence,value).unwrap_or_else(|e|crate::host::fail(format_args!("heap feed signal: {e}")));
        t.flights.push((value,upload));
    }
    COPIES.fetch_add(copies.len() as u64,Ordering::Relaxed);SENT.fetch_add(n as u64,Ordering::Relaxed);
    SEND_US.fetch_add(began.elapsed().as_micros() as u64,Ordering::Relaxed);
}

struct ScatterPass {root:ID3D12RootSignature,pso:ID3D12PipelineState}
fn make_scatter(device:&ID3D12Device)->Option<ScatterPass>{
    let code=crate::host::compile(include_str!("heapfeed_scatter.hlsl"),windows::core::s!("main"),windows::core::s!("cs_5_1")).ok()?;
    unsafe{
        let root:ID3D12RootSignature=device.CreateRootSignature(0,&code).ok()?;
        let pso:ID3D12PipelineState=device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC{
            pRootSignature:std::mem::transmute_copy(&root),
            CS:D3D12_SHADER_BYTECODE{pShaderBytecode:code.as_ptr().cast(),BytecodeLength:code.len()},
            ..Default::default()
        }).ok()?;
        Some(ScatterPass{root,pso})
    }
}
fn scatter_pass(device:&ID3D12Device)->Option<&'static ScatterPass>{
    static PASS:OnceLock<Option<ScatterPass>>=OnceLock::new();
    static STARTED:AtomicBool=AtomicBool::new(false);
    if let Some(made)=PASS.get(){return made.as_ref();}
    if !STARTED.swap(true,Ordering::AcqRel){
        let device=device.clone();
        if std::thread::Builder::new().name("heap-scatter-pso".into()).spawn(move||{
            PASS.get_or_init(||{
                let made=make_scatter(&device);
                if made.is_some(){tracing::info!("producer-fed heap scatter uploads active");}
                else{tracing::warn!("producer-fed heap scatter unavailable; retaining exact copies");}
                made
            });
        }).is_err(){let _=PASS.set(None);}
    }
    None
}
struct UploadPlan {native:Vec<(usize,usize,usize)>,scatter:Vec<[u32;4]>}
impl UploadPlan {
    fn new(copies:&[(usize,usize,usize)],enabled:bool)->Self{
        let mut p=Self{native:Vec::new(),scatter:Vec::new()};
        for &(dst,src,n) in copies {
            if enabled&&scatterable(dst,src,n){p.scatter.push([dst as u32,src as u32,n as u32,0]);}
            else{p.native.push((dst,src,n));}
        }
        p
    }
    fn headers(&self,mapped:usize){
        // The reserved header area has at least one record per source span.
        if !self.scatter.is_empty(){unsafe{std::ptr::copy_nonoverlapping(self.scatter.as_ptr(),mapped as *mut [u32;4],self.scatter.len());}}
    }
}
/// Called once for the immutable upload frontier, with a fresh direct list.
/// Exact native copies and scatter writes target disjoint byte ranges.
/// The state transition orders them and returns the backing to COMMON.
unsafe fn record_uploads(list:&ID3D12GraphicsCommandList,dest:&ID3D12Resource,source:&ID3D12Resource,plan:&UploadPlan,pass:Option<&ScatterPass>)->u64 {
    unsafe {
        for &(dst,src,n) in &plan.native{list.CopyBufferRegion(dest,dst as u64,source,src as u64,n as u64);}
        if plan.scatter.is_empty(){return 0;}
        let pass=pass.expect("scatter plan has a pipeline");
        let before=if plan.native.is_empty(){D3D12_RESOURCE_STATE_COMMON}else{D3D12_RESOURCE_STATE_COPY_DEST};
        crate::barstat::rb(list,&[crate::host::transition(dest,before,D3D12_RESOURCE_STATE_UNORDERED_ACCESS)]);
        list.SetComputeRootSignature(&pass.root);
        list.SetPipelineState(&pass.pso);
        list.SetComputeRootShaderResourceView(1,source.GetGPUVirtualAddress());
        list.SetComputeRootUnorderedAccessView(2,dest.GetGPUVirtualAddress());
        let mut offset=0usize;
        let mut dispatches=0;
        while offset<plan.scatter.len(){
            let n=(plan.scatter.len()-offset).min(D3D12_CS_DISPATCH_MAX_THREAD_GROUPS_PER_DIMENSION as usize);
            let constants=[(offset*16) as u32,n as u32];
            list.SetComputeRoot32BitConstants(0,2,constants.as_ptr().cast(),0);
            list.Dispatch(n as u32,1,1);
            offset+=n;dispatches+=1;
        }
        crate::barstat::rb(list,&[crate::host::transition(dest,D3D12_RESOURCE_STATE_UNORDERED_ACCESS,D3D12_RESOURCE_STATE_COMMON)]);
        dispatches
    }
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]
    fn warp_heap_feed_preserves_gpu_written_gaps(){
        let _turn=crate::indirect::tests::warp_turn();
        let device=crate::inplace::tests::warp().expect("WARP device");
        let mut heap:Option<ID3D12Heap>=None;
        let desc=D3D12_HEAP_DESC{SizeInBytes:65536,Properties:D3D12_HEAP_PROPERTIES{Type:D3D12_HEAP_TYPE_DEFAULT,..Default::default()},Alignment:0,Flags:D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS};
        unsafe{device.CreateHeap(&desc,&mut heap)}.unwrap();
        let heap=heap.unwrap();
        let gpu=crate::heap_twin::place_plain(&device,&heap,0,65536).unwrap();
        let mut rig=crate::inplace::Rig::new(&device).unwrap();
        rig.store(&gpu,0,&[0x40;64]).unwrap();
        let mut pending=Pending::default();
        pending.insert(0,&[1;16]);pending.insert(8,&[2;8]);pending.insert(32,&[3;16]);
        let mut bytes=vec![0;pending.len()];
        for (dst,src,n) in pending.pack(|at,part|bytes[at..at+part.len()].copy_from_slice(part)){
            rig.store(&gpu,dst as u64,&bytes[src..src+n]).unwrap();
        }
        let got=rig.fetch(&gpu,0,64).unwrap();
        assert_eq!(&got[..8],&[1;8]);assert_eq!(&got[8..16],&[2;8]);assert_eq!(&got[16..32],&[0x40;16]);assert_eq!(&got[32..48],&[3;16]);assert_eq!(&got[48..],&[0x40;16]);
    }
    #[test]
    fn warp_scatter_preserves_unannounced_bytes_and_mixed_native_copies(){
        let _turn=crate::indirect::tests::warp_turn();
        let device=crate::inplace::tests::warp().expect("WARP device");
        let mut heap:Option<ID3D12Heap>=None;
        let desc=D3D12_HEAP_DESC{SizeInBytes:65536,Properties:D3D12_HEAP_PROPERTIES{Type:D3D12_HEAP_TYPE_DEFAULT,..Default::default()},Alignment:0,Flags:D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS};
        unsafe{device.CreateHeap(&desc,&mut heap)}.unwrap();
        let gpu=crate::heap_twin::place_plain(&device,&heap.unwrap(),0,65536).unwrap();
        let mut rig=crate::inplace::Rig::new(&device).unwrap();
        let mut expected=vec![0x40;65536];
        rig.store(&gpu,0,&expected).unwrap();
        let mut pending=Pending::default();
        for i in 0..500usize {
            let at=i*120+4;let len=4*(1+i%23);
            let bytes=vec![(i%251) as u8;len];
            pending.insert(at,&bytes);expected[at..at+len].copy_from_slice(&bytes);
        }
        pending.insert(65001,&[1,2,3]);expected[65001..65004].copy_from_slice(&[1,2,3]);
        let batch=Batch{shards:vec![pending]};
        let header=batch.spans()*16;
        let size=batch.capacity(header);
        let upload=rig.committed(D3D12_HEAP_TYPE_UPLOAD,size as u64,D3D12_RESOURCE_STATE_GENERIC_READ).unwrap();
        let mut mapped=std::ptr::null_mut();
        unsafe{upload.Map(0,None,Some(&mut mapped))}.unwrap();
        let copies=batch.pack(header,|at,b|unsafe{std::ptr::copy_nonoverlapping(b.as_ptr(),mapped.cast::<u8>().add(at),b.len());});
        let plan=UploadPlan::new(&copies,true);
        assert_eq!(plan.native.len(),1);assert_eq!(plan.scatter.len(),500);
        plan.headers(mapped as usize);
        unsafe{upload.Unmap(0,None);}
        let pass=make_scatter(&device).expect("compile real scatter shader");
        rig.run(|list|unsafe{assert_eq!(record_uploads(list,&gpu,&upload,&plan,Some(&pass)),1);}).unwrap();
        assert_eq!(rig.fetch(&gpu,0,65536).unwrap(),expected);
    }
    #[test]fn clips_to_registered_graphics_heap(){
        assert_eq!(clip(90,20,(100,200)),Some((100,10)));assert_eq!(clip(190,20,(100,200)),Some((190,10)));
        assert_eq!(clip(90,10,(100,200)),None);assert_eq!(clip(120,0,(100,200)),None);assert_eq!(clip(usize::MAX,2,(100,200)),None);
    }
}
