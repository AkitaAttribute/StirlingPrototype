//! Bound the whole runtime process tree before workers are created.
use windows_sys::Win32::Foundation::CloseHandle;
use windows_sys::Win32::System::JobObjects::{CreateJobObjectW, OpenJobObjectW, AssignProcessToJobObject, IsProcessInJob, SetInformationJobObject};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessAffinityMask, SetProcessAffinityMask, SetPriorityClass, NORMAL_PRIORITY_CLASS};
use std::os::windows::ffi::OsStrExt;
fn wide(s: &std::ffi::OsStr) -> Vec<u16> { s.encode_wide().chain(Some(0)).collect() }
fn fallback() {
    let mut allowed=0usize; let mut system=0usize;
    unsafe {
        if GetProcessAffinityMask(GetCurrentProcess(), &mut allowed, &mut system)!=0 {
            let keep=((system.count_ones() as usize*9)/10).max(1);
            while allowed.count_ones() as usize>keep {allowed&=allowed-1;}
            if SetProcessAffinityMask(GetCurrentProcess(),allowed)!=0 {
                println!("Stirling CPU fallback: {} logical processors enabled",allowed.count_ones());
                return;
            }
        }
    }
    eprintln!("Stirling CPU warning: job CPU cap and affinity fallback unavailable");
}
pub(crate) fn install() {
    unsafe {
        let process=GetCurrentProcess();
        let _=SetPriorityClass(process,NORMAL_PRIORITY_CLASS);
        if let Some(name)=std::env::var_os("STIRLING_CPU_JOB") {
            let name=wide(&name);
            let job=OpenJobObjectW(4,0,name.as_ptr());
            if !job.is_null() {
                let mut member=0;
                let ok=IsProcessInJob(process,job,&mut member)!=0 && member!=0;
                CloseHandle(job);
                if ok {println!("Stirling CPU cap: inherited 90% process-tree budget"); return;}
            }
        }
        let name=format!("Local\\StirlingPrototypeCPU-{}",std::process::id());
        let name_w=wide(std::ffi::OsStr::new(&name));
        let job=CreateJobObjectW(std::ptr::null(),name_w.as_ptr());
        if !job.is_null() {
            // JOBOBJECT_CPU_RATE_CONTROL_INFORMATION: ENABLE | HARD_CAP, 90%.
            let info=[5u32,9000];
            if SetInformationJobObject(job,15,info.as_ptr().cast(),8)!=0
                && AssignProcessToJobObject(job,process)!=0 {
                std::env::set_var("STIRLING_CPU_JOB",name);
                // Keep handle until process exit; children inherit membership.
                println!("Stirling CPU cap: 90% hard cap for runtime and children");
                return;
            }
            let error=std::io::Error::last_os_error();
            CloseHandle(job);
            eprintln!("Stirling CPU job limit unavailable: {error}");
        }
    }
    fallback();
}
