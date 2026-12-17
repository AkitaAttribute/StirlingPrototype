//! Producer-fed graphics heap. One device-local buffer, exact immutable CPU
//! snapshots, ordered GPU uploads, and fence-retired staging allocations.
//! Only the verified title reservation uses this path.
use std::sync::{Arc,Mutex,OnceLock};
use std::sync::atomic::{AtomicBool,AtomicU64,Ordering};
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;
use crate::shadow::Shadow;
use crate::heapfeed_pending::{Pending,outside};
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
#[derive(Default)]
struct Feed { pending:Pending, gpu_ranges:Vec<(usize,usize)> }
static FEED:OnceLock<Mutex<Feed>>=OnceLock::new();
fn feed()->std::sync::MutexGuard<'static,Feed>{FEED.get_or_init(Default::default).lock().unwrap_or_else(|e|e.into_inner())}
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
    let mut state=feed();
    let mut first=vec![0u8;len];
    if !crate::host::read_into(start as *const u8,&mut first){return None;}
    let shadow=Shadow::fed(crate::inplace::Placed{buffer,heap,backing:crate::inplace::PlacementBacking::HeapTwin,gpu,bias:0,keep:None},start as u64,len as u64);
    state.pending.bytes=first;
    state.pending.replace(0,len,0);
    ACTIVE.store(true,Ordering::Release);
    drop(state);
    crate::residency::placed(&shadow.buffer,len as u64);
    crate::cardledger::made(&host.device,&shadow.buffer,crate::cardledger::Kind::OtherLocal);
    tracing::info!(start,bytes=len,"producer-fed graphics heap: one GPU buffer, no per-resource refresh or readback");
    Some(shadow)
}
fn snapshot(at:usize,len:usize) {
    if !on(){return;}
    let Some((at,len))=RANGE.get().and_then(|&bounds|clip(at,len,bounds))else{return;};
    let mut state=feed();
    if !active(){return;} // first fill covers preceding announcements
    let start=RANGE.get().unwrap().0;
    let pieces=outside(at,at+len,&state.gpu_ranges);
    for (a,b) in pieces {
        let n=b-a;
        let offset=state.pending.bytes.len();
        state.pending.bytes.resize(offset+n,0);
        let dst=unsafe{state.pending.bytes.as_mut_ptr().add(offset)};
        // The hooked producer has finished the bytes. The protected copy
        // avoids kernel calls on the common path; failed reads fail closed.
        let copied=crate::safecopy::on()&&unsafe{crate::safecopy::copy(dst,a as *const u8,n)};
        if !copied&&!crate::host::read_into(a as *const u8,&mut state.pending.bytes[offset..offset+n]){
            crate::host::fail(format_args!("producer-fed heap unreadable at {a:#x}+{n:#x}"));
        }
        state.pending.replace(a-start,b-start,offset);
        EVENTS.fetch_add(1,Ordering::Relaxed);BYTES.fetch_add(n as u64,Ordering::Relaxed);
    }
    // Reclaim superseded snapshots without walking guest memory.
    if state.pending.bytes.len()>64<<20 && state.pending.bytes.len()>state.pending.len().saturating_mul(2){
        state.pending.compact();
    }
}
pub fn written(at:usize,len:usize,_event:Event){snapshot(at,len);}
pub(crate) fn layer_wrote(at:usize,len:usize){if active(){snapshot(at,len);}}
pub fn cards_own(ranges:&[(usize,usize)]){
    if !on(){return;}
    let mut state=feed();state.gpu_ranges.clear();
    state.gpu_ranges.extend(ranges.iter().copied().filter(|&(a,b)|a<b));
    state.gpu_ranges.sort_unstable();
}
pub fn transient_pool(_range:(usize,usize)){}
pub fn regions(_regions:&[Region]){}
pub fn flipped(){
    let n=FLIPS.fetch_add(1,Ordering::Relaxed)+1;
    if n%300==0{tracing::info!(events=EVENTS.swap(0,Ordering::Relaxed),announced_bytes=BYTES.swap(0,Ordering::Relaxed),
        copies=COPIES.swap(0,Ordering::Relaxed),uploaded_bytes=SENT.swap(0,Ordering::Relaxed),"producer-fed graphics heap statistics");}
}
/// Taken under Host's ordered submission lock and retained by a split handoff.
/// Producers publishing after this cut cannot mutate the batch.
pub(crate) fn cut()->Pending{if active(){std::mem::take(&mut feed().pending)}else{Pending::default()}}
struct Upload{resource:ID3D12Resource,mapped:usize,capacity:usize,allocator:ID3D12CommandAllocator,list:ID3D12GraphicsCommandList}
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
        let (resource,mapped)=host.upload_buffer_own(capacity as u64)?;
        // SAFETY: ordinary direct-queue allocator and command list creation.
        let allocator:ID3D12CommandAllocator=unsafe{host.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)}.ok()?;
        let list:ID3D12GraphicsCommandList=unsafe{host.device.CreateCommandList(0,D3D12_COMMAND_LIST_TYPE_DIRECT,&allocator,None)}.ok()?;
        unsafe{list.Close()}.ok()?;
        Some(Self{resource,mapped:mapped as usize,capacity,allocator,list})
    }
}
/// Runs ahead of the consuming lists on their ordered direct queue. The
/// native compute lane waits on that queue before running and joins it after.
pub(crate) fn send(host:&crate::host::Host,batch:Pending){
    if batch.is_empty(){return;}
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
            let (_,upload)=t.flights.swap_remove(i);
            if t.free.len()<4&&upload.capacity<=64<<20{t.free.push(upload);}
        }else{i+=1;}
    }
    let n=batch.len();
    let upload=t.free.iter().enumerate().filter(|(_,u)|u.capacity>=n).min_by_key(|(_,u)|u.capacity).map(|(i,_)|i)
        .map(|i|t.free.swap_remove(i)).or_else(||Upload::new(host,n)).unwrap_or_else(||crate::host::fail(format_args!("heap feed staging allocation {n} bytes")));
    let copies=batch.pack(|at,bytes|unsafe{std::ptr::copy_nonoverlapping(bytes.as_ptr(),(upload.mapped+at) as *mut u8,bytes.len());});
    // SAFETY: staging is exclusive; destinations are disjoint. Buffers
    // promote from COMMON for copy and decay at the ExecuteCommandLists cut.
    unsafe{
        upload.allocator.Reset().and_then(|()|upload.list.Reset(&upload.allocator,None)).unwrap_or_else(|e|crate::host::fail(format_args!("heap feed reset: {e}")));
        for &(dst,src,len) in &copies{
            upload.list.CopyBufferRegion(&shadow.buffer,dst as u64,&upload.resource,src as u64,len as u64);
        }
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
    #[test]fn clips_to_registered_graphics_heap(){
        assert_eq!(clip(90,20,(100,200)),Some((100,10)));assert_eq!(clip(190,20,(100,200)),Some((190,10)));
        assert_eq!(clip(90,10,(100,200)),None);assert_eq!(clip(120,0,(100,200)),None);assert_eq!(clip(usize::MAX,2,(100,200)),None);
    }
}
