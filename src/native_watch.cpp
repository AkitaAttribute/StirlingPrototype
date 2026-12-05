#include "trace.hpp"
#include <windows.h>
#include <iostream>
namespace stirling {
class WatchedRegion {
    Byte* data_=nullptr;
    std::size_t size_;
public:
    explicit WatchedRegion(std::size_t n):size_(n) {
        data_=static_cast<Byte*>(VirtualAlloc(nullptr,n,MEM_RESERVE|MEM_COMMIT|MEM_WRITE_WATCH,PAGE_READWRITE));
        if(!data_)throw std::runtime_error("write watch allocation failed");
    }
    ~WatchedRegion(){VirtualFree(data_,0,MEM_RELEASE);}
    WatchedRegion(const WatchedRegion&)=delete;
    Byte* data(){return data_;}
    void synchronize(OwnedMemory& memory,Address base) {
        std::vector<void*> addresses(size_/page_size+1);
        ULONG_PTR count=addresses.size();DWORD granularity=0;
        if(GetWriteWatch(0,data_,size_,addresses.data(),&count,&granularity)!=0 || !granularity)
            throw std::runtime_error("GetWriteWatch failed");
        for(ULONG_PTR i=0;i<count;++i) {
            auto offset=static_cast<Byte*>(addresses[i])-data_;
            auto length=std::min<std::size_t>(granularity,size_-static_cast<std::size_t>(offset));
            memory.write(Side::cpu,base+offset,std::vector<Byte>(data_+offset,data_+offset+length));
        }
        if(ResetWriteWatch(data_,size_)!=0)throw std::runtime_error("ResetWriteWatch failed");
    }
};
int native_watch_test() {
    SoftwareStorage storage;
    OwnedMemory memory(storage);
    memory.allocate(1);memory.allocate(2);memory.map(0,1);memory.map(page_size,2);
    WatchedRegion region(page_size*2);
    region.data()[42]=81;region.data()[page_size+9]=17;
    region.synchronize(memory,0);
    if(memory.read(Side::gpu,42,1)[0]!=81||memory.read(Side::gpu,page_size+9,1)[0]!=17)
        throw std::runtime_error("native CPU store not captured");
    auto old=memory.statistics().uploads;
    region.synchronize(memory,0);
    memory.read(Side::gpu,42,1);
    if(memory.statistics().uploads!=old)throw std::runtime_error("clean write-watch region uploaded again");
    std::cout<<"PASS native CPU write-watch capture\n";
    return 0;
}
}
