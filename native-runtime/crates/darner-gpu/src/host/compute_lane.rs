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
            // Preserve each execution boundary (including state decay); only
            // eliminate intermediate direct-queue round trips with no direct work.
            for list in lists { self.queue.ExecuteCommandLists(std::slice::from_ref(list)); }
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
    use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
    // Exercise actual shader output and both queue fences on WARP, not
    // merely successful submission of an empty command list.
    unsafe {
        let adapter = super::warp_adapter().expect("WARP adapter");
        let mut device: Option<ID3D12Device> = None;
        D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device).expect("WARP D3D12 device");
        let device = device.expect("device");
        let direct: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
            Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default()
        }).expect("direct queue");
        let lane = Lane::new(&device).expect("compute queue");
        let shader = crate::hlsl::compile_for("compute queue test", r#"
            RWByteAddressBuffer output : register(u0);
            cbuffer Constants : register(b0) { uint value; };
            [RootSignature("RootConstants(num32BitConstants=1,b0), UAV(u0)")]
            [numthreads(1,1,1)]
            void main() { output.Store(0, value); }
        "#, "main", "cs_5_1").unwrap();
        let bytes = shader.as_slice();
        let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes).unwrap();
        let pso: ID3D12PipelineState = device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::transmute_copy(&root),
            CS: D3D12_SHADER_BYTECODE { pShaderBytecode: bytes.as_ptr().cast(), BytecodeLength: bytes.len() },
            ..Default::default()
        }).unwrap();
        let buffer = |heap, flags, state| {
            let mut result: Option<ID3D12Resource> = None;
            device.CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES { Type: heap, CreationNodeMask: 1, VisibleNodeMask: 1, ..Default::default() },
                D3D12_HEAP_FLAG_NONE,
                &D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_BUFFER, Width: 4, Height: 1,
                    DepthOrArraySize: 1, MipLevels: 1,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR, Flags: flags,
                    ..Default::default()
                }, state, None, &mut result
            ).unwrap();
            result.unwrap()
        };
        let output = buffer(D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COMMON);
        let readback = buffer(D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST);
        let alloc: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COMPUTE).unwrap();
        let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_COMPUTE, &alloc, None).unwrap();
        let copy_alloc: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
        let copy: ID3D12GraphicsCommandList = device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &copy_alloc, None).unwrap();
        let done: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
        let event = CreateEventW(None, false, false, None).unwrap();
        let mut ptr = std::ptr::null_mut();
        readback.Map(0, None, Some(&mut ptr)).unwrap();
        for value in 1..=3u64 {
            if value > 1 {
                alloc.Reset().unwrap();
                list.Reset(&alloc, None).unwrap();
                copy_alloc.Reset().unwrap();
                copy.Reset(&copy_alloc, None).unwrap();
            }
            let expected = 0xabc0_0000 | value as u32;
            list.SetComputeRootSignature(&root);
            list.SetPipelineState(&pso);
            list.SetComputeRoot32BitConstant(0, expected, 0);
            list.SetComputeRootUnorderedAccessView(1, output.GetGPUVirtualAddress());
            list.Dispatch(1, 1, 1);
            list.Close().unwrap();
            lane.submit(&direct, &[Some(list.cast().unwrap())]).unwrap();
            // Buffers decay to COMMON at ExecuteCommandLists completion;
            // COPY_SOURCE promotion on the direct queue follows the GPU wait.
            copy.CopyBufferRegion(&readback, 0, &output, 0, 4);
            copy.Close().unwrap();
            direct.ExecuteCommandLists(&[Some(copy.cast().unwrap())]);
            direct.Signal(&done, value).unwrap();
            done.SetEventOnCompletion(value, event).unwrap();
            assert_eq!(WaitForSingleObject(event, 10_000), WAIT_OBJECT_0);
            assert_eq!(lane.compute_done.GetCompletedValue(), value);
            assert_eq!(ptr.cast::<u32>().read_volatile(), expected);
        }
        readback.Unmap(0, None);
        windows::Win32::Foundation::CloseHandle(event).unwrap();
        assert_eq!(lane.submitted.load(Ordering::Relaxed), 3);
    }
}
