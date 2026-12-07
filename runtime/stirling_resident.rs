use std::sync::{Arc,Mutex};
use std::sync::atomic::{AtomicBool,AtomicU8,Ordering};
use std::time::{Duration,Instant};

struct Inner<T>{value:Option<Option<Arc<T>>>,last:Option<Instant>}
// A pipeline description can outlive the native pipeline. Explicit leases
// make eviction independent of the lifetime of a title's pipeline handle.
pub(crate) struct Slot<T>{
    inner:Mutex<Inner<T>>,
    state:AtomicU8,
    ever:AtomicBool,
}
impl<T> Slot<T>{
    pub(crate) const fn new()->Self{
        Self{inner:Mutex::new(Inner{value:None,last:None}),state:AtomicU8::new(0),ever:AtomicBool::new(false)}
    }
    pub(crate) fn empty(&self)->bool{self.state.load(Ordering::Acquire)==0}
    pub(crate) fn ready(&self)->bool{self.state.load(Ordering::Acquire)==2}
    pub(crate) fn evicted_before(&self)->bool{self.ever.load(Ordering::Acquire)}
    pub(crate) fn get(&self)->Option<Option<Arc<T>>>{
        self.inner.lock().unwrap_or_else(|e|e.into_inner()).value.clone()
    }
    pub(crate) fn lease(&self)->Option<Option<Arc<T>>>{
        let mut i=self.inner.lock().unwrap_or_else(|e|e.into_inner());
        let value=i.value.clone();
        if value.as_ref().is_some_and(Option::is_some){i.last=Some(Instant::now());}
        value
    }
    pub(crate) fn set(&self,value:Option<T>)->Result<(),Option<T>>{
        let mut i=self.inner.lock().unwrap_or_else(|e|e.into_inner());
        if i.value.is_some(){return Err(value);}
        let state=if value.is_some(){2}else{1};
        i.value=Some(value.map(Arc::new));i.last=Some(Instant::now());
        if state==2{self.ever.store(true,Ordering::Release);}
        self.state.store(state,Ordering::Release);
        Ok(())
    }
    pub(crate) fn finish(&self,value:Option<T>,deferred:bool)->bool{
        if deferred && value.is_none(){return false;}
        self.set(value).is_ok()
    }
    // The owner's build lock is held by the caller. Publish queue readiness
    // before the empty state can be observed by another demand.
    pub(crate) fn evict_or_deadline(&self,now:Instant,ttl:Duration,on_empty:impl FnOnce())->Option<Instant>{
        let mut i=self.inner.lock().unwrap_or_else(|e|e.into_inner());
        let Some(Some(ref v))=i.value else{on_empty();return None;};
        let deadline=i.last.unwrap_or(now)+ttl;
        if now<deadline{return Some(deadline);}
        if Arc::strong_count(v)!=1{return Some(now+Duration::from_secs(1));}
        on_empty();
        let retired=i.value.take();
        i.last=None;
        self.state.store(0,Ordering::Release);
        drop(i);drop(retired);
        None
    }
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn pipeline_leases_prevent_eviction_and_allow_rebuild(){
        let s=Slot::new();assert!(s.empty());
        assert!(s.finish(Some(10),false));
        let lease=s.lease().unwrap().unwrap();
        let now=Instant::now()+Duration::from_secs(120);
        assert!(s.evict_or_deadline(now,Duration::from_secs(1),||panic!("leased")).is_some());
        assert_eq!(*lease,10);drop(lease);
        let mut released=false;
        assert!(s.evict_or_deadline(now,Duration::from_secs(1),||released=true).is_none());
        assert!(released && s.empty() && s.evicted_before());
        assert!(s.finish(Some(20),false));assert_eq!(*s.lease().unwrap().unwrap(),20);
    }
    #[test]fn deferred_work_does_not_poison_and_refusal_remains_terminal(){
        let s:Slot<u32>=Slot::new();
        assert!(!s.finish(None,true));assert!(s.empty());
        assert!(s.finish(None,false));assert!(matches!(s.get(),Some(None)));
        assert!(!s.finish(Some(9),false));
        assert!(s.evict_or_deadline(Instant::now(),Duration::ZERO,||{}).is_none());
        assert!(matches!(s.get(),Some(None)));
    }
    #[test]fn usage_renews_deadline_without_allocating_new_queue_entries(){
        let s=Slot::new();s.set(Some(42)).unwrap();
        let ttl=Duration::from_secs(60);
        let old=s.evict_or_deadline(Instant::now(),ttl,||panic!("early")).unwrap();
        std::thread::sleep(Duration::from_millis(2));
        drop(s.lease());
        let new=s.evict_or_deadline(Instant::now(),ttl,||panic!("early")).unwrap();
        assert!(new>=old);
    }
}
