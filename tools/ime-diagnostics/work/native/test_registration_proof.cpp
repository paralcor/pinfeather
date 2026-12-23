#define main inherited_capability_main
#include "test_capability.cpp"
#undef main
#include "registration_proof.hpp"
#include <deque>

namespace {
pf::ProbeContext* subscribing_context=nullptr;
bool trailing_entries=false;
BOOL WINAPI instrumented_registration(PCRAWINPUTDEVICE data,UINT count,UINT size){
    const auto result=Fake::registration(data,count,size);
    if(data->dwFlags!=RIDEV_REMOVE){
        if(trailing_entries)for(int i=0;i<5;++i)Fake::current->entries.push_back({2,static_cast<USHORT>(i+1),0,nullptr});
        if(subscribing_context)pf::handle_message(subscribing_context,Fake::current->window,WM_INPUT_DEVICE_CHANGE,GIDC_ARRIVAL,1,Fake::cleanup);
    }
    return result;
}
pf::Api instrumented_api(Fake& fake,HWND window){fake.window=window;fake.stored_target=window;auto api=fake.api();api.registration=instrumented_registration;return api;}
struct ProofQueue {
    pf::ProbeContext& ctx;HWND window;std::deque<MSG> messages;
    std::chrono::nanoseconds time{};int pauses=0;
    bool late=false;
    auto now(){return std::chrono::steady_clock::time_point(time);}
    bool peek(MSG* out,HWND){if(messages.empty())return false;*out=messages.front();messages.pop_front();return true;}
    void dispatch(MSG* message){pf::handle_message(&ctx,window,message->message,message->wParam,message->lParam,Fake::cleanup);}
    void push(UINT message,WPARAM code){MSG item{};item.message=message;item.wParam=code;item.lParam=1;messages.push_back(item);}
    void pause(){++pauses;time+=std::chrono::milliseconds(2);if(late&&pauses==500)push(WM_INPUT_DEVICE_CHANGE,GIDC_ARRIVAL);}
};
struct ProofWorld {
    Fake fake;pf::ProbeContext ctx;pf::HeaderPort port;ProofQueue queue;
    explicit ProofWorld(HWND window=reinterpret_cast<HWND>(2001)):port(instrumented_api(fake,window),window,ctx.observation),queue{ctx,window}{ctx.port=&port;}
    pf::Outcome enter(){ctx.proof_phase=pf::ProofPhase::subscribing;auto outcome=pf::Outcome::refused;
        if(!ctx.stop&&!ctx.observation.unknown)outcome=port.subscribe_diagnostic();
        ctx.proof_phase=pf::ProofPhase::post_registration;ctx.capability=outcome==pf::Outcome::capability_only;
        ctx.ready=outcome==pf::Outcome::owned&&!ctx.stop&&!ctx.observation.unknown;return outcome;}
    std::uint64_t run(){return pf::run_observation(ctx,fake.window,std::chrono::steady_clock::time_point{},queue);}
};

std::string fixture(const std::string& name,const std::string& id){
    ProofWorld w;
    trailing_entries=name=="truncated";subscribing_context=name=="subscribing"?&w.ctx:nullptr;
    if(name=="startup"){w.ctx.port=nullptr;pf::handle_message(&w.ctx,w.fake.window,WM_INPUT_DEVICE_CHANGE,GIDC_ARRIVAL,1,Fake::cleanup);w.ctx.port=&w.port;}
    if(name=="replacement"||name=="remove-failed")w.fake.stored_flags=RIDEV_INPUTSINK|RIDEV_DEVNOTIFY;
    const auto outcome=w.enter();
    if(name=="normal")w.queue.push(WM_INPUT_DEVICE_CHANGE,GIDC_ARRIVAL);
    if(name=="unknown")w.queue.push(WM_INPUT_DEVICE_CHANGE,7);
    if(name=="late")w.queue.late=true;
    if(name=="unknown-first"){
        w.queue.push(WM_INPUT_DEVICE_CHANGE,7);w.queue.push(WM_INPUT_DEVICE_CHANGE,GIDC_ARRIVAL);
    }
    const auto ms=w.run();
    if(name=="draining"||name=="cleanup"){
        w.ctx.proof_phase=name=="draining"?pf::ProofPhase::draining:pf::ProofPhase::cleanup;
        pf::handle_message(&w.ctx,w.fake.window,WM_INPUT_DEVICE_CHANGE,GIDC_ARRIVAL,1,Fake::cleanup);
    }
    if(name=="replacement")w.fake.entries={{1,6,RIDEV_INPUTSINK|RIDEV_DEVNOTIFY,reinterpret_cast<HWND>(9999)}};
    if(name=="remove-failed")w.fake.remove_ok=false;
    const bool removed=w.port.remove_owned();
    const pf::Cleanup cleanup{removed,false,false,false};
    require(name!="replacement"||(!removed&&w.fake.removes==0),"replacement must not REMOVE foreign registration");
    require(name!="remove-failed"||(!removed&&w.fake.removes==1),"failed REMOVE remains unconfirmed");
    const auto proof=pf::registration_proof_json(w.ctx,w.port,id,404,134374000000000003ULL,cleanup);
    require(proof.size()<=4096,"proof producer must fit 4 KiB");
    require(proof.find("\"scope\":\"rawinput-registration-proof-v1\"")!=std::string::npos,"missing registration proof scope");
    require(proof.find("\"request\":[1,6,8448,\"2001\"]")!=std::string::npos||outcome==pf::Outcome::refused,"missing actual request tuple");
    return "{\"synthetic_fixture\":true,\"begin\":"+pf::begin_json(id,404,134374000000000003ULL)
        +",\"result\":"+pf::result_json(id,w.ctx.observation,ms,cleanup)
        +",\"diagnostics\":"+pf::diagnostics_json(id,w.port.diagnostics())
        +",\"capability\":"+pf::capability_json(id,w.port.capability(),w.ctx.observation,ms,w.port.diagnostics().removal.attempted)
        +",\"proof\":"+proof+"}";
}
}
int main(int argc,char** argv){try{
    const std::string id="00000000-0000-4000-8000-000000000001";
    if(argc==3&&std::string_view(argv[1])=="--fixture"){std::cout<<fixture(argv[2],id)<<"\n";return 0;}
    for(const auto* name:{"normal","startup","subscribing","unknown","late","cleanup","draining","unknown-first","replacement","remove-failed","truncated"})fixture(name,id);
    trailing_entries=false;subscribing_context=nullptr;
    ProofWorld maximum(reinterpret_cast<HWND>(static_cast<std::uintptr_t>(UINT64_MAX)));maximum.enter();maximum.fake.entries.clear();
    for(int i=0;i<4;++i)maximum.fake.entries.push_back({65535,65535,0xffffffff,reinterpret_cast<HWND>(static_cast<std::uintptr_t>(UINT64_MAX))});
    for(const auto stage:{pf::InventoryStage::pre_registration,pf::InventoryStage::post_registration,pf::InventoryStage::pre_removal,pf::InventoryStage::post_removal})maximum.port.inspect(stage);
    for(auto& phase:maximum.ctx.notification_dispatch)for(auto& count:phase)count=UINT64_MAX;
    for(auto& count:maximum.ctx.capability_dispatch)count=UINT64_MAX;
    const auto max_json=pf::registration_proof_json(maximum.ctx,maximum.port,id,UINT32_MAX,UINT64_MAX,{});
    require(max_json.size()<=4096,"maximum-width retained snapshots must fit 4 KiB");
    maximum.ctx.observation.registration_verified=true;maximum.ctx.observation.veto=false;
    const auto upgraded=pf::registration_proof_json(maximum.ctx,maximum.port,id,404,134374000000000003ULL,{});
    require(upgraded.find("\"registration_verified\":true")!=std::string::npos&&upgraded.find("\"veto_latched\":false")!=std::string::npos,"proof must not hide an upgraded state with constants");
    std::cout<<"maximum_proof_bytes="<<max_json.size()<<"\n";
    std::cout<<"registration_proof fake_api_only=true assertions="<<assertions<<"\n";return 0;
}catch(const std::exception& error){std::cout<<error.what()<<"\n";return 1;}}
