#include <exception>
#include <iostream>
#include <string_view>
namespace stirling { int self_test(); int hardware_test(); }
int main(int argc,char** argv) {
    try {
        if(argc==2 && std::string_view(argv[1])=="--self-test") return stirling::self_test();
        if(argc==2 && std::string_view(argv[1])=="--hardware-test") return stirling::hardware_test();
        std::cout<<"StirlingPrototype: graphics-memory compatibility harness\n"
                   "Usage: StirlingPrototype.exe --self-test | --hardware-test\n";
        return argc==1?0:2;
    } catch(const std::exception& e) {std::cerr<<"FAIL: "<<e.what()<<'\n';return 1;}
}
