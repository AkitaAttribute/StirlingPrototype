//! Live exact CPU reconciliation and stable resource grouping.
use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::Hash;

/// Preserve first occurrence order, and every range's order within its
/// resource. A hash-table lookup replaces the prior linear search of
/// all resources already encountered in this landing.
pub(crate) fn group<K: Eq+Hash+Copy,T,V:Clone>(
    items:impl IntoIterator<Item=(K,T,V)>,
    mut append:impl FnMut(&mut V,V),
)->Vec<(T,V)>{
    let mut index=HashMap::new();
    let mut result:Vec<(T,V)>=Vec::new();
    for(k,t,v)in items{
        let i=*index.entry(k).or_insert(result.len());
        if i==result.len(){result.push((t,v));}
        else{append(&mut result[i].1,v);}
    }
    result
}

/// Exactly the original merge contract: GPU wins only on bytes it
/// actually changed relative to its held snapshot. Preserve unrelated
/// CPU bytes. Both mutable slices are owned or protected by caller locks.
pub(crate) fn merge(now:&[u8],held:&mut[u8],title:&mut[u8])->bool{
    let n=now.len().min(held.len()).min(title.len());
    let(now,held,title)=(&now[..n],&mut held[..n],&mut title[..n]);
    #[cfg(target_arch="x86_64")]
    if std::arch::is_x86_feature_detected!("avx2"){
        // SAFETY: runtime ISA check; all accesses stay inside the slices.
        return unsafe{merge_avx2(now,held,title)};
    }
    scalar(now,held,title)
}
fn scalar(now:&[u8],held:&mut[u8],title:&mut[u8])->bool{
    let mut changed=false;
    for ((&n,h),t)in now.iter().zip(held).zip(title){
        if n!=*h{changed|=n!=*t;*h=n;*t=n;}
    }
    changed
}
#[cfg(target_arch="x86_64")]
#[target_feature(enable="avx2")]
unsafe fn merge_avx2(now:&[u8],held:&mut[u8],title:&mut[u8])->bool{
    use std::arch::x86_64::*;
    let(mut i,mut changed)=(0,false);
    while i+32<=now.len(){
        let n=unsafe{_mm256_loadu_si256(now.as_ptr().add(i).cast())};
        let h=unsafe{_mm256_loadu_si256(held.as_ptr().add(i).cast())};
        let same=_mm256_cmpeq_epi8(n,h);
        // Most chunks contain no GPU modifications; do not touch title or held.
        if _mm256_movemask_epi8(same)!=-1{
            let t=unsafe{_mm256_loadu_si256(title.as_ptr().add(i).cast())};
            let merged=_mm256_blendv_epi8(n,t,same);
            changed|=_mm256_movemask_epi8(_mm256_cmpeq_epi8(t,merged))!=-1;
            unsafe{
                _mm256_storeu_si256(title.as_mut_ptr().add(i).cast(),merged);
                _mm256_storeu_si256(held.as_mut_ptr().add(i).cast(),n);
            }
        }
        i+=32;
    }
    changed|scalar(&now[i..],&mut held[i..],&mut title[i..])
}
thread_local!{static WAS:RefCell<Vec<u8>>=const{RefCell::new(Vec::new())};}
/// Reuse a private snapshot allocation on each landing lane. If a callback
/// recurses, fall back to an independent allocation.
pub(crate) fn with_snapshot<T>(title:&mut[u8],f:impl FnOnce(&[u8],&mut[u8])->T)->T{
    WAS.with(|cell|{
        if let Ok(mut was)=cell.try_borrow_mut(){
            was.clear();was.extend_from_slice(title);f(&was,title)
        }else{
            let was=title.to_vec();f(&was,title)
        }
    })
}
#[cfg(test)]
mod tests{
    use super::*;
    fn reference(now:&[u8],held:&mut[u8],title:&mut[u8])->bool{
        let mut differs=0u8;
        for ((n,h),t)in now.iter().zip(held).zip(title){
            let wrote=if *n!=*h{0xffu8}else{0};
            let merged=(*t&!wrote)|(*n&wrote);
            differs|=merged^*t;*t=merged;*h=(*h&!wrote)|(*n&wrote);
        }
        differs!=0
    }
    fn data(n:usize,period:usize)->(Vec<u8>,Vec<u8>,Vec<u8>){
        let mut seed=19u64;
        let mut held=vec![0;n];let mut title=vec![0;n];let mut gpu=vec![0;n];
        for i in 0..n{
            seed=seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            held[i]=(seed>>32)as u8;
            title[i]=if i%7==0{held[i]^0x93}else{held[i]};
            gpu[i]=if i%period==0{held[i]^0x51}else{held[i]};
        }
        (gpu,held,title)
    }
    #[test]fn merge_matches_reference_for_all_alignments_and_densities(){
        for n in [0,1,2,15,31,32,33,63,64,65,4095,4096,65536]{
            for period in [1,2,7,32,257,65537]{
                let(g,h,t)=data(n+3,period);
                for off in 0..=3{
                    let(mut a,mut b,mut c,mut d)=(h.clone(),t.clone(),h.clone(),t.clone());
                    let r=reference(&g[off..off+n],&mut a[off..off+n],&mut b[off..off+n]);
                    let s=merge(&g[off..off+n],&mut c[off..off+n],&mut d[off..off+n]);
                    assert_eq!((r,a,b),(s,c,d));
                }
            }
        }
    }
    #[test]fn independent_cpu_writes_and_multiple_gpu_generations(){
        let mut held=[0;64];let mut title=[3;64];
        let mut gpu=[0;64];gpu[32]=9;
        assert!(merge(&gpu,&mut held,&mut title));
        assert_eq!(title[31],3);assert_eq!(title[32],9);
        title[32]=17;assert!(!merge(&gpu,&mut held,&mut title));
        assert_eq!(title[32],17);
        gpu[32]=2;assert!(merge(&gpu,&mut held,&mut title));assert_eq!(title[32],2);
    }
    #[test]fn snapshots_are_isolated_even_when_nested(){
        let mut a=[1,2,3];
        with_snapshot(&mut a,|old,now|{
            now[0]=8;assert_eq!(old,&[1,2,3]);
            with_snapshot(now,|nested,n|{n[1]=9;assert_eq!(nested,&[8,2,3]);});
            assert_eq!(old,&[1,2,3]);
        });
        assert_eq!(a,[8,9,3]);
    }
    fn inputs(n:usize)->Vec<(usize,usize,Vec<(usize,usize)>)>{
        (0..n).map(|i|{let k=(i*7919)%2048;(k,k,vec![(i*32,i*32+16)])}).collect()
    }
    fn old_group(input:Vec<(usize,usize,Vec<(usize,usize)>)>)->(Vec<(usize,Vec<(usize,usize)>)>,usize){
        let mut out:Vec<(usize,Vec<(usize,usize)>)>=Vec::new();let mut probes=0;
        for(k,t,v)in input{
            match out.iter_mut().find(|(x,_)|{probes+=1;*x==k}){
                Some((_,all))=>all.extend(v),None=>out.push((t,v)),
            }
        }(out,probes)
    }
    #[test]fn workload_grouping_parity_and_work_reduction(){
        let input=inputs(10845);
        let(old,probes)=old_group(input.clone());
        let new=group(input,|a,b|a.extend(b));
        assert_eq!(old,new);
        assert!(probes>1_000_000);
        println!("grouping workload: {probes} reference key comparisons vs 10845 indexed lookups");
    }
    #[test]fn optimized_benchmark_reports_real_times(){
        use std::hint::black_box;use std::time::Instant;
        for period in [2,32,257]{
            let(g,h,t)=data(64<<10,period);
            let(mut a,mut b)=(h.clone(),t.clone());let mut sums=[0u128;2];
            for round in 0..12{
                for order in 0..2{
                    let mode=(round+order)%2;
                    let start=Instant::now();
                    for _ in 0..128{
                        a.copy_from_slice(&h);b.copy_from_slice(&t);
                        if mode==0{black_box(reference(black_box(&g),&mut a,&mut b));}
                        else{black_box(merge(black_box(&g),&mut a,&mut b));}
                        black_box((&a,&b));
                    }
                    sums[mode]+=start.elapsed().as_nanos();
                }
            }
            println!("64KiB merge period={period}: reference={} us new={} us ratio={:.2}",sums[0]/1000,sums[1]/1000,sums[0]as f64/sums[1].max(1)as f64);
        }
        let input=inputs(10845);let mut totals=[0u128;2];
        for round in 0..12{
            for order in 0..2{
                let mode=(round+order)%2;let data=input.clone();let start=Instant::now();
                if mode==0{black_box(old_group(data));}else{black_box(group(data,|a,b|a.extend(b)));}
                totals[mode]+=start.elapsed().as_nanos();
            }
        }
        println!("landing grouping: reference={} us new={} us ratio={:.2}",totals[0]/1000,totals[1]/1000,totals[0]as f64/totals[1].max(1)as f64);
    }
}
