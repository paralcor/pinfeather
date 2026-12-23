#pragma once
#include "header_port.hpp"
#include <sstream>
#include <string>

namespace pf {
inline const char* boolean(bool value){return value?"true":"false";}
struct Cleanup {bool removed=false,drained=false,destroyed=false,class_released=false;};
inline std::string begin_json(const std::string& run_id,DWORD pid,std::uint64_t creation){
    std::ostringstream out;
    out<<"{\"schema_version\":1,\"scope\":\"rawinput-header-v1\",\"run_id\":\""<<run_id
       <<"\",\"child_pid\":"<<pid<<",\"child_created\":\""<<creation<<"\"}";
    return out.str();
}
inline std::string result_json(const std::string& run_id,const Observation& state,std::uint64_t observation_ms,Cleanup cleanup){
    const bool valid=recordable(state,observation_ms,cleanup.removed&&cleanup.drained&&cleanup.destroyed&&cleanup.class_released);
    std::ostringstream out;
    out<<"{\"schema_version\":1,\"scope\":\"rawinput-header-v1\",\"run_id\":\""<<run_id
       <<"\",\"generation\":1,\"observation_status\":\""<<(valid?"recorded":"unknown")
       <<"\",\"registration_verified\":"<<boolean(state.registration_verified)
       <<",\"raw_messages\":"<<state.raw_messages<<",\"keyboard_packets\":"<<state.keyboard_packets
       <<",\"epoch\":"<<state.epoch<<",\"foreground_cleanups\":"<<state.foreground_cleanups
       <<",\"observation_ms\":"<<observation_ms<<",\"veto_latched\":"<<boolean(state.veto)
       <<",\"reason\":\""<<state.reason<<"\",\"removal_confirmed\":"<<boolean(cleanup.removed)
       <<",\"drain_completed\":"<<boolean(cleanup.drained)<<",\"window_destroyed\":"<<boolean(cleanup.destroyed)
       <<",\"class_released\":"<<boolean(cleanup.class_released)
       <<",\"coverage_validated\":false,\"automatic_paste_allowed\":false,\"ime_judgement\":\"none\"}";
    return out.str();
}
}

namespace pf {
inline const char* stage_name(std::size_t index){
    constexpr const char* names[]={"pre_registration","post_registration","pre_removal","post_removal"};
    return names[index];
}
inline const char* inventory_name(const InventoryTrace& trace){
    if(!trace.attempted)return "not_attempted";
    switch(trace.outcome){
        case Inventory::none:return "none";case Inventory::owned:return "owned";
        case Inventory::conflict:return "conflict";default:return "unknown";
    }
}
inline void number(std::ostringstream& out,const std::optional<std::uint32_t>& value){
    if(value)out<<*value;else out<<"null";
}
inline void call_json(std::ostringstream& out,const CallTrace& call){
    out<<"{\"attempted\":"<<boolean(call.attempted)<<",\"succeeded\":";
    if(call.succeeded)out<<boolean(*call.succeeded);else out<<"null";
    out<<",\"error\":";number(out,call.error);out<<"}";
}
inline std::string diagnostics_json(const std::string& run_id,const RegistrationDiagnostics& diagnostic){
    std::ostringstream out;
    out<<"{\"schema_version\":2,\"scope\":\"rawinput-registration-flags-v6\",\"run_id\":\""<<run_id
       <<"\",\"expected_keyboard_flags\":"<<(RIDEV_INPUTSINK|RIDEV_DEVNOTIFY)<<",\"stages\":[";
    for(std::size_t i=0;i<diagnostic.stages.size();++i){
        if(i)out<<",";
        const auto& t=diagnostic.stages[i];
        out<<"{\"stage\":\""<<stage_name(i)<<"\",\"attempted\":"<<boolean(t.attempted)<<",\"count_return\":";number(out,t.count_return);
        out<<",\"required_count\":";number(out,t.required_count);out<<",\"count_error\":";number(out,t.count_error);
        out<<",\"fetch_attempted\":"<<boolean(t.fetch_attempted)<<",\"fetch_capacity\":";number(out,t.fetch_capacity);
        out<<",\"fetch_return\":";number(out,t.fetch_return);out<<",\"fetch_count\":";number(out,t.fetch_count);
        out<<",\"fetch_error\":";number(out,t.fetch_error);
        out<<",\"observed_keyboard_flags\":";number(out,t.observed_keyboard_flags);
        out<<",\"inventory_outcome\":\""<<inventory_name(t)<<"\",\"detail\":\""<<t.detail<<"\"}";
    }
    out<<"],\"registration\":";call_json(out,diagnostic.registration);
    out<<",\"removal\":";call_json(out,diagnostic.removal);out<<"}";
    return out.str();
}
// Separate v4 artifact: diagnostics.json above keeps its exact v2 shape.
// registration_verified and veto come from the real Observation, never hardcoded, so a state
// upgrade cannot hide behind this serializer.
inline std::string capability_json(const std::string& run_id,const CapabilityRecording& capability,
                                   const Observation& state,std::uint64_t observation_ms,bool removal_attempted){
    std::ostringstream out;
    const bool strict_owned=!capability.entered&&state.registration_verified;
    out<<"{\"schema_version\":4,\"scope\":\"rawinput-capability-diagnosis-v4\",\"run_id\":\""<<run_id
       <<"\",\"mode\":\""<<(capability.entered?"capability_only":strict_owned?"strict_owned":"not_entered")
       <<"\",\"entry_shape_verified\":"<<boolean(capability.entry_shape_verified)<<",\"denial_reason\":";
    if(capability.denial_reason)out<<'"'<<capability.denial_reason<<'"';else out<<"null";
    out<<",\"observed_keyboard_flags\":";
    if(strict_owned)out<<(RIDEV_INPUTSINK|RIDEV_DEVNOTIFY);else number(out,capability.observed_flags);
    out<<",\"window\":{\"observation_ms\":"<<(strict_owned?0:observation_ms)
       <<",\"message_batch_limit\":"<<message_batch_limit<<",\"message_bound\":"<<message_bound
       <<",\"window_limit_ms\":"<<window_limit_ms<<",\"startup_limit_ms\":"<<startup_limit_ms<<"}";
    out<<",\"counters\":{\"raw_messages\":"<<capability.raw_messages
       <<",\"keyboard_packets\":"<<capability.keyboard_packets<<",\"header_invalid\":"<<capability.header_invalid
       <<",\"device_change_messages\":"<<capability.device_change_messages
       <<",\"device_arrival\":"<<capability.device_arrival<<",\"device_removal\":"<<capability.device_removal
       <<",\"unknown_notifications\":"<<capability.unknown_notifications
       <<",\"foreground_cleanups\":"<<capability.foreground_cleanups<<"}";
    out<<",\"termination\":{\"code\":\""<<capability.termination<<"\",\"fatal\":"<<boolean(capability.fatal)<<"}";
    out<<",\"permissions\":{\"registration_verified\":"<<boolean(state.registration_verified)
       <<",\"coverage_validated\":false,\"automatic_paste_allowed\":false,\"ime_judgement\":\"none\""
       <<",\"veto_latched\":"<<boolean(state.veto)<<"}";
    out<<",\"removal\":{\"attempted\":"<<boolean(removal_attempted)
       <<",\"reason\":\""<<(strict_owned?"strict_owned_path":removal_attempted?"attempted_without_ownership":"ownership_unproven")<<"\"}}";
    return out.str();
}
}
