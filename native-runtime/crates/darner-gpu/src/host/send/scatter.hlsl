
#define RS "RootConstants(num32BitConstants=2, b0), SRV(t0), UAV(u0)"
cbuffer Part : register(b0) { uint at; uint count; };
ByteAddressBuffer pairs : register(t0);
RWByteAddressBuffer card : register(u0);
[RootSignature(RS)]
[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    if ((count & 0x80000000u) != 0u) {
        if (id.x >= (count & 0x7fffffffu)) return;
        uint2 p = pairs.Load2(at + id.x * 8u);
        if ((p.x & 1u) != 0u) {
            card.Store(p.x & ~3u, p.y);
            return;
        }
        uint src = (p.y & 0x03ffffffu) * 4u;
        uint words = (p.y >> 26u) + 1u;
        uint i = 0;
        for (; i + 4u <= words; i += 4u)
            card.Store4(p.x + i * 4u, pairs.Load4(src + i * 4u));
        for (; i < words; ++i)
            card.Store(p.x + i * 4u, pairs.Load(src + i * 4u));
        return;
    }
    if (id.x >= count) return;
    uint2 p = pairs.Load2(at + id.x * 8u);
    card.Store(p.x, p.y);
}
