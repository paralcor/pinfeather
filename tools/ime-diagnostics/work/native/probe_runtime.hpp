#pragma once
#include "header_port.hpp"
#include <chrono>

namespace pf {
enum class ProofPhase { startup, subscribing, post_registration, observing, cleanup, draining, unknown };
struct ProbeContext {
    Observation observation;
    HeaderPort* port=nullptr;
    bool ready=false,stop=false,cleanup_phase=false,capability=false;
    ProofPhase proof_phase=ProofPhase::startup;
    std::array<std::array<std::uint64_t,3>,7> notification_dispatch{};
    std::array<std::uint64_t,3> capability_dispatch{};
};
inline LRESULT handle_message(ProbeContext* context,HWND window,UINT message,WPARAM wparam,LPARAM lparam,
                              decltype(&DefWindowProcW) fallback) noexcept {
    try {
        if(message==WM_INPUT){
            const UINT code=GET_RAWINPUT_CODE_WPARAM(wparam);
            if(context&&context->port)
                return context->port->consume(code,reinterpret_cast<HRAWINPUT>(lparam),context->ready,context->capability);
            if(context){context->observation.fail("input_before_port");context->stop=true;}
            if(code==RIM_INPUT)return fallback(window,message,wparam,lparam);
            return 0;
        }
        if(context&&message==WM_INPUT_DEVICE_CHANGE){
            const auto category=wparam==GIDC_ARRIVAL?0u:wparam==GIDC_REMOVAL?1u:2u;
            ++context->notification_dispatch[static_cast<std::size_t>(context->proof_phase)][category];
            if(context->capability&&context->port&&context->port->capability().entered)++context->capability_dispatch[category];
            if(context->capability&&context->port){context->port->note_device_change(wparam);return 0;}
            context->observation.fail("device_changed");context->stop=true;return 0;
        }
        if(context&&message==WM_CLOSE){
            context->observation.fail("stop_requested");
            if(context->capability&&context->port)context->port->capability().note_stop("stop_requested");
            context->stop=true;return 0;
        }
        if(context&&message==WM_DESTROY){
            if(!context->cleanup_phase){
                context->observation.fail("unexpected_window_destruction");
                if(context->capability&&context->port)context->port->capability().note_stop("window_destroyed");
            }
            context->stop=true;return 0;
        }
    }catch(...){if(context){context->observation.fail("callback_failed");context->stop=true;
        if(context->capability&&context->port)context->port->capability().note_stop("callback_failed");}}
    return fallback(window,message,wparam,lparam);
}

// Queue supplies only clock, bounded polling, dispatch and pause. Native and fake callers share this loop.
template<class Queue>
std::uint64_t run_observation(ProbeContext& ctx,HWND window,std::chrono::steady_clock::time_point started,Queue& io){
    const bool capability=ctx.capability;
    if(!ctx.port){ctx.observation.fail("port_missing");ctx.ready=false;return 0;}
    if(capability&&ctx.stop)ctx.port->capability().note_stop("interrupted_before_observation");
    bool observing=ctx.ready||capability;
    const auto observing_started=io.now();
    if(observing&&observing_started-started>std::chrono::milliseconds(startup_limit_ms)){
        if(capability)ctx.port->capability().note_stop("startup_window_insufficient");
        else ctx.observation.fail("startup_window_insufficient");
        ctx.ready=false;observing=false;
    }
    const bool entered_observation=observing;
    if(observing)ctx.proof_phase=ProofPhase::observing;
    const auto stopped=[&](){return capability?ctx.port->capability().fatal:ctx.observation.unknown;};
    while(observing&&!ctx.stop&&!stopped()&&io.now()-started<std::chrono::milliseconds(window_limit_ms)){
        MSG message{};int handled=0;
        while(handled<static_cast<int>(message_batch_limit)&&ctx.observation.raw_messages<message_bound
              &&io.now()-started<std::chrono::milliseconds(window_limit_ms)&&io.peek(&message,window)){
            ++handled;
            if(message.message==WM_QUIT){
                ctx.stop=true;
                if(capability)ctx.port->capability().note_stop("quit_requested");else ctx.observation.fail("quit_requested");
                break;
            }
            io.dispatch(&message);
            if(ctx.stop||stopped())break;
        }
        if(handled==static_cast<int>(message_batch_limit)||ctx.observation.raw_messages>=message_bound){
            if(capability)ctx.port->capability().note_stop("queue_bound");else ctx.observation.fail("queue_bound_reached");
            break;
        }
        if(ctx.stop||stopped()||io.now()-started>=std::chrono::milliseconds(window_limit_ms))break;
        io.pause();
    }
    if(capability&&!ctx.port->capability().fatal)ctx.port->capability().termination="window_elapsed";
    std::uint64_t observation_ms=0;
    if(entered_observation)observation_ms=static_cast<std::uint64_t>(
        std::chrono::duration_cast<std::chrono::milliseconds>(io.now()-observing_started).count());
    if(observation_ms<1000||observation_ms>3000){
        if(capability)ctx.port->capability().note_stop("observation_window_invalid");else ctx.observation.fail("observation_window_invalid");
    }
    ctx.ready=false;
    ctx.proof_phase=ProofPhase::cleanup;
    return observation_ms;
}
}
