#pragma once
#include <windows.h>
#include <array>
#include <optional>
#include <cstdint>
#include <string_view>

namespace pf {
struct Api {
    decltype(&GetRegisteredRawInputDevices) inventory;
    decltype(&RegisterRawInputDevices) registration;
    decltype(&GetRawInputData) header;
    decltype(&DefWindowProcW) foreground_cleanup;
    decltype(&GetLastError) last_error;
};
enum class Inventory { none, owned, conflict, unknown };
enum class Outcome { refused, owned, capability_only };
inline constexpr std::uint64_t message_batch_limit=128,message_bound=8192;
inline constexpr std::uint64_t window_limit_ms=2800,startup_limit_ms=1800;
// Only the shape actually measured on this machine (0x0100) may enter the diagnostic state.
inline constexpr std::uint32_t capability_flags_allowlist=RIDEV_INPUTSINK;
struct CapabilityRecording {
    bool entered=false,fatal=false;
    bool entry_shape_verified=false;
    const char* denial_reason=nullptr;
    std::optional<std::uint32_t> observed_flags;
    std::uint64_t raw_messages=0,keyboard_packets=0,header_invalid=0,device_change_messages=0,
                  device_arrival=0,device_removal=0,unknown_notifications=0,foreground_cleanups=0;
    const char* termination="not_entered";
    void note_stop(const char* code){if(!fatal){fatal=true;termination=code;}}
};
struct Observation {
    bool unknown=false, veto=false, registration_verified=false;
    std::uint64_t raw_messages=0, keyboard_packets=0, epoch=0, foreground_cleanups=0;
    const char* reason="none";
    void fail(const char* code) { unknown=true; veto=true; if (reason==nullptr || std::string_view(reason)=="none") reason=code; }
};
inline bool recordable(const Observation& observation,std::uint64_t observation_ms,bool cleanup_confirmed){
    return observation.registration_verified&&!observation.unknown&&observation_ms>=1000
           &&observation_ms<=3000&&cleanup_confirmed;
}
enum class InventoryStage { pre_registration, post_registration, pre_removal, post_removal };
struct InventoryTrace {
    bool attempted=false;
    std::optional<std::uint32_t> count_return,required_count,count_error;
    bool fetch_attempted=false;
    std::optional<std::uint32_t> fetch_capacity,fetch_return,fetch_count,fetch_error;
    std::optional<std::uint32_t> observed_keyboard_flags;
    Inventory outcome=Inventory::unknown;
    const char* detail="not_attempted";
    bool capability_shape_verified=false; // Internal proof; frozen diagnostics v2 stays unchanged.
    std::array<RAWINPUTDEVICE,4> proof_entries{};
    std::uint32_t proof_retained=0;
    std::optional<std::uint32_t> proof_total;
    bool proof_complete=false;
};
struct CallTrace {bool attempted=false;std::optional<bool> succeeded;std::optional<std::uint32_t> error;};
struct RegistrationDiagnostics {
    std::array<InventoryTrace,4> stages{};
    CallTrace registration,removal;
    std::optional<RAWINPUTDEVICE> request;
};
class HeaderPort {
    RegistrationDiagnostics diagnostics_;
    CapabilityRecording capability_;
    Api api_;
    HWND window_;
    Observation& observation_;
public:
    HeaderPort(Api api, HWND window, Observation& observation):api_(api),window_(window),observation_(observation){}
    const RegistrationDiagnostics& diagnostics() const {return diagnostics_;}
    HWND proof_window() const {return window_;}
    const CapabilityRecording& capability() const {return capability_;}
    CapabilityRecording& capability() {return capability_;}
    Inventory inspect(InventoryStage stage=InventoryStage::pre_registration) {
        auto& trace=diagnostics_.stages[static_cast<std::size_t>(stage)];
        trace=InventoryTrace{};trace.attempted=true;
        const auto finish=[&trace](Inventory result,const char* detail){
            trace.outcome=result;trace.detail=detail;return result;
        };
        UINT count=0;
        UINT result=api_.inventory(nullptr,&count,sizeof(RAWINPUTDEVICE));
        trace.count_return=result;trace.required_count=count;
        if(result==static_cast<UINT>(-1)){
            trace.count_error=api_.last_error();
            if(*trace.count_error!=ERROR_INSUFFICIENT_BUFFER)return finish(Inventory::unknown,"count_query_failed");
        }
        if(result!=0&&result!=static_cast<UINT>(-1))return finish(Inventory::unknown,"count_return_unexpected");
        if(count>64)return finish(Inventory::unknown,"count_limit");
        if(count==0){trace.proof_total=0;trace.proof_complete=true;return finish(Inventory::none,"no_registrations");}
        const UINT capacity=count;
        std::array<RAWINPUTDEVICE,64> registrations{};
        trace.fetch_attempted=true;trace.fetch_capacity=capacity;
        result=api_.inventory(registrations.data(),&count,sizeof(RAWINPUTDEVICE));
        trace.fetch_return=result;trace.fetch_count=count;
        if(result==static_cast<UINT>(-1)){
            trace.fetch_error=api_.last_error();
            return finish(Inventory::unknown,"fetch_failed");
        }
        if(result>capacity||count>capacity||count!=result)return finish(Inventory::unknown,"fetch_count_inconsistent");
        trace.proof_total=result;
        trace.proof_retained=result<4?result:4;
        trace.proof_complete=result<=4;
        for(UINT i=0;i<trace.proof_retained;++i)trace.proof_entries[i]=registrations[i];
        UINT keyboards=0;
        bool candidate=true;
        for(UINT i=0;i<result;++i){
            const auto& device=registrations[i];
            if(device.usUsagePage==1&&device.usUsage==6){
                ++keyboards;
                candidate=candidate&&device.dwFlags==capability_flags_allowlist&&device.hwndTarget==window_;
            }else if((device.usUsagePage==1&&device.usUsage==0&&(device.dwFlags&RIDEV_PAGEONLY)!=0)
                     ||device.hwndTarget==window_)candidate=false;
        }
        trace.capability_shape_verified=candidate&&keyboards==1;
        bool owned=false;
        for(UINT i=0;i<result;++i){
            const auto& device=registrations[i];
            const bool keyboard=device.usUsagePage==1&&device.usUsage==6;
            if(keyboard)trace.observed_keyboard_flags=device.dwFlags;
            const bool page_overlap=device.usUsagePage==1&&device.usUsage==0&&(device.dwFlags&RIDEV_PAGEONLY)!=0;
            const bool flags_match=device.dwFlags==(RIDEV_INPUTSINK|RIDEV_DEVNOTIFY);
            const bool target_match=device.hwndTarget==window_;
            const bool exact=keyboard&&flags_match&&target_match;
            if(exact){
                if(owned)return finish(Inventory::unknown,"duplicate_owned");
                owned=true;
            }else if(keyboard){
                return finish(Inventory::conflict,!flags_match
                    ?(target_match?"keyboard_flags_mismatch":"keyboard_flags_and_target_mismatch")
                    :"keyboard_target_mismatch");
            }else if(page_overlap)return finish(Inventory::conflict,"page_overlap");
            else if(target_match)return finish(Inventory::conflict,"other_usage_targets_owned_window");
        }
        return finish(owned?Inventory::owned:Inventory::none,owned?"owned":"no_keyboard");
    }
    // Legacy callers retain the frozen decision and cleanup API sequence. Only the diagnostic
    // entry point enables the additional state; it never turns strict subscribe() green.
    bool subscribe() {return subscribe_diagnostic(false)==Outcome::owned;}
    Outcome subscribe_diagnostic(bool allow_capability=true) {
        if(inspect(InventoryStage::pre_registration)!=Inventory::none){
            observation_.fail("registration_conflict_or_unknown");
            capability_.denial_reason="pre_registration_not_empty";
            return Outcome::refused;
        }
        RAWINPUTDEVICE request{1,6,RIDEV_INPUTSINK|RIDEV_DEVNOTIFY,window_};
        diagnostics_.request=request;
        auto& trace=diagnostics_.registration;trace.attempted=true;
        trace.succeeded=api_.registration(&request,1,sizeof(request))!=FALSE;
        if(!*trace.succeeded){
            trace.error=api_.last_error();
            observation_.fail("registration_failed");
            capability_.denial_reason="registration_failed";
            return Outcome::refused;
        }
        const auto post=inspect(InventoryStage::post_registration);
        if(post==Inventory::owned){
            observation_.registration_verified=true;
            return Outcome::owned;
        }
        if(post!=Inventory::conflict){
            observation_.fail("registration_unverified");
            capability_.denial_reason="inventory_not_conflict";
            return Outcome::refused;
        }
        const auto& stage=diagnostics_.stages[static_cast<std::size_t>(InventoryStage::post_registration)];
        if(std::string_view(stage.detail)!="keyboard_flags_mismatch"||!stage.observed_keyboard_flags){
            observation_.fail("registration_unverified");
            capability_.denial_reason=stage.detail;
            return Outcome::refused;
        }
        if(*stage.observed_keyboard_flags!=capability_flags_allowlist){
            observation_.fail("registration_unverified");
            capability_.denial_reason="flags_shape_unknown";
            return Outcome::refused;
        }
        if(!allow_capability||!stage.capability_shape_verified){
            observation_.fail("registration_unverified");
            capability_.denial_reason="inventory_shape_conflict";
            return Outcome::refused;
        }
        // Diagnostic state: the shape is measured and explainable, nothing else is proven.
        observation_.fail("registration_unverified");
        capability_.entered=true;
        capability_.entry_shape_verified=stage.capability_shape_verified;
        capability_.observed_flags=*stage.observed_keyboard_flags;
        capability_.denial_reason="keyboard_flags_mismatch";
        return Outcome::capability_only;
    }
    // Category and count only: lParam (device identity) is never read.
    void note_device_change(WPARAM code) {
        if(!capability_.entered)return;
        ++capability_.device_change_messages;
        if(code==static_cast<WPARAM>(GIDC_ARRIVAL))++capability_.device_arrival;
        else if(code==static_cast<WPARAM>(GIDC_REMOVAL))++capability_.device_removal;
        else {++capability_.unknown_notifications;capability_.note_stop("unknown_notification");}
        observation_.veto=true;
    }
    bool remove_owned() {
        if(capability_.entered){observation_.fail("cleanup_ownership_unknown");return false;}
        const auto current=inspect(InventoryStage::pre_removal);
        if(current==Inventory::none)return true;
        if(current!=Inventory::owned){observation_.fail("cleanup_ownership_unknown");return false;}
        RAWINPUTDEVICE request{1,6,RIDEV_REMOVE,nullptr};
        auto& trace=diagnostics_.removal;trace.attempted=true;
        trace.succeeded=api_.registration(&request,1,sizeof(request))!=FALSE;
        if(!*trace.succeeded){trace.error=api_.last_error();observation_.fail("removal_unconfirmed");return false;}
        if(inspect(InventoryStage::post_removal)!=Inventory::none){
            observation_.fail("removal_unconfirmed");return false;
        }
        return true;
    }
    LRESULT consume(UINT code,HRAWINPUT raw,bool ready,bool capability=false) noexcept {
        ++observation_.raw_messages;++observation_.epoch;observation_.veto=true;
        try {
            if(capability){
                ++capability_.raw_messages;
                if(!(code==RIM_INPUT||code==RIM_INPUTSINK)){
                    capability_.note_stop("unknown_input_code");observation_.fail("input_code_unknown");
                }else{
                    RAWINPUTHEADER header{};
                    UINT size=sizeof(header);
                    const UINT copied=api_.header(raw,RID_HEADER,&header,&size,sizeof(header));
                    if(copied!=sizeof(header)||size!=sizeof(header)||header.dwType!=RIM_TYPEKEYBOARD
                       ||header.dwSize<sizeof(header)){
                        ++capability_.header_invalid;capability_.note_stop("header_invalid");
                        observation_.fail("header_unknown");
                    }else{
                        ++observation_.keyboard_packets;++capability_.keyboard_packets;
                    }
                }
            }
            else if(!ready||!(code==RIM_INPUT||code==RIM_INPUTSINK))observation_.fail("input_outside_ready");
            else {
                RAWINPUTHEADER header{};
                UINT size=sizeof(header);
                const UINT copied=api_.header(raw,RID_HEADER,&header,&size,sizeof(header));
                if(copied!=sizeof(header)||size!=sizeof(header)||header.dwType!=RIM_TYPEKEYBOARD||header.dwSize<sizeof(header))
                    observation_.fail("header_unknown");
                else ++observation_.keyboard_packets;
                // hDevice/wParam and every body field are intentionally unused.
            }
        }catch(...){observation_.fail("header_exception");if(capability)capability_.note_stop("callback_failed");}
        if(code==RIM_INPUT){
            try {
                const auto result=api_.foreground_cleanup(window_,WM_INPUT,RIM_INPUT,reinterpret_cast<LPARAM>(raw));
                ++observation_.foreground_cleanups;
                if(capability)++capability_.foreground_cleanups;
                return result;
            }catch(...){observation_.fail("foreground_cleanup_exception");
                       if(capability)capability_.note_stop("callback_failed");}
        }
        return 0;
    }
};
}
