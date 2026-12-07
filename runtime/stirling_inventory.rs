//! Merge the old pipeline recipe inventory into the executable-local cache.
use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
const SHADERS:&str="known-shaders.bin";
const PIPELINES:&str="known-pipelines.bin";
const MARK:&str="stirling-imported-appdata-v1";
fn read_record(r:&mut impl Read, b:&mut [u8])->io::Result<bool>{
    match r.read_exact(b){Ok(())=>Ok(true),Err(e) if e.kind()==io::ErrorKind::UnexpectedEof=>Ok(false),Err(e)=>Err(e)}
}
fn merge_one(local:&Path,old:&Path,name:&str,shader:bool)->io::Result<usize>{
    let dest=local.join(name);let source=old.join(name);
    let tmp=local.join(format!("{name}.import-{}.tmp",std::process::id()));
    let result=(||{
        let mut seen=HashSet::<Vec<u8>>::new();
        let mut output=BufWriter::new(OpenOptions::new().write(true).create_new(true).open(&tmp)?);
        let mut imported=0;
        for (path,legacy) in [(&dest,false),(&source,true)]{
            let file=match File::open(path){Ok(f)=>f,Err(e) if e.kind()==io::ErrorKind::NotFound=>continue,Err(e)=>return Err(e)};
            let mut reader=BufReader::new(file);
            let mut head=vec![0u8;if shader{37}else{4}];let mut body=Vec::new();
            while read_record(&mut reader,&mut head)?{
                let size=u32::from_le_bytes(head[head.len()-4..].try_into().unwrap()) as usize;
                if size>64<<20 || (!shader && size<18){return Err(io::Error::new(io::ErrorKind::InvalidData,"invalid inventory record"))}
                body.resize(size,0);
                if !read_record(&mut reader,&mut body)?{break}
                let key=if shader{&head[1..33]}else{&body[..16]};
                if seen.insert(key.to_vec()){
                    output.write_all(&head)?;output.write_all(&body)?;
                    if legacy{imported+=1;}
                }
            }
        }
        output.flush()?;output.get_ref().sync_all()?;drop(output);
        fs::rename(&tmp,&dest)?;
        Ok(imported)
    })();
    if result.is_err(){let _=fs::remove_file(&tmp);}
    result
}
pub(crate) fn import(local:&Path,old:&Path)->io::Result<Option<(usize,usize)>>{
    if local==old || local.join(MARK).exists() || !old.join(SHADERS).is_file() || !old.join(PIPELINES).is_file(){return Ok(None)}
    fs::create_dir_all(local)?;
    let mut options=OpenOptions::new();options.write(true).create(true).truncate(false);
    #[cfg(windows)]{use std::os::windows::fs::OpenOptionsExt;options.share_mode(0);}
    let _lock=options.open(local.join("stirling-inventory-import.lock"))?;
    if local.join(MARK).exists(){return Ok(None)}
    // Shader records are published before the pipelines that reference them.
    let shaders=merge_one(local,old,SHADERS,true)?;
    let pipelines=merge_one(local,old,PIPELINES,false)?;
    File::create(local.join(MARK))?.sync_all()?;
    Ok(Some((shaders,pipelines)))
}
pub(crate) fn migrate(cache:&Path){
    let Some(appdata)=std::env::var_os("LOCALAPPDATA") else{return};
    let old=PathBuf::from(appdata).join("StirlingPrototype").join("cache").join("pipelines");
    match import(&cache.join("pipelines"),&old){
        Ok(Some((s,p)))=>println!("Stirling imported legacy inventory: {s} shaders, {p} pipelines"),
        Ok(None)=>(),Err(e)=>eprintln!("Stirling inventory import deferred: {e}")
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    fn shader(id:u8)->Vec<u8>{let mut v=vec![0];v.extend([id;32]);v.extend(1u32.to_le_bytes());v.push(id);v}
    fn pipeline(id:u8)->Vec<u8>{let mut v=18u32.to_le_bytes().to_vec();v.extend([id;16]);v.extend([0,0]);v}
    #[test]
    fn merge_preserves_both_inventories(){
        let root=std::env::temp_dir().join(format!("stirling-import-{}",std::process::id()));
        let old=root.join("old");let local=root.join("local");
        let _=fs::remove_dir_all(&root);fs::create_dir_all(&old).unwrap();fs::create_dir_all(&local).unwrap();
        for (name,make) in [(SHADERS,shader as fn(u8)->Vec<u8>),(PIPELINES,pipeline as fn(u8)->Vec<u8>)]{
            fs::write(old.join(name),[make(1),make(2)].concat()).unwrap();
            fs::write(local.join(name),[make(2),make(3)].concat()).unwrap();
        }
        assert_eq!(import(&local,&old).unwrap(),Some((1,1)));
        assert_eq!(fs::read(local.join(PIPELINES)).unwrap(),[pipeline(2),pipeline(3),pipeline(1)].concat());
        assert_eq!(fs::read(old.join(PIPELINES)).unwrap(),[pipeline(1),pipeline(2)].concat());
        assert_eq!(import(&local,&old).unwrap(),None);
        fs::remove_dir_all(root).unwrap();
    }
}
