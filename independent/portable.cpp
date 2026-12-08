#include "contracts.hpp"
int main(){
    try{
        stirling::native::boundary_tests();
        stirling::native::ReferenceDevice small(64);
        stirling::native::differential(small);
        stirling::native::ReferenceDevice large(8192);
        stirling::native::observed_workload(large);
        return 0;
    }catch(const std::exception& e){std::cerr<<e.what()<<'\n';return 1;}
}
