#include "memory.hpp"
#include <random>
#include <unordered_map>
#include <iostream>
#include <stdexcept>
using namespace stirling;
int main() try {
    AddressSpace s;
    std::unordered_map<Address,PageId> oracle;
    std::mt19937 rng(6006);
    for(unsigned i=0;i<100000;++i){
        Address a=Address(rng()%2048)*page_size;PageId p=rng()%512;
        if(oracle.contains(a)){
            bool rejected=false;try{s.map(a,p);}catch(const std::invalid_argument&){rejected=true;}
            if(!rejected)throw std::runtime_error("duplicate mapping accepted");
            s.unmap(a);oracle.erase(a);
        }else{s.map(a,p);oracle.emplace(a,p);}
        for(unsigned j=0;j<3;++j){
            PageId id=rng()%512;
            bool expected=std::any_of(oracle.begin(),oracle.end(),[id](const auto& x){return x.second==id;});
            if(s.references(id)!=expected)throw std::runtime_error("reference count divergence");
        }
    }
    for(auto [a,p]:oracle){(void)p;s.unmap(a);}
    for(PageId p=0;p<512;++p)if(s.references(p))throw std::runtime_error("stale reference");
    std::cout<<"PASS indexed alias lifetime 100000 operations\n";return 0;
} catch(const std::exception& e){std::cerr<<e.what()<<"\n";return 1;}
