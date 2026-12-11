//! Recording-lifetime guest root argument journal. Host descriptors and
//! backing memory are NOT cached here: every draw still resolves them.
const LIMIT:usize=64;
#[derive(Default)]
struct Slot{
    epoch:u64,
    kind:u8,
    address:u64,
    known:u64,
    words:Vec<u32>,
}
pub(crate) struct Journal{epoch:u64,stages:[Vec<Slot>;2]}
impl Default for Journal{
    fn default()->Self{Self{epoch:1,stages:Default::default()}}
}
impl Journal{
    pub(crate) fn invalidate(&mut self){
        self.epoch=self.epoch.wrapping_add(1);
        if self.epoch==0{self.stages=Default::default();self.epoch=1;}
    }
    fn slot(&mut self,stage:usize,id:u32,kind:u8)->Option<&mut Slot>{
        if id as usize>=LIMIT{return None;}
        let slots=&mut self.stages[stage];
        if slots.len()<=id as usize{slots.resize_with(id as usize+1,Slot::default);}
        let s=&mut slots[id as usize];
        if s.epoch!=self.epoch||s.kind!=kind{
            s.epoch=self.epoch;s.kind=kind;s.known=0;
        }
        Some(s)
    }
    pub(crate) fn address(&mut self,stage:usize,id:u32,kind:u8,value:u64)->bool{
        let epoch=self.epoch;
        let Some(s)=self.slot(stage,id,kind)else{return false;};
        let same=s.epoch==epoch&&s.known==1&&s.address==value;
        s.address=value;s.known=1;same
    }
    pub(crate) fn constants(&mut self,stage:usize,id:u32,offset:u32,values:impl ExactSizeIterator<Item=u32>)->bool{
        let Some(s)=self.slot(stage,id,3)else{return false;};
        let n=values.len();let from=offset as usize;
        let Some(end)=from.checked_add(n)else{s.known=0;return false;};
        // An empty write can extend the title's constant vector or change
        // its kind. Oversized writes must never leave stale known values.
        if n==0||end>LIMIT{s.known=0;return false;}
        if s.words.len()<end{s.words.resize(end,0);}
        let mut same=true;
        for(i,value)in values.enumerate(){
            let i=from+i;let bit=1u64<<i;
            same&=s.known&bit!=0&&s.words[i]==value;
            s.words[i]=value;s.known|=bit;
        }
        same
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn stage_kind_and_recording_boundaries(){
        let mut j=Journal::default();
        assert!(!j.address(0,1,1,0));assert!(j.address(0,1,1,0));
        assert!(!j.address(1,1,1,0));assert!(!j.address(0,1,2,0));
        assert!(!j.address(0,1,1,0));
        j.invalidate();assert!(!j.address(0,1,1,0));
        assert!(!j.address(0,64,1,0));assert!(!j.address(0,64,1,0));
    }
    #[test]fn overlapping_constant_writes_and_unknown_ranges(){
        let mut j=Journal::default();
        assert!(!j.constants(0,0,2,[1,2,3].into_iter()));
        assert!(j.constants(0,0,3,[2,3].into_iter()));
        assert!(!j.constants(0,0,3,[9].into_iter()));
        assert!(!j.constants(0,0,2,[1,2,3].into_iter()));
        assert!(j.constants(0,0,2,[1,2,3].into_iter()));
        assert!(!j.constants(0,0,63,[4,5].into_iter()));
        assert!(!j.constants(0,0,2,[1,2,3].into_iter()));
        assert!(!j.constants(0,0,0,[].into_iter()));
        assert!(!j.constants(0,0,2,[1,2,3].into_iter()));
        assert!(!j.address(0,0,1,9));
        assert!(!j.constants(0,0,2,[1,2,3].into_iter()));
        j.invalidate();assert!(!j.constants(0,0,2,[1,2,3].into_iter()));
    }
    #[derive(Clone,Debug,PartialEq,Eq)]
    enum Root{Empty,Address(u8,u64),Constants(Vec<u32>)}
    #[test]fn randomized_command_stream_matches_unfiltered_root_state(){
        let mut j=Journal::default();
        let mut expected=vec![vec![Root::Empty;80];2];
        let mut actual=expected.clone();let mut seed=71u64;let mut eliminated=0;
        for i in 0..200_000usize{
            seed=seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let stage=(seed>>61)as usize%2;let slot=(seed>>32)as usize%80;
            if i%107==0{j.invalidate();if i%214==0{expected=vec![vec![Root::Empty;80];2];actual=expected.clone();}continue;}
            if i%3==0{
                let kind=(i%2+1)as u8;let value=(seed>>60)&3;
                expected[stage][slot]=Root::Address(kind,value);
                if j.address(stage,slot as u32,kind,value){eliminated+=1;}
                else{actual[stage][slot]=Root::Address(kind,value);}
            }else{
                let offset=(seed>>40)as usize%70;let count=i%6;
                let vals:Vec<u32>=(0..count).map(|n|((seed>>60)as u32+n as u32)%3).collect();
                let apply=|r:&mut Root|{
                    if !matches!(r,Root::Constants(_)){*r=Root::Constants(Vec::new());}
                    let Root::Constants(c)=r else{unreachable!()};
                    let end=offset+count;if c.len()<end{c.resize(end,0);}
                    c[offset..end].copy_from_slice(&vals);
                };
                apply(&mut expected[stage][slot]);
                if j.constants(stage,slot as u32,offset as u32,vals.iter().copied()){eliminated+=1;}
                else{apply(&mut actual[stage][slot]);}
            }
            assert_eq!(actual[stage][slot],expected[stage][slot]);
        }
        assert!(eliminated>0);
        assert_eq!(actual,expected);
    }
    #[test]fn repeated_draw_sequence_eliminates_only_unchanged_assignments(){
        let mut j=Journal::default();let mut emitted=0;
        for draw in 0..8000u64{
            for slot in 0..8{emitted+=usize::from(!j.address(1,slot,1,slot as u64*128));}
            emitted+=usize::from(!j.constants(1,9,0,[7,8,9,10].into_iter()));
            emitted+=usize::from(!j.address(1,10,2,draw*256));
        }
        assert_eq!(emitted,8009);
        println!("synthetic repeated-binding stream: 80000 setters -> {emitted}; 8000 draws preserved");
    }
}
