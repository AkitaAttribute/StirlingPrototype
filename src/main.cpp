#include "trace.hpp"
#include <exception>
#include <iostream>
#include <string_view>
namespace stirling { int self_test(); int hardware_test(bool software_test=false); }
int main(int argc,char** argv) {
    try {
        const auto command=argc>1?std::string_view(argv[1]):std::string_view();
        if(argc==2&&command=="--self-test") {
            stirling::self_test();stirling::trace_test();stirling::native_watch_test();return 0;
        }
        if(argc==2&&(command=="--hardware-test"||command=="--ci-gpu-test")) {
            const bool software=command=="--ci-gpu-test";
            stirling::hardware_test(software);stirling::native_compute_test(software);return stirling::native_draw_test(software);
        }
        if(argc==3&&command=="--generate-trace") {
            stirling::save_trace(argv[2],stirling::sample_trace());return 0;
        }
        if(argc==3&&command=="--native-replay")return stirling::native_replay(stirling::load_trace(argv[2]));
        if(argc==3&&command=="--replay") {
            auto events=stirling::load_trace(argv[2]);stirling::replay_trace(events);
            std::cout<<"PASS "<<events.size()<<" replay events\n";return 0;
        }
        std::cout<<"StirlingPrototype: graphics compatibility runtime\n"
                   "Usage: --self-test | --hardware-test | --generate-trace FILE | --replay FILE | --native-replay FILE\n";
        return argc==1?0:2;
    } catch(const std::exception& e) {std::cerr<<"FAIL: "<<e.what()<<'\n';return 1;}
}
