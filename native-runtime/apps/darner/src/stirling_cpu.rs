//! Runtime admission, not an OS-enforced hard cap. All logical processors
//! remain available to the title, submission threads, and deadline-critical
//! translation. The renderer admits speculative work using measured frame
//! time and CPU consumption; idle workers sleep under contention.
use windows_sys::Win32::System::Threading::{GetCurrentProcess, SetPriorityClass, NORMAL_PRIORITY_CLASS};

pub(crate) fn install() {
    // No job object, process affinity restriction, or inherited CPU quota.
    unsafe { let _ = SetPriorityClass(GetCurrentProcess(), NORMAL_PRIORITY_CLASS); }
    println!("Stirling CPU scheduling: adaptive renderer admission; no process CPU hard cap");
}
