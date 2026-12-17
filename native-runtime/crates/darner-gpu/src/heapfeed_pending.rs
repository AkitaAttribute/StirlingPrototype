//! Ordered immutable producer snapshots. Last announcement wins at each byte.
//! The upload list contains disjoint destinations, never reads guest memory.
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Span { pub end: usize, pub source: usize }
#[derive(Default)]
pub(crate) struct Pending {
    pub bytes: Vec<u8>,
    pub spans: BTreeMap<usize, Span>,
}
impl Pending {
    pub fn insert(&mut self, at:usize, data:&[u8]) {
        if data.is_empty() {return;}
        let end=at.checked_add(data.len()).expect("producer range overflow");
        let source=self.bytes.len();
        self.bytes.extend_from_slice(data);
        self.replace(at,end,source);
    }
    pub fn replace(&mut self, at:usize,end:usize,source:usize) {
        assert!(at<end && source.checked_add(end-at).is_some_and(|e|e<=self.bytes.len()));
        self.replace_external(at,end,source);
    }
    /// The source belongs to the caller's immutable mapped arena.
    pub fn replace_external(&mut self, at:usize,end:usize,source:usize) {
        assert!(at<end && source.checked_add(end-at).is_some());
        let previous=self.spans.range(..=at).next_back().and_then(|(&a,&s)|(s.end>at).then_some((a,s)));
        if let Some((a,s))=previous {
            self.spans.remove(&a);
            if a<at {self.spans.insert(a,Span{end:at,source:s.source});}
            if s.end>end {self.spans.insert(end,Span{end:s.end,source:s.source+end-a});}
        }
        while let Some((&a,&s))=self.spans.range(at..end).next() {
            self.spans.remove(&a);
            if s.end>end {self.spans.insert(end,Span{end:s.end,source:s.source+end-a});break;}
        }
        self.spans.insert(at,Span{end,source});
    }
    pub fn len(&self)->usize {self.spans.iter().map(|(&a,s)|s.end-a).sum()}
    pub fn is_empty(&self)->bool {self.spans.is_empty()}
    /// Pack exact bytes; adjacent destinations become a single GPU copy.
    pub fn pack(&self,mut put:impl FnMut(usize,&[u8]))->Vec<(usize,usize,usize)> {
        let mut copies:Vec<(usize,usize,usize)>=Vec::new();
        let mut src=0;
        for (&at,s) in &self.spans {
            let n=s.end-at;
            put(src,&self.bytes[s.source..s.source+n]);
            if let Some(last)=copies.last_mut().filter(|last|last.0+last.2==at) {
                last.2+=n;
            } else {copies.push((at,src,n));}
            src+=n;
        }
        copies
    }
    pub fn compact(&mut self) {
        let mut bytes=Vec::with_capacity(self.len());
        for (&at,s) in &mut self.spans {
            let n=s.end-at; let source=bytes.len();
            bytes.extend_from_slice(&self.bytes[s.source..s.source+n]);s.source=source;
        }
        self.bytes=bytes;
    }
}
/// Exclude GPU-only bytes, even in a write crossing the boundary.
pub(crate) fn outside(start:usize,end:usize,skip:&[(usize,usize)])->Vec<(usize,usize)> {
    let mut at=start;let mut out=Vec::new();
    for &(a,b) in skip {
        if b<=at {continue;}
        if a>=end {break;}
        if at<a {out.push((at,a));}
        at=at.max(b).min(end);
    }
    if at<end {out.push((at,end));}out
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn last_writer_wins_and_no_gap_is_bridged() {
        let mut p=Pending::default();p.insert(2,&[1;8]);p.insert(4,&[2;3]);p.insert(8,&[3;5]);p.insert(16,&[4;2]);
        let mut packed=vec![0;p.len()];let copies=p.pack(|a,b|packed[a..a+b.len()].copy_from_slice(b));
        assert_eq!(copies,vec![(2,0,11),(16,11,2)]);
        assert_eq!(packed,vec![1,1,2,2,2,1,3,3,3,3,3,4,4]);
        p.compact();let mut again=vec![0;p.len()];assert_eq!(p.pack(|a,b|again[a..a+b.len()].copy_from_slice(b)),copies);assert_eq!(again,packed);
    }
    #[test] fn cuts_do_not_observe_later_writes() {
        let mut p=Pending::default();p.insert(0,&[1,2,3]);
        let cut=std::mem::take(&mut p);p.insert(1,&[9]);
        let mut bytes=vec![0;3];cut.pack(|a,b|bytes[a..a+b.len()].copy_from_slice(b));assert_eq!(bytes,[1,2,3]);
    }
    #[test] fn exclusion_never_overwrites_gpu_ranges() {
        assert_eq!(outside(10,100,&[(0,12),(20,30),(40,50),(45,55),(90,110)]),vec![(12,20),(30,40),(55,90)]);
    }
    #[test] fn randomized_overlap_matches_byte_oracle() {
        let mut seed=23u64;let mut p=Pending::default();let mut expected=[None;1024];
        for i in 0..4000 {
            seed=seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let at=(seed>>32) as usize%1024;let n=(1+(seed as usize%93)).min(1024-at);
            let v=(i%251) as u8;let data=vec![v;n];p.insert(at,&data);
            expected[at..at+n].fill(Some(v));if i%51==0{p.compact();}
        }
        let mut packed=vec![0;p.len()];let copies=p.pack(|a,b|packed[a..a+b.len()].copy_from_slice(b));let mut got=[None;1024];
        for (at,src,n) in copies{for i in 0..n{assert!(got[at+i].is_none());got[at+i]=Some(packed[src+i]);}}
        assert_eq!(got,expected);
    }
}

 
/// A submission frontier owns all shards without copying their snapshots.
#[derive(Default)]
pub(crate) struct Batch { pub shards: Vec<Pending> }
impl Batch {
    pub fn is_empty(&self)->bool { self.shards.iter().all(Pending::is_empty) }
    pub fn len(&self)->usize { self.shards.iter().map(Pending::len).sum() }
    pub fn spans(&self)->usize { self.shards.iter().map(|p|p.spans.len()).sum() }
    pub fn capacity(&self,headers:usize)->usize {
        self.len().checked_add(headers).and_then(|n|n.checked_add(self.spans().checked_mul(3)?)).expect("heap upload size overflow")
    }
    /// Each run starts on a word boundary in staging, including after an
    /// unaligned copy. Adjacent destinations remain a single run.
    pub fn pack(&self,headers:usize,mut put:impl FnMut(usize,&[u8]))->Vec<(usize,usize,usize)> {
        assert!(headers.is_multiple_of(4));
        let mut copies:Vec<(usize,usize,usize)>=Vec::new();
        let mut src=headers;
        for shard in &self.shards {
            for (&at,s) in &shard.spans {
                let n=s.end-at;
                if let Some(last)=copies.last_mut().filter(|last|last.0+last.2==at) {
                    last.2+=n;
                } else {
                    let aligned=src.next_multiple_of(4);
                    if aligned!=src{put(src,&[0u8;3][..aligned-src]);}
                    src=aligned;
                    copies.push((at,src,n));
                }
                put(src,&shard.bytes[s.source..s.source+n]);
                src+=n;
            }
        }
        copies
    }
}
/// A bounded wave of root-addressed byte-buffer stores. Preserve unaligned
/// bytes with native copies, never read or extend into unannounced gaps.
pub(crate) fn scatterable(at:usize,src:usize,n:usize)->bool {
    n>=4 && n<=64*1024 && (at|src|n)&3==0 &&
        at.checked_add(n).is_some_and(|v|v<=u32::MAX as usize) &&
        src.checked_add(n).is_some_and(|v|v<=u32::MAX as usize)
}
#[cfg(test)]
#[test]
fn sharded_batch_packs_exact_aligned_sources_and_gaps() {
    let mut a=Pending::default(); a.insert(1,&[9;3]); a.insert(8,&[2;4]); a.insert(12,&[3;4]);
    let mut b=Pending::default(); b.insert(20,&[7;4]); b.insert(26,&[8;1]);
    let batch=Batch{shards:vec![a,b]};
    let header=batch.spans()*16;
    let mut packed=vec![0;batch.capacity(header)];
    let copies=batch.pack(header,|at,b|packed[at..at+b.len()].copy_from_slice(b));
    assert_eq!(copies,vec![(1,80,3),(8,84,8),(20,92,4),(26,96,1)]);
    let mut out=[0x55;32];
    for (a,s,n) in copies {out[a..a+n].copy_from_slice(&packed[s..s+n]);}
    assert_eq!(&out[1..4],&[9;3]);assert_eq!(&out[4..8],&[0x55;4]);
    assert_eq!(&out[8..16],&[2,2,2,2,3,3,3,3]);
    assert_eq!(&out[16..20],&[0x55;4]);assert_eq!(&out[20..24],&[7;4]);
    assert_eq!(out[25],0x55);assert_eq!(out[26],8);
    assert!(scatterable(8,84,8));assert!(!scatterable(1,80,3));assert!(!scatterable(0,4,65540));
}
