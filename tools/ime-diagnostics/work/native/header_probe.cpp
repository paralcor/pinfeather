#include "evidence.hpp"
#include "probe_runtime.hpp"
#include "registration_proof.hpp"
#include <chrono>
#include <filesystem>
#include <iostream>
#include <memory>
#include <sstream>
#include <string>
#include <thread>

namespace {
using Context=pf::ProbeContext;
Context* context=nullptr; // One process/thread/window; no competing registration component.

LRESULT CALLBACK procedure(HWND window,UINT message,WPARAM wparam,LPARAM lparam) noexcept {
    return pf::handle_message(context,window,message,wparam,lparam,DefWindowProcW);
}
struct NativeQueue {
    auto now(){return std::chrono::steady_clock::now();}
    bool peek(MSG* message,HWND window){return PeekMessageW(message,window,0,0,PM_REMOVE)!=FALSE;}
    void dispatch(MSG* message){DispatchMessageW(message);}
    void pause(){std::this_thread::sleep_for(std::chrono::milliseconds(2));}
};

bool write_new(const std::filesystem::path& path,const std::string& json){
    if(json.size()>4096)return false;
    HANDLE file=CreateFileW(path.c_str(),GENERIC_WRITE,0,nullptr,CREATE_NEW,FILE_ATTRIBUTE_NORMAL,nullptr);
    if(file==INVALID_HANDLE_VALUE)return false;
    DWORD written=0;
    const bool ok=WriteFile(file,json.data(),static_cast<DWORD>(json.size()),&written,nullptr)
                  &&written==json.size()&&FlushFileBuffers(file);
    const bool closed=CloseHandle(file)!=FALSE;
    return ok&&closed;
}

bool drain(HWND window,Context& ctx){
    MSG message{};
    for(int i=0;i<128;++i){
        if(!PeekMessageW(&message,window,0,0,PM_REMOVE))return true;
        if(message.message==WM_QUIT){ctx.observation.fail("quit_during_drain");continue;}
        DispatchMessageW(&message);
    }
    ctx.observation.fail("drain_bound_reached");
    return false;
}
bool valid_id(const std::wstring& value){
    if(value.size()!=36)return false;
    for(std::size_t i=0;i<value.size();++i){
        const bool hyphen=i==8||i==13||i==18||i==23;
        if(hyphen){if(value[i]!=L'-')return false;}
        else if(!((value[i]>=L'0'&&value[i]<=L'9')||(value[i]>=L'a'&&value[i]<=L'f')))return false;
    }
    return value[14]==L'4'&&(value[19]==L'8'||value[19]==L'9'||value[19]==L'a'||value[19]==L'b');
}
}

int wmain(int argc,wchar_t** argv){
    // Never observe on default/invalid invocation. This binary is NOT RUN in the offline batch.
    if(argc!=6||std::wstring(argv[1])!=L"--observe"||std::wstring(argv[2])!=L"--out-dir"
            ||std::wstring(argv[4])!=L"--run-id"||!valid_id(argv[5])){
        std::cout<<"{\"observation_enabled\":false,\"scope\":\"rawinput-header-v1\"}\n";
        return argc==1?0:2;
    }
    try {
        const std::filesystem::path output=argv[3];
        if(!output.is_absolute()||!std::filesystem::is_directory(output))return 2;
        const std::wstring wide_id=argv[5];std::string run_id;
        for(wchar_t ch:wide_id)run_id.push_back(static_cast<char>(ch)); // Validated ASCII UUID only.
        FILETIME created{},exited{},kernel{},user{};
        if(!GetProcessTimes(GetCurrentProcess(),&created,&exited,&kernel,&user))return 2;
        const auto creation=(static_cast<std::uint64_t>(created.dwHighDateTime)<<32)|created.dwLowDateTime;
        const DWORD child_pid=GetCurrentProcessId();
        if(!write_new(output/L"begin.json",pf::begin_json(run_id,child_pid,creation)))return 2;
        const auto started=std::chrono::steady_clock::now();
        Context ctx;context=&ctx;
        HINSTANCE instance=GetModuleHandleW(nullptr);
        constexpr wchar_t class_name[]=L"PinfeatherRawHeaderProbeV1";
        WNDCLASSEXW spec{};spec.cbSize=sizeof(spec);spec.lpfnWndProc=procedure;spec.hInstance=instance;spec.lpszClassName=class_name;
        const bool class_created=RegisterClassExW(&spec)!=0;
        HWND window=nullptr;
        bool removed=false,drained=false,destroyed=false,class_released=false;
        std::uint64_t observation_ms=0;
        std::unique_ptr<pf::HeaderPort> port;
        if(!class_created)ctx.observation.fail("class_creation_failed");
        else {
            window=CreateWindowExW(0,class_name,L"",0,0,0,0,0,HWND_MESSAGE,nullptr,instance,nullptr);
            if(!window)ctx.observation.fail("window_creation_failed");
            else {
                pf::Api api{GetRegisteredRawInputDevices,RegisterRawInputDevices,GetRawInputData,DefWindowProcW,GetLastError};
                port=std::make_unique<pf::HeaderPort>(api,window,ctx.observation);ctx.port=port.get();
                pf::Outcome outcome=pf::Outcome::refused;
                ctx.proof_phase=pf::ProofPhase::subscribing;
                if(!ctx.stop&&!ctx.observation.unknown)outcome=port->subscribe_diagnostic();
                ctx.proof_phase=pf::ProofPhase::post_registration;
                ctx.capability=outcome==pf::Outcome::capability_only;
                ctx.ready=outcome==pf::Outcome::owned&&!ctx.stop&&!ctx.observation.unknown;
                NativeQueue queue;
                observation_ms=pf::run_observation(ctx,window,started,queue);
                removed=port->remove_owned();
                if(removed){ctx.proof_phase=pf::ProofPhase::draining;drained=drain(window,ctx);if(drained){ctx.cleanup_phase=true;destroyed=DestroyWindow(window)!=FALSE;}}
                if(!removed||!drained||!destroyed)ctx.observation.fail("cleanup_unconfirmed");
            }
            if(!window||destroyed)class_released=UnregisterClassW(class_name,instance)!=FALSE;
            if(!class_released)ctx.observation.fail("class_cleanup_unconfirmed");
        }
        context=nullptr;
        const bool valid=pf::recordable(ctx.observation,observation_ms,removed&&drained&&destroyed&&class_released);
        if(!write_new(output/L"result.json",pf::result_json(run_id,ctx.observation,observation_ms,
                     pf::Cleanup{removed,drained,destroyed,class_released})))return 2;
        const pf::RegistrationDiagnostics empty{};
        if(!write_new(output/L"diagnostics.json",pf::diagnostics_json(run_id,port?port->diagnostics():empty)))return 2;
        if(!write_new(output/L"capability.json",pf::capability_json(run_id,
                port?port->capability():pf::CapabilityRecording{},ctx.observation,observation_ms,
                port&&port->diagnostics().removal.attempted)))return 2;
        if(!port||!write_new(output/L"registration-proof.json",pf::registration_proof_json(ctx,*port,run_id,
                child_pid,creation,pf::Cleanup{removed,drained,destroyed,class_released})))return 2;
        return valid?0:2;
    }catch(...){context=nullptr;return 2;}
}
