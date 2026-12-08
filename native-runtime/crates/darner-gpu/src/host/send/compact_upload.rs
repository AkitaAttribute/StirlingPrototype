//! Exact compact dirty-run packet ABI. CPU and GPU agree on an eight-byte
//! record. Single words are inline; longer payloads are contiguous snapshots.
pub(crate) const LIMIT: u64 = 1 << 28;
pub(crate) const HEADER: u64 = 8;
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
