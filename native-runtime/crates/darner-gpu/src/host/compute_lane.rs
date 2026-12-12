//! Native D3D12 compute execution for the runtime's compute-only comparison
//! passes. Guest lists still contain graphics operations and stay DIRECT.
//! Both dependencies are GPU-side waits; the CPU can prepare the next flight.
//! The join preserves the existing monotonically ordered public host fence,
//! retirement and relay ordering. It is deliberately not a claim of overlap
//! between dependent graphics and compute work.
use super::*;
use std::sync::atomic::AtomicU64;

pub(super) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("STIRLING_NATIVE_COMPUTE").is_some_and(|v| v == "1"))
}

pub(super) fn minimum_pieces() -> u64 {
    static MIN: OnceLock<u64> = OnceLock::new();
    *MIN.get_or_init(|| std::env::var("STIRLING_COMPUTE_MIN_PIECES").ok().and_then(|s| s.parse().ok()).unwrap_or(64))
}

pub(super) struct Lane {
    queue: ID3D12CommandQueue,
    direct_ready: ID3D12Fence,
    compute_done: ID3D12Fence,
    sequence: Mutex<u64>,
    submitted: AtomicU64,
}

impl Lane {
    pub(super) fn new(device: &ID3D12Device) -> windows::core::Result<Self> {
        unsafe {
            let queue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: D3D12_COMMAND_LIST_TYPE_COMPUTE,
                ..Default::default()
            })?;
            let lane = Self {
                queue,
                direct_ready: device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?,
                compute_done: device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?,
                sequence: Mutex::new(0),
                submitted: AtomicU64::new(0),
            };
            tracing::info!("native D3D12 COMPUTE queue created");
            Ok(lane)
        }
    }

    /// Dispatch a closed compute list after its producers and join it before
    /// the next dependent direct work. Never wait on a fence from the CPU.
    pub(super) fn submit(&self, direct: &ID3D12CommandQueue, lists: &[Option<ID3D12CommandList>]) -> windows::core::Result<()> {
        assert!(!lists.is_empty() && lists.iter().all(|l| l.as_ref().is_some_and(|l| unsafe { l.GetType() } == D3D12_COMMAND_LIST_TYPE_COMPUTE)));
        let mut value = self.sequence.lock().unwrap_or_else(|e| e.into_inner());
        *value = value.checked_add(1).expect("compute fence exhausted");
        unsafe {
            direct.Signal(&self.direct_ready, *value)?;
            self.queue.Wait(&self.direct_ready, *value)?;
            self.queue.ExecuteCommandLists(lists);
            self.queue.Signal(&self.compute_done, *value)?;
            direct.Wait(&self.compute_done, *value)?;
        }
        let count = self.submitted.fetch_add(1, Ordering::Relaxed) + 1;
        if count.is_power_of_two() {
            tracing::info!(target: "stirling::compute", submissions = count, fence = *value, "native compute execution");
        }
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn native_compute_lane_completes_gpu_ordered_handoffs() {
    // Test the real WARP device, queues, list allocator and fences. There is
    // no synthetic completion and no game capture is required.
    unsafe {
        let adapter = super::warp_adapter().expect("WARP adapter");
        let mut device: Option<ID3D12Device> = None;
        D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device).expect("WARP D3D12 device");
        let device = device.expect("device");
        let direct: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
            Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default()
        }).expect("direct queue");
        let lane = Lane::new(&device).expect("compute queue");
        let alloc: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COMPUTE).unwrap();
        let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_COMPUTE, &alloc, None).unwrap();
        list.Close().unwrap();
        let done: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
        let event = CreateEventW(None, false, false, None).unwrap();
        for value in 1..=3 {
            lane.submit(&direct, &[Some(list.cast().unwrap())]).unwrap();
            direct.Signal(&done, value).unwrap();
            done.SetEventOnCompletion(value, event).unwrap();
            assert_eq!(WaitForSingleObject(event, 10_000), WAIT_OBJECT_0);
            assert_eq!(lane.compute_done.GetCompletedValue(), value);
        }
        windows::Win32::Foundation::CloseHandle(event).unwrap();
        assert_eq!(lane.submitted.load(Ordering::Relaxed), 3);
    }
}
