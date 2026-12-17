//! Exact producer-published dirty slots. Each bit maps to one 32-byte record.
//! Producers publish the note, then the mask bit, then the block summary.
//! Clear the summary and swap mask words before consuming notes; a racing
//! publisher either belongs to this drain or leaves a new pending bit.
use std::sync::atomic::{AtomicU8,AtomicU64,Ordering::{AcqRel,Relaxed,Release}};
pub(crate) const LINE:usize=64;
pub(crate) const SLOTS_PER_GROUP:usize=64;
pub(crate) const SLOTS_PER_BLOCK:usize=2048;
pub(crate) const GROUPS_PER_BLOCK:usize=SLOTS_PER_BLOCK/SLOTS_PER_GROUP;
pub(crate) fn mark_range(marks:&[AtomicU8],bits:&[AtomicU64],first:usize,end:usize){
    if first>=end{return;}
    for group in first/SLOTS_PER_GROUP..=(end-1)/SLOTS_PER_GROUP{
        let base=group*SLOTS_PER_GROUP;
        let lo=first.saturating_sub(base);
        let hi=(end-base).min(SLOTS_PER_GROUP);
        let mask=(u64::MAX<<lo)&(u64::MAX>>(SLOTS_PER_GROUP-hi));
        bits[group].fetch_or(mask,Release);
    }
    for block in first/SLOTS_PER_BLOCK..=(end-1)/SLOTS_PER_BLOCK{
        marks[block*LINE].store(1,Release);
    }
}
#[derive(Default,Debug,PartialEq,Eq)]
pub(crate) struct Drain {pub(crate) blocks:u64,pub(crate) groups:u64,pub(crate) examined:u64}
#[inline]
fn take(mark:&AtomicU8)->bool{mark.load(Relaxed)!=0&&mark.swap(0,AcqRel)!=0}
pub(crate) fn drain(marks:&[AtomicU8],bits:&[AtomicU64],slots:&[AtomicU8],mut accept:impl FnMut(usize,u8))->Drain{
    let mut stats=Drain::default();
    for block in 0..slots.len().div_ceil(SLOTS_PER_BLOCK){
        if !take(&marks[block*LINE]){continue;}
        stats.blocks+=1;
        for group in 0..GROUPS_PER_BLOCK{
            let first=block*SLOTS_PER_BLOCK+group*SLOTS_PER_GROUP;
            if first>=slots.len(){break;}
            let word=&bits[first/SLOTS_PER_GROUP];
            if word.load(Relaxed)==0{continue;}
            let mut mask=word.swap(0,AcqRel);
            if mask==0{continue;}
            stats.groups+=1;
            while mask!=0{
                let bit=mask.trailing_zeros() as usize;
                mask&=mask-1;
                let i=first+bit;
                if i>=slots.len(){continue;}
                stats.examined+=1;
                let value=slots[i].swap(0,AcqRel);
                if value!=0{accept(i,value);}
            }
        }
    }
    stats
}
#[cfg(test)]
mod tests{
    use super::*;
    fn bytes(n:usize)->Vec<AtomicU8>{(0..n).map(|_|AtomicU8::new(0)).collect()}
    fn masks(n:usize)->Vec<AtomicU64>{(0..n.div_ceil(64)).map(|_|AtomicU64::new(0)).collect()}
    fn write(slots:&[AtomicU8],marks:&[AtomicU8],bits:&[AtomicU64],first:usize,end:usize,value:u8){
        for s in &slots[first..end]{s.store(value,Release);}
        mark_range(marks,bits,first,end);
    }
    #[test]fn sparse_groups_full_recovery_and_partial_tail(){
        let slots=bytes(5001);let marks=bytes(4*LINE);let bits=masks(slots.len());
        write(&slots,&marks,&bits,63,65,1);
        write(&slots,&marks,&bits,2047,2049,1);
        write(&slots,&marks,&bits,5000,5001,3);
        let mut got=vec![];
        let s=drain(&marks,&bits,&slots,|i,v|got.push((i,v)));
        assert_eq!(got,vec![(63,1),(64,1),(2047,1),(2048,1),(5000,3)]);
        assert_eq!(s.blocks,3);assert_eq!(s.groups,5);assert_eq!(s.examined,5);
        assert_eq!(drain(&marks,&bits,&slots,|_,_|panic!("duplicate")),Drain::default());
        write(&slots,&marks,&bits,0,5001,1);
        let mut n=0;let s=drain(&marks,&bits,&slots,|_,_|n+=1);
        assert_eq!(n,5001);assert_eq!(s.examined,5001);
    }
    #[test]fn concurrent_producer_and_drain_do_not_lose_notifications(){
        const N:usize=80_000;
        let slots=bytes(N);let marks=bytes(N.div_ceil(SLOTS_PER_BLOCK)*LINE);let bits=masks(slots.len());
        let finished=std::sync::atomic::AtomicBool::new(false);
        let mut seen=vec![false;N];
        std::thread::scope(|scope|{
            scope.spawn(||{
                for i in 0..N{write(&slots,&marks,&bits,i,i+1,1);if i%101==0{std::thread::yield_now();}}
                finished.store(true,Release);
            });
            while !finished.load(std::sync::atomic::Ordering::Acquire){
                drain(&marks,&bits,&slots,|i,v|{assert_eq!(v,1);assert!(!seen[i]);seen[i]=true;});
                std::thread::yield_now();
            }
            drain(&marks,&bits,&slots,|i,v|{assert_eq!(v,1);assert!(!seen[i]);seen[i]=true;});
        });
        assert!(seen.into_iter().all(|v|v));
    }
    #[test]fn latest_note_wins_and_retry_republishes(){
        let slots=bytes(2048);let marks=bytes(LINE);let bits=masks(slots.len());
        write(&slots,&marks,&bits,10,12,1);write(&slots,&marks,&bits,10,11,3);
        let mut got=vec![];
        drain(&marks,&bits,&slots,|i,v|got.push((i,v)));
        assert_eq!(got,[(10,3),(11,1)]);
        write(&slots,&marks,&bits,11,12,1);
        let mut got=vec![];drain(&marks,&bits,&slots,|i,v|got.push((i,v)));
        assert_eq!(got,[(11,1)]);
    }
}
