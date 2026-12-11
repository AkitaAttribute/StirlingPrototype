//! Descriptor lifetime is tied to the actual native GPU fence, not to
//! CPU-side memory reconciliation. No guest fences or memory are advanced.
use super::*;
use crate::stirling_descriptors::FenceRetire;
type Range=(usize,u64,u32,u32);
struct State{queue:FenceRetire<Vec<Range>>,generation:u64,releasing:bool}
static STATE:Mutex<State>=Mutex::new(State{queue:FenceRetire::new(),generation:0,releasing:false});
static MOVED:std::sync::Condvar=std::sync::Condvar::new();
static RUNNING:OnceLock<bool>=OnceLock::new();
static RELEASED:AtomicU64=AtomicU64::new(0);

pub(super) fn enabled()->bool{
    if !relay(){return false;}
    *RUNNING.get_or_init(||{
        match std::thread::Builder::new().name("stirling-descriptor-retire".into()).spawn(worker){
            Ok(_)=>true,
            Err(e)=>{tracing::warn!(error=%e,"native descriptor retirement unavailable");false}
        }
    })
}
pub(super) fn enqueue(fence:u64,ranges:Vec<Range>){
    if ranges.is_empty(){return;}
    let mut s=STATE.lock().unwrap_or_else(|e|e.into_inner());
    s.queue.push(fence,ranges);
    drop(s);MOVED.notify_all();
}
fn worker(){
    let Some(host)=host() else {fail(format_args!("descriptor retirement has no host device"));};
    let Ok(event)=(unsafe{CreateEventW(None,false,false,None)}) else {fail(format_args!("descriptor retirement has no native fence event"));};
    loop{
        let target={
            let mut s=STATE.lock().unwrap_or_else(|e|e.into_inner());
            loop{
                if let Some(f)=s.queue.first(){break f;}
                s=MOVED.wait(s).unwrap_or_else(|e|e.into_inner());
            }
        };
        unsafe{wait_host_fence(&host.fence,target,event,"descriptor retirement");}
        let completed=unsafe{host.fence.GetCompletedValue()};
        if completed==u64::MAX{fail(format_args!("device removed during descriptor retirement"));}
        let ranges={
            let mut s=STATE.lock().unwrap_or_else(|e|e.into_inner());
            let ranges=s.queue.completed(completed);
            s.releasing=!ranges.is_empty();
            ranges
        };
        let mut count=0u64;
        let mut batch=Vec::new();
        for mut r in ranges{count+=r.iter().map(|r|u64::from(r.3)).sum::<u64>();batch.append(&mut r);}
        batch.retain(|&(heap,id,first,n)|{
            if n==0{crate::draw::stirling_release_shared(heap,id,first);false}else{true}
        });
        crate::descriptor::release_dynamic_batch(&batch,true);
        let mut s=STATE.lock().unwrap_or_else(|e|e.into_inner());
        s.releasing=false;s.generation=s.generation.wrapping_add(1);
        drop(s);MOVED.notify_all();
        if count!=0{
            let prior=RELEASED.fetch_add(count,Ordering::Relaxed);
            let total=prior+count;
            if prior==0||prior.ilog2()!=total.ilog2(){
                tracing::info!(target:"stirling::descriptor_retire",total,completed,"native fence released descriptor slots before CPU landing");
            }
        }
    }
}
/// Allocation pressure waits only for an already-published native lease.
/// No pending lease means waiting for a GPU fence cannot recover slots.
pub(super) fn relieve(){
    let _=wait_pending();
}
/// True when there was an already submitted lease (possibly being released).
/// No queue work means another retry cannot help, so do not spin.
pub(super) fn wait_pending()->bool{
    if !enabled(){settle_for_fence();return false;}
    let s=STATE.lock().unwrap_or_else(|e|e.into_inner());
    if s.queue.first().is_none()&&!s.releasing{return false;}
    let generation=s.generation;
    let _guard=MOVED.wait_timeout_while(s,std::time::Duration::from_millis(8),|s|s.generation==generation&&(s.queue.first().is_some()||s.releasing)).unwrap_or_else(|e|e.into_inner());
    true
}
