#define main inherited_capability_suite_main
#include "test_capability.cpp"
#undef main
#include "probe_runtime.hpp"
#include <deque>

namespace {
struct Queue {
    pf::ProbeContext& ctx;HWND window;
    std::deque<MSG> messages;
    std::chrono::nanoseconds time{},dispatch_cost{};
    int pauses=0,dispatched=0;
    auto now(){return std::chrono::steady_clock::time_point(time);}
    bool peek(MSG* out,HWND){if(messages.empty())return false;*out=messages.front();messages.pop_front();return true;}
    void dispatch(MSG* message){++dispatched;pf::handle_message(&ctx,window,message->message,message->wParam,message->lParam,Fake::cleanup);time+=dispatch_cost;}
    void pause(){++pauses;time+=std::chrono::milliseconds(2);}
    void push(UINT message,WPARAM code=0){MSG item{};item.message=message;item.wParam=code;item.lParam=1;messages.push_back(item);}
};
struct World {
    Fake fake;pf::ProbeContext ctx;pf::HeaderPort port;Queue queue;
    World():port(fake.api(),fake.window,ctx.observation),queue{ctx,fake.window}{ctx.port=&port;}
    void enter(){require(port.subscribe_diagnostic()==pf::Outcome::capability_only,"runtime diagnostic entry");ctx.capability=true;}
    std::uint64_t run(){return pf::run_observation(ctx,fake.window,std::chrono::steady_clock::time_point{},queue);}
};
void runtime_cases(const std::string& only){
    if(only=="all"||only=="fatal"){
        World w;w.enter();w.fake.kind=RIM_TYPEMOUSE;w.queue.push(WM_INPUT,RIM_INPUTSINK);
        const auto ms=w.run();
        require(w.port.capability().fatal&&std::string_view(w.port.capability().termination)=="header_invalid","first fatal preserved");
        require(w.queue.pauses==0,"fatal must exit without post-failure pause");
        require(ms==0&&w.port.capability().header_invalid==1,"submillisecond fatal keeps real counters");
    }
    if(only=="all"||only=="bound"){
        World w;w.enter();w.ctx.observation.raw_messages=8191;w.ctx.observation.keyboard_packets=8191;
        w.port.capability().raw_messages=8191;w.port.capability().keyboard_packets=8191;
        w.queue.push(WM_INPUT,RIM_INPUTSINK);w.queue.push(WM_INPUT,RIM_INPUTSINK);w.run();
        require(w.ctx.observation.raw_messages==8192&&w.queue.dispatched==1,"raw bound checked before another message");
        require(std::string_view(w.port.capability().termination)=="queue_bound","raw bound fatal");
    }
    if(only=="all"||only=="deadline"){
        World w;w.enter();w.queue.dispatch_cost=std::chrono::milliseconds(1500);
        for(int i=0;i<3;++i)w.queue.push(WM_INPUT,RIM_INPUTSINK);
        w.run();require(w.queue.dispatched==2,"deadline checked within message batch");
    }
    if(only=="all"){
        {World w;w.enter();w.queue.push(WM_INPUT_DEVICE_CHANGE,GIDC_ARRIVAL);w.queue.push(WM_INPUT,RIM_INPUTSINK);
         w.queue.push(WM_INPUT,RIM_INPUT);w.queue.push(WM_INPUT_DEVICE_CHANGE,GIDC_REMOVAL);
         require(w.run()==2800,"natural window duration");
         const auto& cap=w.port.capability();
         require(!cap.fatal&&cap.raw_messages==2&&cap.keyboard_packets==2&&cap.foreground_cleanups==1,"normal real callback counters");
         require(cap.device_arrival==1&&cap.device_removal==1,"startup notifications retained");
         require(!w.ctx.observation.registration_verified&&w.ctx.observation.veto,"loop grants nothing");}
        for(UINT message:{static_cast<UINT>(WM_QUIT),static_cast<UINT>(WM_CLOSE),static_cast<UINT>(WM_DESTROY)}){
            World w;w.enter();w.queue.push(message);w.queue.push(WM_INPUT,RIM_INPUTSINK);w.run();
            const char* expected=message==WM_QUIT?"quit_requested":message==WM_CLOSE?"stop_requested":"window_destroyed";
            require(w.port.capability().fatal&&std::string_view(w.port.capability().termination)==expected,"stop code from real shared dispatch");
            require(w.fake.reads==0&&w.queue.pauses==0,"cancel terminal, no later input or wait");
            w.port.capability().note_stop("queue_bound");require(std::string_view(w.port.capability().termination)==expected,"first reason wins");
        }
        {World w;w.enter();w.queue.time=std::chrono::milliseconds(1801);w.queue.push(WM_INPUT,RIM_INPUTSINK);
         require(w.run()==0&&w.fake.reads==0,"startup timeout no observation");
         require(std::string_view(w.port.capability().termination)=="startup_window_insufficient","startup primary reason");}
        {World w;w.enter();for(int i=0;i<129;++i)w.queue.push(WM_INPUT,RIM_INPUTSINK);w.run();
         require(w.queue.dispatched==128&&w.queue.messages.size()==1,"batch cap stops exactly at 128");
         require(std::string_view(w.port.capability().termination)=="queue_bound","batch cap reason");}
        {World w;w.enter();w.queue.push(WM_INPUT_DEVICE_CHANGE,7);w.queue.push(WM_INPUT,RIM_INPUTSINK);w.run();
         require(w.port.capability().unknown_notifications==1&&w.fake.reads==0,"unknown notification terminal in callback");}
        {World w;w.enter();w.queue.push(WM_INPUT,7);w.run();
         require(std::string_view(w.port.capability().termination)=="unknown_input_code"&&w.fake.reads==0,"unknown raw code is terminal without header read");}
        {World w;w.ctx.port=nullptr;pf::handle_message(&w.ctx,w.fake.window,WM_INPUT,RIM_INPUT,1,Fake::cleanup);
         require(w.ctx.stop&&w.ctx.observation.veto&&w.fake.cleanups==1,"port-before-input failure still forwards foreground cleanup");
         require(w.run()==0&&w.queue.dispatched==0,"missing port cannot enter loop");}
        {World w;w.enter();w.ctx.stop=true;w.run();
         require(w.port.capability().fatal&&std::string_view(w.port.capability().termination)=="interrupted_before_observation","pre-loop interruption not natural completion");}
        {World w;w.fake.stored_flags=RIDEV_INPUTSINK|RIDEV_DEVNOTIFY;
         require(w.port.subscribe_diagnostic()==pf::Outcome::owned,"strict branch remains exact");w.ctx.ready=true;
         w.queue.push(WM_INPUT_DEVICE_CHANGE,GIDC_ARRIVAL);w.run();
         require(w.ctx.stop&&w.ctx.observation.unknown&&!w.port.capability().entered,"strict path still vetoes device changes");}
    }
}
int emit_runtime(const std::string& name,const std::string& id){
    World w;
    if(name=="not-entered")w.fake.entries={{1,6,RIDEV_INPUTSINK,reinterpret_cast<HWND>(9999)}};
    if(name=="unknown-flags")w.fake.stored_flags=0;
    if(name=="strict-owned")w.fake.stored_flags=RIDEV_INPUTSINK|RIDEV_DEVNOTIFY;
    const auto outcome=w.port.subscribe_diagnostic();
    w.ctx.capability=outcome==pf::Outcome::capability_only;w.ctx.ready=outcome==pf::Outcome::owned;
    if(name=="capability"){
        w.queue.push(WM_INPUT_DEVICE_CHANGE,GIDC_ARRIVAL);w.queue.push(WM_INPUT,RIM_INPUTSINK);
        w.queue.push(WM_INPUT,RIM_INPUT);w.queue.push(WM_INPUT_DEVICE_CHANGE,GIDC_REMOVAL);
    }else if(name=="bad-header"){
        w.fake.kind=RIM_TYPEMOUSE;w.queue.push(WM_INPUT,RIM_INPUTSINK);
    }else if(name=="unknown-notification")w.queue.push(WM_INPUT_DEVICE_CHANGE,7);
    else if(name=="startup-timeout")w.queue.time=std::chrono::milliseconds(1801);
    else require(name=="not-entered"||name=="unknown-flags"||name=="strict-owned","known runtime fixture");
    const auto ms=w.run();
    const bool removed=w.port.remove_owned();
    const auto cleanup=pf::Cleanup{removed,false,false,false};
    // Only fake registration removal was attempted; no drain/window/class cleanup is synthesized.
    std::cout<<"{\"synthetic_fixture\":true,\"begin\":"<<pf::begin_json(id,404,134374000000000003ULL)
             <<",\"result\":"<<pf::result_json(id,w.ctx.observation,ms,cleanup)
             <<",\"diagnostics\":"<<pf::diagnostics_json(id,w.port.diagnostics())
             <<",\"capability\":"<<pf::capability_json(id,w.port.capability(),w.ctx.observation,ms,w.port.diagnostics().removal.attempted)<<"}\n";
    return 0;
}
}
int main(int argc,char** argv){try{
    if(argc==4&&std::string_view(argv[1])=="--emit-fixture")return emit_runtime(argv[2],argv[3]);
    runtime_cases(argc>1?argv[1]:"all");
    std::cout<<"runtime assertions="<<assertions<<" fake_api_only=true\n";return 0;
}catch(const std::exception& e){std::cout<<e.what()<<"\n";return 1;}}
