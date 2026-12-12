//! Exact compact dirty-run packet ABI. CPU and GPU agree on an eight-byte
//! record. Single words are inline; longer payloads are contiguous snapshots.
pub(crate) const LIMIT: u64 = 1 << 28;
pub(crate) const HEADER: u64 = 8;
pub(crate) const CHUNK_RANGES:usize=256;
/// Keep enough independent jobs for dynamic load balancing, but amortize
/// the shared atomic claim and per-job tracing on large exact-run batches.
pub(crate) fn task_grain(tasks:usize)->usize {
    (tasks/48).clamp(1,8)
}
#[cfg(test)]
#[test]
fn grouped_work_covers_each_chunk_once() {
    for count in [0usize,1,47,48,95,96,127,384,385,1027] {
        let grain=task_grain(count);
        let mut seen=vec![0u8;count];
        for group in (0..count.div_ceil(grain)).rev() {
            for i in group*grain..((group+1)*grain).min(count) { seen[i]+=1; }
        }
        assert!(seen.iter().all(|&n|n==1));
    }
    assert_eq!(task_grain(47),1);
    assert_eq!(task_grain(1027),8);
}
/// Prefix counts give each independent worker disjoint header and payload
/// intervals without storing a second per-range packet plan.
#[derive(Clone,Copy,Default,Debug,PartialEq,Eq)]
pub(crate) struct Cursor{pub(crate) packets:u32,pub(crate) bytes:u64}
impl Cursor{
    pub(crate) fn add(&mut self,n:usize)->Option<()>{
        let packets=self.packets.checked_add(1)?;
        let bytes=self.bytes.checked_add(payload(n))?;
        self.packets=packets;self.bytes=bytes;Some(())
    }
}
#[derive(Clone,Copy)]
pub(crate) struct Chunk{
    pub(crate) resource:usize,pub(crate) start:usize,pub(crate) end:usize,
    pub(crate) begin:Cursor,pub(crate) finish:Cursor,
}
pub(crate) const PAYLOAD_MASK: u32 = (1 << 26) - 1;
pub(crate) const INLINE: u32 = 1;

pub(crate) fn short(a:usize,n:usize)->bool {
    n!=0 && n<=256 && a.is_multiple_of(4) && n.is_multiple_of(4)
}
pub(crate) fn payload(n:usize)->u64 {
    if n==4 {0} else {n as u64}
}
pub(crate) fn header(a:usize,n:usize,payload_at:u64,word:u32)->Option<[u32;2]> {
    if !short(a,n) || a.checked_add(n)? > u32::MAX as usize { return None; }
    let a=u32::try_from(a).ok()?;
    if n==4 {return Some([a|INLINE,word]);}
    if payload_at%4!=0 || payload_at.checked_add(n as u64)?>LIMIT {return None;}
    let count=(n/4-1) as u32;
    Some([a,((payload_at/4) as u32)|(count<<26)])
}
#[cfg(test)]
mod tests {
    use super::*;
    fn load(bytes:&[u8],at:usize)->u32 {u32::from_le_bytes(bytes[at..at+4].try_into().unwrap())}
    fn emulate(packet:[u32;2],source:&[u8],dest:&mut[u8]) {
        let at=(packet[0]&!3) as usize;
        if packet[0]&INLINE!=0 {dest[at..at+4].copy_from_slice(&packet[1].to_le_bytes());}
        else {
            let from=((packet[1]&PAYLOAD_MASK)*4) as usize;
            let n=((packet[1]>>26)+1) as usize*4;
            dest[at..at+n].copy_from_slice(&source[from..from+n]);
        }
    }
    #[test]
    fn parallel_prefix_packets_match_sequential_encoding() {
        // Mixed short, long, zero and unaligned ranges; one large resource
        // split into many lanes, then encoded in reverse order to model
        // arbitrary independent worker completion.
        let mut ranges=Vec::new();let mut pos=0usize;
        for i in 0..262117usize {
            let n=if i%19==0{0}else if i%17==0{260}else if i%13==0{3}else{4*(1+i%15)};
            ranges.push((pos,n));pos+=(n+7)&!3;
        }
        let data:Vec<u8>=(0..pos).map(|i|(i*71)as u8).collect();
        let mut c=Cursor::default();let mut jobs=Vec::new();
        for (i,part) in ranges.chunks(CHUNK_RANGES).enumerate(){
            let begin=c;
            for &(a,n) in part{if short(a,n){c.add(n).unwrap();}}
            if c.packets!=begin.packets{jobs.push(Chunk{resource:0,start:i*CHUNK_RANGES,end:i*CHUNK_RANGES+part.len(),begin,finish:c});}
        }
        let headers=c.packets as usize*8;
        let mut encoded=vec![0u8;headers+c.bytes as usize];
        let mut expected=vec![0u8;encoded.len()];
        let pack=|out:&mut[u8],ranges:&[(usize,usize)],begin:Cursor,finish:Cursor|{
            let mut packet=begin.packets as usize;let mut dst=headers+begin.bytes as usize;
            for &(a,n) in ranges{
                if !short(a,n){continue;}
                let h=header(a,n,dst as u64,load(&data,a)).unwrap();
                out[packet*8..packet*8+4].copy_from_slice(&h[0].to_le_bytes());
                out[packet*8+4..packet*8+8].copy_from_slice(&h[1].to_le_bytes());
                if n!=4{out[dst..dst+n].copy_from_slice(&data[a..a+n]);dst+=n;}
                packet+=1;
            }
            assert_eq!(packet,finish.packets as usize);
            assert_eq!(dst,headers+finish.bytes as usize);
        };
        pack(&mut expected,&ranges,Cursor::default(),c);
        for j in jobs.iter().rev(){pack(&mut encoded,&ranges[j.start..j.end],j.begin,j.finish);}
        assert_eq!(encoded,expected);
        println!("parallel compact prefix: {} disjoint chunks, {} packets",jobs.len(),c.packets);
    }
    #[test]
    fn exact_packet_boundaries() {
        for n in (4..=256).step_by(4) {
            let src:Vec<u8>=(0..1024).map(|i|(i*71) as u8).collect();
            let mut dest=vec![0xA5;1024];
            let h=header(32,n,512,load(&src,512)).unwrap();
            emulate(h,&src,&mut dest);
            assert_eq!(&dest[32..32+n],&src[512..512+n]);
            assert!(dest[..32].iter().chain(&dest[32+n..]).all(|&b|b==0xA5));
            assert!(HEADER+payload(n)<=2*n as u64);
        }
        assert!(header(1,4,0,0).is_none());
        assert!(header(0,5,0,0).is_none());
        assert!(header(0,260,0,0).is_none());
        assert!(header(0,8,LIMIT-4,0).is_none());
        assert!(header(0,256,LIMIT-256,0).is_some());
        assert!(header(u32::MAX as usize-3,4,0,0).is_none());
    }
    #[test]
    fn exact_run_packing_benchmark() {
        use std::hint::black_box;
        use std::time::Instant;
        // Mean length approximately 32 bytes; count and volume approximate
        // the reported gameplay window, but address distribution is synthetic.
        let mut ranges=Vec::with_capacity(262117);
        let mut at=0usize;
        for i in 0..262117usize {
            let n=4*(1+i%15);
            ranges.push((at,n));at+=n+4;
        }
        let src:Vec<u8>=(0..at).map(|i|(i*71) as u8).collect();
        let old_size=ranges.iter().map(|&(_,n)|n*2).sum::<usize>();
        let new_size=ranges.len()*8+ranges.iter().map(|&(_,n)|payload(n) as usize).sum::<usize>();
        let mut old=vec![0u8;old_size];
        let mut new=vec![0u8;new_size];
        let mut old_times=Vec::new();
        let mut new_times=Vec::new();
        let legacy=|out:&mut[u8]|{
            let mut pos=0;
            for &(a,n) in &ranges {
                for i in (a..a+n).step_by(4) {
                    out[pos..pos+4].copy_from_slice(&(i as u32).to_le_bytes());
                    out[pos+4..pos+8].copy_from_slice(&src[i..i+4]);pos+=8;
                }
            }
            assert_eq!(pos,out.len());
        };
        let pack=|out:&mut[u8]|{
            let mut pos=ranges.len()*8;
            for (i,&(a,n)) in ranges.iter().enumerate() {
                let word=if n==4 {load(&src,a)}else{0};
                let h=header(a,n,pos as u64,word).unwrap();
                out[i*8..i*8+4].copy_from_slice(&h[0].to_le_bytes());
                out[i*8+4..i*8+8].copy_from_slice(&h[1].to_le_bytes());
                if n!=4 {out[pos..pos+n].copy_from_slice(&src[a..a+n]);pos+=n;}
            }
            assert_eq!(pos,out.len());
        };
        // Alternate order; keep each output observable. The test prints
        // timing rather than making flaky shared-runner wall-clock assertions.
        for i in 0..9 {
            let mut a=||{let t=Instant::now();legacy(black_box(&mut old));black_box(&old);old_times.push(t.elapsed());};
            let mut b=||{let t=Instant::now();pack(black_box(&mut new));black_box(&new);new_times.push(t.elapsed());};
            if i%2==0 {a();b();}else{b();a();}
        }
        let mut reference=vec![0xA5;at];
        let mut actual=reference.clone();
        for p in old.chunks_exact(8) {
            let a=load(p,0) as usize;
            reference[a..a+4].copy_from_slice(&p[4..8]);
        }
        for i in 0..ranges.len(){emulate([load(&new,i*8),load(&new,i*8+4)],&new,&mut actual);}
        assert_eq!(reference,actual);
        old_times.sort_unstable();new_times.sort_unstable();
        println!("packing: legacy {} bytes, compact {} bytes; median legacy {:.3} ms, compact {:.3} ms",
            old_size,new_size,old_times[4].as_secs_f64()*1000.0,new_times[4].as_secs_f64()*1000.0);
        assert!(new_size<old_size);
    }
    #[test]
    fn observed_count_mixed_exact_runs() {
        let mut seed=71u64;
        let mut src=vec![0u8;64<<20];
        let mut dst=vec![0xA5;64<<20];
        let mut expected=dst.clone();
        let mut cursor=0usize;
        let mut bytes=0u64;
        let mut records=0u64;
        let mut old_words=0u64;
        for i in 0..262117usize {
            seed=seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let n=4*(1+(seed>>32) as usize%48);
            let a=cursor;
            cursor+=n+4;
            for (j,b) in src[a..a+n].iter_mut().enumerate(){*b=(j^i) as u8;}
            let h=header(a,n,a as u64,load(&src,a)).unwrap();
            emulate(h,&src,&mut dst);
            expected[a..a+n].copy_from_slice(&src[a..a+n]);
            bytes+=HEADER+payload(n);
            records+=1;old_words+=(n/4) as u64;
        }
        assert_eq!(dst,expected);
        assert!(bytes<=old_words*8);
        assert_eq!(records,262117);
        println!("compact packets={records}, legacy word pairs={old_words}, compact bytes={bytes}, legacy bytes={}",old_words*8);
    }
}
