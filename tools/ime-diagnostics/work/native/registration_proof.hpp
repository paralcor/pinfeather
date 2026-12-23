#pragma once
#include "evidence.hpp"
#include "probe_runtime.hpp"

namespace pf {
inline void proof_tuple(std::ostringstream& out,const RAWINPUTDEVICE& entry){
    out<<'['<<entry.usUsagePage<<','<<entry.usUsage<<','<<entry.dwFlags<<",\""
       <<static_cast<std::uint64_t>(reinterpret_cast<std::uintptr_t>(entry.hwndTarget))<<"\"]";
}
inline std::string registration_proof_json(const ProbeContext& ctx,const HeaderPort& port,
        const std::string& run_id,DWORD pid,std::uint64_t created,Cleanup cleanup){
    std::ostringstream out;
    out<<"{\"schema_version\":1,\"scope\":\"rawinput-registration-proof-v1\",\"run_id\":\""<<run_id
       <<"\",\"child_pid\":"<<pid<<",\"child_created\":\""<<created<<"\",\"window\":\""
       <<static_cast<std::uint64_t>(reinterpret_cast<std::uintptr_t>(port.proof_window()))<<"\",\"request\":";
    const auto& diagnostics=port.diagnostics();
    if(diagnostics.request)proof_tuple(out,*diagnostics.request);else out<<"null";
    out<<",\"snapshots\":[";
    for(std::size_t i=0;i<diagnostics.stages.size();++i){
        if(i)out<<',';
        const auto& stage=diagnostics.stages[i];
        out<<"{\"stage\":\""<<stage_name(i)<<"\",\"attempted\":"<<boolean(stage.attempted)
           <<",\"complete\":"<<boolean(stage.proof_complete)<<",\"total\":";
        number(out,stage.proof_total);out<<",\"entries\":[";
        for(std::uint32_t j=0;j<stage.proof_retained;++j){if(j)out<<',';proof_tuple(out,stage.proof_entries[j]);}
        out<<"]}";
    }
    out<<"],\"notifications\":{\"origin_phase\":\"unknown\",\"dispatch_counts\":{";
    constexpr const char* phases[]={"startup","subscribing","post_registration","observing","cleanup","draining","unknown"};
    for(std::size_t i=0;i<7;++i){
        if(i)out<<',';
        out<<'"'<<phases[i]<<"\":["<<ctx.notification_dispatch[i][0]<<','
           <<ctx.notification_dispatch[i][1]<<','<<ctx.notification_dispatch[i][2]<<']';
    }
    out<<"},\"capability_counts\":["<<ctx.capability_dispatch[0]<<','<<ctx.capability_dispatch[1]<<','
       <<ctx.capability_dispatch[2]<<"]},\"state\":{\"registration_verified\":"<<boolean(ctx.observation.registration_verified)
       <<",\"veto_latched\":"<<boolean(ctx.observation.veto)
       <<",\"coverage_validated\":false,\"automatic_paste_allowed\":false,\"ime_judgement\":\"none\"}"
       <<",\"cleanup\":{\"removal_confirmed\":"<<boolean(cleanup.removed)
       <<",\"drain_completed\":"<<boolean(cleanup.drained)<<",\"window_destroyed\":"<<boolean(cleanup.destroyed)
       <<",\"class_released\":"<<boolean(cleanup.class_released)<<"}}";
    return out.str();
}
}
