#pragma once
#include "memory.hpp"
#include <deque>
#include <functional>
#include <utility>
namespace stirling {
// Deterministic queue contract. Work executes on retirement; no host waits are implied.
class Scheduler {
public:
    struct Ticket { std::size_t queue; std::uint64_t value; };
private:
    struct Work { Ticket ticket; std::vector<Ticket> waits; std::function<void()> execute; };
    struct Queue { std::uint64_t issued=0, completed=0; std::deque<Work> pending; };
    std::vector<Queue> queues_;
public:
    explicit Scheduler(std::size_t count):queues_(count) {}
    Ticket submit(std::size_t queue,std::vector<Ticket> waits,std::function<void()> execute) {
        auto& q=queues_.at(queue);
        for(auto w:waits) if (!w.value || w.value>queues_.at(w.queue).issued)
            throw std::invalid_argument("dependency not issued");
        Ticket t{queue,q.issued+1};
        q.pending.push_back({t,std::move(waits),std::move(execute)});
        q.issued=t.value;
        return t;
    }
    bool complete(Ticket t) const { return queues_.at(t.queue).completed>=t.value; }
    bool step(std::size_t queue) {
        auto& q=queues_.at(queue);
        if(q.pending.empty()) return false;
        auto& w=q.pending.front();
        for(auto wait:w.waits) if(!complete(wait)) return false;
        w.execute();
        q.completed=w.ticket.value;
        q.pending.pop_front();
        return true;
    }
    void drain() {
        for (;;) {
            bool pending=false, progressed=false;
            for(std::size_t i=0;i<queues_.size();++i) {
                pending |= !queues_[i].pending.empty();
                progressed |= step(i);
            }
            if(!pending) return;
            if(!progressed) throw std::logic_error("queue dependency deadlock");
        }
    }
};
}
