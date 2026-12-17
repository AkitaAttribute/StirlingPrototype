//! Producer-fed graphics heap. One device-local buffer, exact immutable CPU
//! snapshots, ordered GPU uploads, and fence-retired staging allocations.
//! Only the verified title reservation uses this path.
use std::sync::{Arc,Mutex,OnceLock};
use std::sync::atomic::{AtomicBool,AtomicU64,Ordering};
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;
use crate::shadow::Shadow;
use crate::causal_log::{self as diag,C};
use crate::heapfeed_pending::{Pending,outside,scatterable};
#[cfg(test)] use crate::heapfeed_pending::Batch as PackedBatch;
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
static COPY_QUEUE_BYTES:AtomicU64=AtomicU64::new(0);
static MAPPED_BYTES:AtomicU64=AtomicU64::new(0);
static FALLBACK_BYTES:AtomicU64=AtomicU64::new(0);
const SHARDS:usize=64;
const STRIPE:usize=4<<20;
struct Shard { pending:LivePending, gpu_ranges:Vec<(usize,usize)> }
struct Feed { shards:[Mutex<Shard>;SHARDS] }
static FEED:OnceLock<Feed>=OnceLock::new();
fn feed()->&'static Feed {
    FEED.get_or_init(||Feed{shards:std::array::from_fn(|_|Mutex::new(Shard{pending:LivePending::default(),gpu_ranges:Vec::new()}))})
}
fn shard(at:usize)->usize{(at/STRIPE)%SHARDS}
fn stripe_end(at:usize)->usize{(at/STRIPE+1)*STRIPE}
fn shard_lock(f:&Feed,index:usize)->std::sync::MutexGuard<'_,Shard>{
    f.shards[index].lock().unwrap_or_else(|e|e.into_inner())
}
/// Cuts, initialization and ownership changes acquire the same ordered
/// stripe locks as multi-stripe producers. No global reader/writer gate is
/// touched by ordinary single-stripe writers.
fn all_shards(f:&Feed)->[std::sync::MutexGuard<'_,Shard>;SHARDS]{
    std::array::from_fn(|i|shard_lock(f,i))
}
fn stripe_mask(at:usize,len:usize)->u64{
    if len==0{return 0;}
    let first=at/STRIPE;let last=(at+len-1)/STRIPE;
    if last-first>=SHARDS-1{return u64::MAX;}
    (first..=last).fold(0,|mask,i|mask|(1u64<<(i%SHARDS)))
}

const PAGE_SHIFT:usize=32;
const PAGE_MASK:usize=(1usize<<PAGE_SHIFT)-1;
const PAGE_BUDGET:u64=384<<20;
const PAGE_SPARE:usize=192<<20;
const MIN_PAGE:usize=256<<10;
const PAGE_CLASSES:usize=12;
static PAGE_BYTES:AtomicU64=AtomicU64::new(0);
struct PagePool{classes:[Vec<SnapshotPage>;PAGE_CLASSES],bytes:usize}
impl PagePool{
    fn new()->Self{Self{classes:std::array::from_fn(|_|Vec::new()),bytes:0}}
    fn class(cap:usize)->usize{(cap.trailing_zeros() as usize).saturating_sub(MIN_PAGE.trailing_zeros()as usize).min(PAGE_CLASSES-1)}
    fn take(&mut self,n:usize)->Option<SnapshotPage>{
        for c in Self::class(n)..PAGE_CLASSES{
            let v=&mut self.classes[c];
            if let Some(i)=v.iter().position(|p|p.capacity>=n){
                let mut p=v.swap_remove(i);self.bytes-=p.capacity;p.used=0;return Some(p);
            }
        }None
    }
    fn evict(&mut self)->Option<SnapshotPage>{
        for v in self.classes.iter_mut().rev(){
            if let Some(p)=v.pop(){self.bytes-=p.capacity;return Some(p);}
        }None
    }
}
static PAGES:OnceLock<Mutex<PagePool>>=OnceLock::new();
fn page_pool()->&'static Mutex<PagePool>{PAGES.get_or_init(||Mutex::new(PagePool::new()))}
struct SnapshotPage{
    resource:ID3D12Resource, ptr:usize, capacity:usize, used:usize, bar:bool, write_combined:bool,
}
// SAFETY: a mapped resource has one producer journal owner until cut, then
// one sender/flight owner. The mapping is never reused before its GPU fence.
unsafe impl Send for SnapshotPage{}
impl Drop for SnapshotPage {
    fn drop(&mut self){PAGE_BYTES.fetch_sub(self.capacity as u64,Ordering::Relaxed);}
}
impl SnapshotPage {
    fn take(n:usize)->Option<Self>{
        let cap=n.max(MIN_PAGE).checked_next_power_of_two()?;
        // Prefer the exact size class. Never destroy a resource while the
        // pool mutex is held, including eviction under the hard budget.
        loop{
            let mut free=page_pool().lock().unwrap_or_else(|e|e.into_inner());
            if let Some(p)=free.take(cap){diag::add(C::PagesReuse,1);return Some(p);}
            if PAGE_BYTES.fetch_update(Ordering::AcqRel,Ordering::Relaxed,|v|v.checked_add(cap as u64).filter(|&n|n<=PAGE_BUDGET)).is_ok(){break;}
            let evicted=free.evict();drop(free);
            if evicted.is_none(){diag::add(C::PagesRefused,1);return None;}
            drop(evicted);
        }
        let phase=diag::now();
        let made=(||{
            let host=crate::host::host_made()?;
            static BAR:OnceLock<bool>=OnceLock::new();
            let bar=cap<=4<<20 && *BAR.get_or_init(||std::env::var_os("STIRLING_HEAP_BAR").is_none_or(|v|v!="0"))
                && host.video_memory().is_some_and(|v|v[0].saturating_sub(v[1])>=2<<30);
            let direct=if bar{host.mapped_card_buffer(cap as u64,false)}else{None};
            let bar=direct.is_some();
            let (resource,ptr,wb)=direct.map(|(r,p)|(r,p,false)).or_else(||host.upload_buffer_maybe_wb(cap as u64,true))?;
            Some(Self{resource,ptr:ptr as usize,capacity:cap,used:0,bar,write_combined:!wb})
        })();
        diag::elapsed(C::PageAllocateNs,phase);
        if made.is_none(){PAGE_BYTES.fetch_sub(cap as u64,Ordering::Relaxed);diag::add(C::PagesRefused,1);}else{diag::add(C::PagesNew,1);diag::add(C::PagesBytes,cap as u64);}
        made
    }
    fn put(mut self){
        self.used=0;
        let mut free=page_pool().lock().unwrap_or_else(|e|e.into_inner());
        if self.capacity<=16<<20 && free.bytes+self.capacity<=PAGE_SPARE{
            let c=PagePool::class(self.capacity);free.bytes+=self.capacity;free.classes[c].push(self);
        }else{drop(free);drop(self);}
    }
    fn reserve(&mut self,n:usize)->Option<(usize,usize)>{
        let at=self.used.next_multiple_of(4);
        let end=at.checked_add(n)?;
        if end>self.capacity{return None;}
        // All bytes in the copy-queue source extent are initialized.
        if at>self.used{unsafe{std::ptr::write_bytes((self.ptr+self.used)as *mut u8,0,at-self.used);}}
        self.used=end;
        Some((at,self.ptr+at))
    }
}
#[derive(Default)]
struct LivePending{pending:Pending,pages:Vec<SnapshotPage>}
impl LivePending{
    fn reserve_mapped(&mut self,n:usize)->Option<(usize,*mut u8,bool)>{
        static ON:OnceLock<bool>=OnceLock::new();
        if !*ON.get_or_init(||std::env::var_os("STIRLING_HEAP_DIRECT_STAGING").is_none_or(|v|v!="0")){return None;}
        if self.pages.last().is_none_or(|p|p.used.next_multiple_of(4).saturating_add(n)>p.capacity){
            self.pages.push(SnapshotPage::take(n)?);
        }
        let index=self.pages.len(); // zero is the CPU fallback arena
        let page=self.pages.last_mut()?;
        let (at,ptr)=page.reserve(n)?;
        Some(((index<<PAGE_SHIFT)|at,ptr as *mut u8,page.write_combined))
    }
    fn compact_cpu(&mut self){
        if self.pending.bytes.len()<=16<<20{return;}
        let live:usize=self.pending.spans.iter().filter(|(_,s)|s.source>>PAGE_SHIFT==0).map(|(&at,s)|s.end-at).sum();
        if self.pending.bytes.len()<=live.saturating_mul(2){return;}
        let mut bytes=Vec::with_capacity(live);
        for (&at,s) in self.pending.spans.iter_mut().filter(|(_,s)|s.source>>PAGE_SHIFT==0){
            let source=bytes.len();bytes.extend_from_slice(&self.pending.bytes[s.source..s.source+s.end-at]);s.source=source;
        }
        self.pending.bytes=bytes;
    }
}
#[derive(Default)]
pub(crate) struct Batch{shards:Vec<LivePending>}
impl Batch{
    fn is_empty(&self)->bool{self.shards.iter().all(|p|p.pending.is_empty())}
    fn len(&self)->usize{self.shards.iter().map(|p|p.pending.len()).sum()}
    fn spans(&self)->usize{self.shards.iter().map(|p|p.pending.spans.len()).sum()}
    fn cpu_len(&self)->usize{
        self.shards.iter().map(|p|p.pending.spans.iter().filter(|(_,s)|s.source>>PAGE_SHIFT==0).map(|(&at,s)|s.end-at).sum::<usize>()).sum()
    }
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
    let mut gates=all_shards(f);
    let mut at=0;
    while at<len {
        let end=stripe_end(at).min(len);
        let mut first=vec![0u8;end-at];
        if !crate::host::read_into((start+at) as *const u8,&mut first){return None;}
        let p=&mut gates[shard(at)].pending;
        let source=p.pending.bytes.len();
        if source==0 {p.pending.bytes=first;}else{p.pending.bytes.extend_from_slice(&first);}
        p.pending.replace(at,end,source);
        at=end;
    }
    let shadow=Shadow::fed(crate::inplace::Placed{buffer,heap,backing:crate::inplace::PlacementBacking::HeapTwin,gpu,bias:0,keep:None},start as u64,len as u64);
    ACTIVE.store(true,Ordering::Release);
    drop(gates);
    crate::residency::placed(&shadow.buffer,len as u64);
    crate::cardledger::made(&host.device,&shadow.buffer,crate::cardledger::Kind::OtherLocal);
    tracing::info!(start,bytes=len,"producer-fed graphics heap: one GPU buffer, no per-resource refresh or readback");
    Some(shadow)
}
fn snapshot_piece(p:&mut LivePending,start:usize,a:usize,b:usize){
    let n=b-a;
    let sample=diag::sampled(true);if sample.is_some(){diag::add(C::ProducerSamples,1);}
    let source;
    if let Some((index,dst,write_combined))=p.reserve_mapped(n){
        source=index;
        // The producer publishes the final bytes directly into fence-owned
        // staging. No intermediate CPU snapshot is read again by the sender.
        let copied=crate::safecopy::on()&&unsafe{crate::safecopy::copy(dst,a as *const u8,n)};
        if !copied{
            unsafe{std::ptr::write_bytes(dst,0,n);}
            if !crate::host::read_into(a as *const u8,unsafe{std::slice::from_raw_parts_mut(dst,n)}){
                crate::host::fail(format_args!("producer-fed heap unreadable at {a:#x}+{n:#x}"));
            }
        }
        // WC/BAR stores must leave the producing core before the journal
        // publishes them. A fence only on the sender's core cannot do this.
        diag::elapsed(C::ProducerCopyNs,sample);
        let t=sample.map(|_|std::time::Instant::now());
        if write_combined{std::sync::atomic::fence(Ordering::SeqCst);}
        diag::elapsed(C::ProducerFenceNs,t);
        MAPPED_BYTES.fetch_add(n as u64,Ordering::Relaxed);
    }else{
        source=p.pending.bytes.len();
        assert!(source.checked_add(n).is_some_and(|v|v<=PAGE_MASK));
        p.pending.bytes.reserve(n);
        let dst=unsafe{p.pending.bytes.as_mut_ptr().add(source)};
        let copied=crate::safecopy::on()&&unsafe{crate::safecopy::copy(dst,a as *const u8,n)};
        if copied{unsafe{p.pending.bytes.set_len(source+n);}}
        else{
            p.pending.bytes.resize(source+n,0);
            if !crate::host::read_into(a as *const u8,&mut p.pending.bytes[source..source+n]){
                crate::host::fail(format_args!("producer-fed heap unreadable at {a:#x}+{n:#x}"));
            }
        }
        FALLBACK_BYTES.fetch_add(n as u64,Ordering::Relaxed);
        diag::elapsed(C::ProducerCopyNs,sample);
    }
    let t=sample.map(|_|std::time::Instant::now());
    p.pending.replace_external(a-start,b-start,source);
    EVENTS.fetch_add(1,Ordering::Relaxed);BYTES.fetch_add(n as u64,Ordering::Relaxed);
    p.compact_cpu();
    diag::elapsed(C::ProducerJournalNs,t);
}
fn snapshot_stripe(s:&mut Shard,start:usize,a:usize,b:usize){
    if s.gpu_ranges.iter().all(|&(x,y)|y<=a||x>=b){
        snapshot_piece(&mut s.pending,start,a,b);
    }else{
        for (a,b) in outside(a,b,&s.gpu_ranges){snapshot_piece(&mut s.pending,start,a,b);}
    }
}
fn snapshot(at:usize,len:usize,kind:usize) {
    if !on(){return;}
    let Some((at,len))=RANGE.get().and_then(|&bounds|clip(at,len,bounds))else{return;};
    let start=RANGE.get().unwrap().0;
    let f=feed();let rel=at-start;
    diag::event(kind,len);
    let sampled=diag::sampled(false);if sampled.is_some(){diag::add(C::ProducerShardSamples,1);}
    if rel/STRIPE==(rel+len-1)/STRIPE{
        let mut p=shard_lock(f,shard(rel));
        diag::elapsed(C::ProducerShardNs,sampled);
        if active(){snapshot_stripe(&mut p,start,at,at+len);}
    }else{
        // Acquire only touched stripes, in the same total order as cuts.
        // Cross-stripe writes are atomic with respect to a submission cut.
        let mask=stripe_mask(rel,len);
        let mut guards:[Option<std::sync::MutexGuard<'_,Shard>>;SHARDS]=std::array::from_fn(|i|
            (mask&(1u64<<i)!=0).then(||shard_lock(f,i)));
        diag::elapsed(C::ProducerShardNs,sampled);
        if !active(){return;}
        let mut a=at;
        while a<at+len{
            let end=(start+stripe_end(a-start)).min(at+len);
            snapshot_stripe(guards[shard(a-start)].as_mut().unwrap(),start,a,end);
            a=end;
        }
    }
}
pub fn written(at:usize,len:usize,event:Event){snapshot(at,len,event as usize);}
pub(crate) fn layer_wrote(at:usize,len:usize){if active(){snapshot(at,len,8);}}
pub fn cards_own(ranges:&[(usize,usize)]){
    if !on(){return;}
    let Some(&(start,end))=RANGE.get()else{return;};
    let mut gates=all_shards(feed());
    for g in &mut gates{g.gpu_ranges.clear();}
    for &(a,b) in ranges{
        let mut a=a.max(start);let b=b.min(end);
        while a<b{
            let stop=(start+stripe_end(a-start)).min(b);
            gates[shard(a-start)].gpu_ranges.push((a,stop));a=stop;
        }
    }
    for g in &mut gates{g.gpu_ranges.sort_unstable();}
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
        copy_queue_batches=COPY_QUEUE_BATCHES.swap(0,Ordering::Relaxed),bar_batches=BAR_BATCHES.swap(0,Ordering::Relaxed),
        copy_queue_bytes=COPY_QUEUE_BYTES.swap(0,Ordering::Relaxed),
        mapped_producer_bytes=MAPPED_BYTES.swap(0,Ordering::Relaxed),cpu_fallback_bytes=FALLBACK_BYTES.swap(0,Ordering::Relaxed),mapped_retained_bytes=PAGE_BYTES.load(Ordering::Relaxed),"producer-fed graphics heap statistics");}
}
/// Taken under Host's ordered submission lock and retained by a split handoff.
/// Producers publishing after this cut cannot mutate the batch.
pub(crate) fn cut()->Batch{
    if !active(){return Batch::default();}
    let began=std::time::Instant::now();
    let f=feed();
    let gate_time=diag::now();
    let mut gates=all_shards(f);
    diag::elapsed(C::CutGateNs,gate_time);
    let mut shards=Vec::new();
    for g in &mut gates{
        if !g.pending.pending.is_empty(){shards.push(std::mem::take(&mut g.pending));}
    }
    drop(gates);
    if shards.is_empty(){diag::add(C::CutEmpty,1);return Batch::default();}
    CUTS.fetch_add(1,Ordering::Relaxed);
    SNAPSHOT_US.fetch_add(began.elapsed().as_micros() as u64,Ordering::Relaxed);
    Batch{shards}
}
struct Upload{resource:ID3D12Resource,mapped:usize,capacity:usize,allocator:ID3D12CommandAllocator,list:ID3D12GraphicsCommandList,bar:bool,bounce:Option<crate::host::upq::Slot>,pages:Vec<SnapshotPage>,timing:Option<diag::GpuTimes>}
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
        Some(Self{resource,mapped:mapped as usize,capacity,allocator,list,bar,bounce:None,pages:Vec::new(),timing:diag::GpuTimes::new(&host.device,host.queue(),false)})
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
    let phase=diag::now();
    let mut t=lock.lock().unwrap_or_else(|e|e.into_inner());
    diag::elapsed(C::SenderLockNs,phase);
    let mut completed=unsafe{t.fence.GetCompletedValue()};
    // Bound staging pressure even if the host gets far ahead of the card.
    while t.flights.iter().filter(|(v,_)|*v>completed).count()>=16 || t.flights.iter().filter(|(v,_)|*v>completed).map(|(_,u)|u.capacity+u.pages.iter().map(|p|p.capacity).sum::<usize>()).sum::<usize>()>256<<20 {
        let Some(oldest)=t.flights.iter().map(|(v,_)|*v).filter(|v|*v>completed).min() else{break;};
        // A null event is a synchronous fence wait (only under backpressure).
        let phase=diag::now();diag::add(C::SenderBackpressureCount,1);
        unsafe{t.fence.SetEventOnCompletion(oldest,Default::default())}.unwrap_or_else(|e|crate::host::fail(format_args!("heap feed staging wait: {e}")));
        diag::elapsed(C::SenderBackpressureNs,phase);
        completed=unsafe{t.fence.GetCompletedValue()};
        if completed==u64::MAX||completed<oldest{crate::host::fail(format_args!("heap feed staging fence did not complete"));}
    }
    if completed==u64::MAX{crate::host::fail(format_args!("heap feed fence device removed"));}
    let phase=diag::now();
    let mut i=0;while i<t.flights.len(){
        if t.flights[i].0<=completed {
            let (_,mut upload)=t.flights.swap_remove(i);
            if let Some(m)=upload.timing.as_mut(){let _=m.retire();}
            if let Some(slot)=upload.bounce.take(){crate::host::upq::give_back(slot);}
            for page in upload.pages.drain(..){page.put();}
            if t.free.len()<4&&upload.capacity<=64<<20{t.free.push(upload);}
        }else{i+=1;}
    }
    diag::elapsed(C::SenderRetireNs,phase);
    let phase=diag::now();
    let n=batch.len();
    static SCATTER_ON:OnceLock<bool>=OnceLock::new();
    let pass=if batch.spans()>=16 && *SCATTER_ON.get_or_init(||std::env::var_os("STIRLING_HEAP_SCATTER").is_none_or(|v|v!="0")){
        scatter_pass(&host.device)
    }else{None};
    let header=if pass.is_some(){batch.spans().checked_mul(16).expect("heap feed headers")}else{0};
    let capacity=batch.cpu_len().checked_add(header).and_then(|v|v.checked_add(batch.spans().checked_mul(3)?)).expect("heap staging capacity");
    let mut upload=t.free.iter().enumerate().filter(|(_,u)|u.capacity>=capacity).min_by_key(|(_,u)|u.capacity).map(|(i,_)|i)
        .map(|i|t.free.swap_remove(i)).or_else(||Upload::new(host,capacity)).unwrap_or_else(||crate::host::fail(format_args!("heap feed staging allocation {capacity} bytes")));
    diag::elapsed(C::SenderAllocNs,phase);
    let phase=diag::now();
    let (plans,pages,used)=pack_live(batch,header,upload.mapped,pass.is_some());
    upload.pages=pages;
    let mut header_at=0;
    for p in &plans{
        p.headers_at(upload.mapped,header_at);
        header_at+=p.scatter.len()*16;
    }
    if header_at<header{unsafe{std::ptr::write_bytes((upload.mapped+header_at) as *mut u8,0,header-header_at);}}
    let ranges:usize=plans.iter().map(|p|p.native.len()+p.scatter.len()).sum();
    let native:usize=plans.iter().map(|p|p.native.len()).sum();
    let scatter:usize=plans.iter().map(|p|p.scatter.len()).sum();
    static COPY_QUEUE:OnceLock<bool>=OnceLock::new();
    std::sync::atomic::fence(Ordering::SeqCst);
    // The first source is metadata/CPU fallback; all mapped producer pages
    // follow it. One private bounce, one COPY submission, one GPU handoff.
    let mut offsets=vec![0u64;plans.len()];
    let mut total=(used as u64).next_multiple_of(256);
    for (i,p) in upload.pages.iter().enumerate(){offsets[i+1]=total;total=total.saturating_add((p.used as u64).next_multiple_of(256));}
    diag::elapsed(C::SenderPackNs,phase);
    let phase=diag::now();
    let mut joined=None;
    let all_bar=upload.bar&&upload.pages.iter().all(|p|p.bar);
    if all_bar{BAR_BATCHES.fetch_add(1,Ordering::Relaxed);}
    else if scatter!=0 && (256<<10..=512<<20).contains(&total) && *COPY_QUEUE.get_or_init(||std::env::var_os("STIRLING_HEAP_COPY_QUEUE").is_none_or(|v|v!="0")){
        // Rebase metadata into a single source address space before COPY.
        // One scatter dispatch can consume every page of the private bounce.
        let combined=UploadPlan::join(&plans,&offsets);
        combined.headers_at(upload.mapped,0);
        std::sync::atomic::fence(Ordering::SeqCst);
        let mut sources=Vec::with_capacity(plans.len());
        if used!=0{sources.push((&upload.resource,used as u64,0));}
        for (i,p) in upload.pages.iter().enumerate(){if p.used!=0{sources.push((&p.resource,p.used as u64,offsets[i+1]));}}
        let actual_bytes=sources.iter().map(|&(_,n,_)|n).sum::<u64>();
        upload.bounce=unsafe{crate::host::upq::send_many(host,host.queue(),&sources,total)};
        if upload.bounce.is_some(){
            joined=Some(combined);
            COPY_QUEUE_BATCHES.fetch_add(1,Ordering::Relaxed);
            COPY_QUEUE_BYTES.fetch_add(actual_bytes,Ordering::Relaxed);
        }else{
            // No submission happened; restore page-relative metadata.
            let mut at=0;
            for p in &plans{p.headers_at(upload.mapped,at);at+=p.scatter.len()*16;}
        }
    }
    diag::elapsed(C::SenderCopyHandoffNs,phase);
    let phase=diag::now();
    // SAFETY: staging is exclusive; destinations are disjoint. Buffers
    // promote from COMMON for copy and decay at the ExecuteCommandLists cut.
    unsafe{
        upload.allocator.Reset().and_then(|()|upload.list.Reset(&upload.allocator,None)).unwrap_or_else(|e|crate::host::fail(format_args!("heap feed reset: {e}")));
        let bounce=upload.bounce.as_ref().and_then(crate::host::upq::Slot::bounce);
        let header_source=bounce.unwrap_or(&upload.resource);
        let mut groups=Vec::with_capacity(plans.len());
        if let Some(plan)=joined.as_ref(){groups.push((header_source,0u64,plan));}
        else{
            groups.push((header_source,0u64,&plans[0]));
            for (i,page) in upload.pages.iter().enumerate(){groups.push((&page.resource,0,&plans[i+1]));}
        }
        if let Some(m)=upload.timing.as_ref(){m.mark(&upload.list,0);}
        let dispatches=record_many(&upload.list,&shadow.buffer,header_source,&groups,pass,upload.timing.as_ref());
        DISPATCHES.fetch_add(dispatches,Ordering::Relaxed);
        NATIVE_COPIES.fetch_add(native as u64,Ordering::Relaxed);
        SCATTER_RANGES.fetch_add(scatter as u64,Ordering::Relaxed);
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
        diag::add(C::FedAliasBarriers,1);
        if let Some(m)=upload.timing.as_mut(){m.mark(&upload.list,3);m.resolve(&upload.list);}
        upload.list.Close().unwrap_or_else(|e|crate::host::fail(format_args!("heap feed close: {e}")));
        let list:ID3D12CommandList=upload.list.cast().unwrap_or_else(|e|crate::host::fail(format_args!("heap feed list: {e}")));
        std::sync::atomic::fence(Ordering::SeqCst);
        diag::elapsed(C::SenderRecordNs,phase);
        let phase=diag::now();
        crate::host::before_send(host.queue());
        host.queue().ExecuteCommandLists(&[Some(list)]);
        t.next+=1;
        let value=t.next;
        host.queue().Signal(&t.fence,value).unwrap_or_else(|e|crate::host::fail(format_args!("heap feed signal: {e}")));
        t.flights.push((value,upload));
        diag::elapsed(C::SenderExecuteNs,phase);
    }
    COPIES.fetch_add(ranges as u64,Ordering::Relaxed);SENT.fetch_add(n as u64,Ordering::Relaxed);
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
    fn join(plans:&[Self],offsets:&[u64])->Self{
        let mut joined=Self{native:Vec::new(),scatter:Vec::new()};
        assert_eq!(plans.len(),offsets.len());
        for (p,&base) in plans.iter().zip(offsets){
            let base=usize::try_from(base).expect("bounce offset");
            for &(dst,src,n) in &p.native{merge_range(&mut joined.native,dst,base+src,n);}
            for &r in &p.scatter{
                let src=u32::try_from(base+r[1] as usize).expect("bounce scatter offset");
                joined.scatter.push([r[0],src,r[2],0]);
            }
        }
        joined
    }
    fn headers_at(&self,mapped:usize,offset:usize){
        // The reserved header area has at least one record per source span.
        if !self.scatter.is_empty(){unsafe{std::ptr::copy_nonoverlapping(self.scatter.as_ptr(),(mapped+offset) as *mut [u32;4],self.scatter.len());}}
    }
    #[cfg(test)]fn headers(&self,mapped:usize){self.headers_at(mapped,0);}

}

fn merge_range(ranges:&mut Vec<(usize,usize,usize)>,at:usize,src:usize,n:usize){
    if let Some(last)=ranges.last_mut().filter(|r|r.0+r.2==at&&r.1+r.2==src){last.2+=n;}
    else{ranges.push((at,src,n));}
}
/// Sender writes only metadata and the explicit CPU fallback spans. Mapped
/// payload addresses already belong to immutable pages, not title memory.
fn pack_live(batch:Batch,header:usize,mapped:usize,scatter:bool)->(Vec<UploadPlan>,Vec<SnapshotPage>,usize){
    let mut cpu=Vec::new();
    let mut src=header;
    let mut plans=Vec::new();
    let mut pages=Vec::new();
    for shard in batch.shards{
        let mut page_ranges:Vec<Vec<(usize,usize,usize)>>=(0..shard.pages.len()).map(|_|Vec::new()).collect();
        for (&at,s) in &shard.pending.spans{
            let n=s.end-at;
            let index=s.source>>PAGE_SHIFT;
            if index==0{
                let aligned=if cpu.last().is_some_and(|r:&(usize,usize,usize)|r.0+r.2==at){src}else{src.next_multiple_of(4)};
                unsafe{
                    if aligned!=src{std::ptr::write_bytes((mapped+src)as *mut u8,0,aligned-src);}
                    std::ptr::copy_nonoverlapping(shard.pending.bytes[s.source..s.source+n].as_ptr(),(mapped+aligned)as *mut u8,n);
                }
                merge_range(&mut cpu,at,aligned,n);src=aligned+n;
            }else{
                merge_range(&mut page_ranges[index-1],at,s.source&PAGE_MASK,n);
            }
        }
        for (page,ranges) in shard.pages.into_iter().zip(page_ranges){
            // A superseded page has no GPU use and can be recycled now.
            if ranges.is_empty(){page.put();continue;}
            plans.push(UploadPlan::new(&ranges,scatter));pages.push(page);
        }
    }
    plans.insert(0,UploadPlan::new(&cpu,scatter));
    (plans,pages,src)
}

/// Called once for the immutable upload frontier, with a fresh direct list.
/// Exact native copies and scatter writes target disjoint byte ranges.
/// The state transition orders them and returns the backing to COMMON.
unsafe fn record_many(list:&ID3D12GraphicsCommandList,dest:&ID3D12Resource,headers:&ID3D12Resource,groups:&[(&ID3D12Resource,u64,&UploadPlan)],pass:Option<&ScatterPass>,timing:Option<&diag::GpuTimes>)->u64 {
    unsafe{
        let mut has_native=false;let mut has_scatter=false;
        for &(source,base,plan) in groups{
            has_scatter|=!plan.scatter.is_empty();
            for &(dst,src,n) in &plan.native{
                has_native=true;list.CopyBufferRegion(dest,dst as u64,source,base+src as u64,n as u64);
            }
        }
        if let Some(m)=timing{m.mark(list,1);}
        if !has_scatter{if let Some(m)=timing{m.mark(list,2);}return 0;}
        let pass=pass.expect("scatter plan has a pipeline");
        let before=if has_native{D3D12_RESOURCE_STATE_COPY_DEST}else{D3D12_RESOURCE_STATE_COMMON};
        crate::barstat::rb(list,&[crate::host::transition(dest,before,D3D12_RESOURCE_STATE_UNORDERED_ACCESS)]);
        list.SetComputeRootSignature(&pass.root);list.SetPipelineState(&pass.pso);
        list.SetComputeRootShaderResourceView(1,headers.GetGPUVirtualAddress());
        list.SetComputeRootUnorderedAccessView(3,dest.GetGPUVirtualAddress());
        let mut header_at=0usize;let mut dispatches=0;
        for &(source,base,plan) in groups{
            if plan.scatter.is_empty(){continue;}
            list.SetComputeRootShaderResourceView(2,source.GetGPUVirtualAddress()+base);
            let mut offset=0usize;
            while offset<plan.scatter.len(){
                let n=(plan.scatter.len()-offset).min(D3D12_CS_DISPATCH_MAX_THREAD_GROUPS_PER_DIMENSION as usize);
                let constants=[(header_at+offset*16)as u32,n as u32];
                list.SetComputeRoot32BitConstants(0,2,constants.as_ptr().cast(),0);list.Dispatch(n as u32,1,1);
                offset+=n;dispatches+=1;
            }
            header_at+=plan.scatter.len()*16;
        }
        crate::barstat::rb(list,&[crate::host::transition(dest,D3D12_RESOURCE_STATE_UNORDERED_ACCESS,D3D12_RESOURCE_STATE_COMMON)]);
        if let Some(m)=timing{m.mark(list,2);}
        dispatches
    }
}
#[cfg(test)]
unsafe fn record_uploads(list:&ID3D12GraphicsCommandList,dest:&ID3D12Resource,source:&ID3D12Resource,plan:&UploadPlan,pass:Option<&ScatterPass>)->u64{
    unsafe{record_many(list,dest,source,&[(source,0,plan)],pass,None)}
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
        let batch=PackedBatch{shards:vec![pending]};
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
    #[test]
    fn warp_scatter_reads_multiple_immutable_source_pages(){
        let _turn=crate::indirect::tests::warp_turn();
        let device=crate::inplace::tests::warp().expect("WARP device");
        let mut heap:Option<ID3D12Heap>=None;
        let desc=D3D12_HEAP_DESC{SizeInBytes:65536,Properties:D3D12_HEAP_PROPERTIES{Type:D3D12_HEAP_TYPE_DEFAULT,..Default::default()},Alignment:0,Flags:D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS};
        unsafe{device.CreateHeap(&desc,&mut heap)}.unwrap();
        let gpu=crate::heap_twin::place_plain(&device,&heap.unwrap(),0,65536).unwrap();
        let mut rig=crate::inplace::Rig::new(&device).unwrap();
        rig.store(&gpu,0,&[0x40;64]).unwrap();
        let make=|bytes:&[u8]|{
            let r=rig.committed(D3D12_HEAP_TYPE_UPLOAD,256,D3D12_RESOURCE_STATE_GENERIC_READ).unwrap();
            let mut m=std::ptr::null_mut();
            unsafe{r.Map(0,None,Some(&mut m)).unwrap();std::ptr::copy_nonoverlapping(bytes.as_ptr(),m.cast::<u8>(),bytes.len());r.Unmap(0,None);}
            r
        };
        let a=make(&[1;16]);let b=make(&[2;16]);
        let pa=UploadPlan::new(&[(0,0,8),(33,8,3)],true);
        let pb=UploadPlan::new(&[(16,4,8)],true);
        let records:Vec<u8>=pa.scatter.iter().chain(&pb.scatter).flat_map(|r|r.iter().flat_map(|v|v.to_le_bytes())).collect();
        let header=make(&records);
        let pass=make_scatter(&device).expect("compile scatter");
        rig.run(|list|unsafe{assert_eq!(record_many(list,&gpu,&header,&[(&a,0,&pa),(&b,0,&pb)],Some(&pass),None),2);}).unwrap();
        let got=rig.fetch(&gpu,0,64).unwrap();
        let mut expected=[0x40;64];expected[..8].fill(1);expected[16..24].fill(2);expected[33..36].fill(1);
        assert_eq!(got,expected);
    }
    #[test]
    fn bulk_join_rebases_every_record_without_merging_unannounced_gaps(){
        let a=UploadPlan::new(&[(0,0,4),(5,4,3)],true);
        let b=UploadPlan::new(&[(12,4,8),(24,12,1)],true);
        let joined=UploadPlan::join(&[a,b],&[0,256]);
        assert_eq!(joined.scatter,vec![[0,0,4,0],[12,260,8,0]]);
        assert_eq!(joined.native,vec![(5,4,3),(24,268,1)]);
    }
    #[test]fn stripe_masks_include_every_touched_stripe_and_wrap(){
        assert_eq!(stripe_mask(STRIPE-1,2),3);
        assert_eq!(stripe_mask(STRIPE*63+STRIPE-1,2),(1u64<<63)|1);
        assert_eq!(stripe_mask(1,STRIPE*64),u64::MAX);
        assert_eq!(stripe_mask(0,0),0);
    }
    #[test]fn clips_to_registered_graphics_heap(){
        assert_eq!(clip(90,20,(100,200)),Some((100,10)));assert_eq!(clip(190,20,(100,200)),Some((190,10)));
        assert_eq!(clip(90,10,(100,200)),None);assert_eq!(clip(120,0,(100,200)),None);assert_eq!(clip(usize::MAX,2,(100,200)),None);
    }
}
