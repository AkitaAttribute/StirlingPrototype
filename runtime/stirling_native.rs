//! Native, device-local scratch heap arenas. Every resource gets a fresh
//! nonoverlapping interval; retired addresses are not recycled inside a
//! heap. Each resource retains its heap through D3D12 private data until
//! the resource's final COM reference (including fence retirement) is gone.
//! No assumption that the CPU can map VRAM or that Resizable BAR is enabled.
use super::*;
use crate::stirling_renderer::ArenaCursor;
use windows::core::{GUID,IUnknown};
const BYTES:u64=16<<20;
const MIN_HEADROOM:u64=2<<30;
const KEY:GUID=GUID::from_u128(0xc76b52c2_5230_4a19_8eae_2271e8acfe57);
struct Block{heap:ID3D12Heap,cursor:ArenaCursor}
static ARENAS:[Mutex<Option<Block>>;3]=[const{Mutex::new(None)};3];
static MADE:AtomicU64=AtomicU64::new(0);
static BLOCKS:AtomicU64=AtomicU64::new(0);

pub(super) fn scratch(host:&Host,size:u64)->Option<ID3D12Resource>{
    // Only scratch/transfer allocations with caller-defined contents.
    // Never use this path for a persistent guest-memory shadow.
    if size==0||size>4<<20{return None;}
    let class=if size<=256<<10{0}else if size<=1<<20{1}else{2};
    let desc=D3D12_RESOURCE_DESC{
        Dimension:D3D12_RESOURCE_DIMENSION_BUFFER,
        Width:size,Height:1,DepthOrArraySize:1,MipLevels:1,
        SampleDesc:DXGI_SAMPLE_DESC{Count:1,Quality:0},
        Layout:D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags:D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    };
    let info=unsafe{host.device.GetResourceAllocationInfo(0,&[desc])};
    if info.SizeInBytes>BYTES/2||info.Alignment==0{return None;}
    let mut held=ARENAS[class].lock().unwrap_or_else(|e|e.into_inner());
    let mut reservation=held.as_mut().and_then(|b|b.cursor.reserve(BYTES,info.SizeInBytes,info.Alignment).map(|at|(b.heap.clone(),at)));
    if reservation.is_none(){
        // Budget is checked using actual DXGI usage, including arena slack.
        let [budget,used,..]=host.video_memory()?;
        if used.saturating_add(BYTES).saturating_add(MIN_HEADROOM)>budget {
            // Drop our active reference; live resources keep their own.
            *held=None;
            return None;
        }
        let properties=D3D12_HEAP_PROPERTIES{Type:D3D12_HEAP_TYPE_DEFAULT,..Default::default()};
        let heap_desc=D3D12_HEAP_DESC{SizeInBytes:BYTES,Properties:properties,Alignment:0,
            Flags:D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS|buffer_not_resident()};
        let mut heap:Option<ID3D12Heap>=None;
        unsafe{host.device.CreateHeap(&heap_desc,&mut heap)}.ok()?;
        let heap=heap?;
        buffer_resident(&host.device,&heap).ok()?;
        buffer_mapped(&host.device).ok()?;
        hot(&host.device,&heap);
        let mut cursor=ArenaCursor::default();
        let at=cursor.reserve(BYTES,info.SizeInBytes,info.Alignment)?;
        reservation=Some((heap.clone(),at));
        *held=Some(Block{heap,cursor});
        BLOCKS.fetch_add(1,Ordering::Relaxed);
    }
    let (heap,offset)=reservation?;
    drop(held);
    let mut buffer:Option<ID3D12Resource>=None;
    unsafe{host.device.CreatePlacedResource(&heap,offset,&desc,D3D12_RESOURCE_STATE_COMMON,None,&mut buffer)}.ok()?;
    let buffer=buffer?;
    // Unlike an allocation counter, this is an actual strong COM reference.
    // A failed attachment returns no resource, never an unretained heap view.
    let owner=heap.cast::<IUnknown>().ok()?;
    unsafe{buffer.SetPrivateDataInterface(&KEY,&owner)}.ok()?;
    // Account resource occupancy with the existing per-resource ledger;
    // any unused arena space remains visible in DXGI's actual memory usage.
    crate::residency::placed(&buffer,size);
    crate::cardledger::made(&host.device,&buffer,crate::cardledger::Kind::OtherLocal);
    let n=MADE.fetch_add(1,Ordering::Relaxed)+1;
    if n.is_power_of_two(){
        tracing::info!(target:"stirling::native",resources=n,blocks=BLOCKS.load(Ordering::Relaxed),"fresh device-local arena placements");
    }
    Some(buffer)
}
