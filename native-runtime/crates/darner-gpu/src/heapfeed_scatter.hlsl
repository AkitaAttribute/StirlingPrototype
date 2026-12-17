// One workgroup per disjoint announced range; no read-modify-write of gaps.
#define RS "RootConstants(num32BitConstants=2, b0), SRV(t0), SRV(t1), UAV(u0)"
cbuffer Part : register(b0) { uint header; uint count; };
ByteAddressBuffer records : register(t0);
ByteAddressBuffer src : register(t1);
RWByteAddressBuffer dst : register(u0);
[RootSignature(RS)]
[numthreads(64,1,1)]
void main(uint3 group : SV_GroupID, uint3 lane : SV_GroupThreadID) {
    if (group.x >= count) return;
    uint4 r = records.Load4(header + group.x * 16u);
    for (uint i = lane.x * 16u; i < r.z; i += 1024u) {
        if (i + 16u <= r.z) dst.Store4(r.x + i, src.Load4(r.y + i));
        else for (uint j = i; j < r.z; j += 4u) dst.Store(r.x + j, src.Load(r.y + j));
    }
}
