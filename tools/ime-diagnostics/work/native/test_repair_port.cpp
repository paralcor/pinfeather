#include "evidence.hpp"
#include <iostream>
#include <stdexcept>
#include <vector>
#include <string>
namespace {
int checks=0;
void check(bool ok,const char* message){++checks;if(!ok)throw std::runtime_error(message);}
struct Fake {
    static Fake* self;
    HWND window=reinterpret_cast<HWND>(2001);
    std::vector<RAWINPUTDEVICE> entries,post;
    int inventory_calls=0,removes=0;
    Fake(){self=this;post={{1,6,RIDEV_INPUTSINK,window}};}
    static UINT WINAPI inventory(PRAWINPUTDEVICE out,PUINT count,UINT){
        auto& f=*self;++f.inventory_calls;
        if(!out){*count=static_cast<UINT>(f.entries.size());return 0;}
        check(*count>=f.entries.size(),"capacity");
        for(std::size_t i=0;i<f.entries.size();++i)out[i]=f.entries[i];
        return *count=static_cast<UINT>(f.entries.size());
    }
    static BOOL WINAPI registration(PCRAWINPUTDEVICE in,UINT,UINT){
        auto& f=*self;
        if(in->dwFlags==RIDEV_REMOVE){++f.removes;f.entries.clear();}
        else f.entries=f.post;
        return TRUE;
    }
    static UINT WINAPI header(HRAWINPUT,UINT,LPVOID,PUINT,UINT){throw std::runtime_error("unexpected header");}
    static LRESULT WINAPI cleanup(HWND,UINT,WPARAM,LPARAM){throw std::runtime_error("unexpected cleanup");}
    static DWORD WINAPI error(){return 0;}
    pf::Api api(){return {inventory,registration,header,cleanup,error};}
};
Fake* Fake::self=nullptr;
void entry_cases(){
    for(int conflict=0;conflict<3;++conflict){
        Fake f;
        if(conflict==0)f.post.push_back({1,6,RIDEV_INPUTSINK,f.window});
        if(conflict==1)f.post.push_back({1,0,RIDEV_PAGEONLY,nullptr});
        if(conflict==2)f.post.push_back({1,2,0,f.window});
        pf::Observation observation;pf::HeaderPort port(f.api(),f.window,observation);
        check(port.subscribe_diagnostic()==pf::Outcome::refused,"F1 trailing conflict must refuse capability");
        check(!port.capability().entered&&!observation.registration_verified,"F1 no upgrade");
    }
}
void cleanup_cases(){
    for(bool disappeared:{false,true}){
        Fake f;pf::Observation observation;pf::HeaderPort port(f.api(),f.window,observation);
        check(port.subscribe_diagnostic()==pf::Outcome::capability_only,"F2 enter measured shape");
        if(disappeared)f.entries.clear();else f.entries={{1,6,RIDEV_INPUTSINK|RIDEV_DEVNOTIFY,f.window}};
        const int before=f.inventory_calls;
        check(!port.remove_owned(),"F2 diagnostic cleanup must remain unproven");
        check(f.removes==0,"F2 diagnostic must never REMOVE even after flags change");
        check(f.inventory_calls==before,"F2 diagnostic must not start cleanup inventory");
        check(!port.diagnostics().stages[2].attempted&&!port.diagnostics().removal.attempted,"F2 no cleanup claims");
    }
}
}
int main(int argc,char** argv){try{
    if(argc==1||std::string(argv[1])=="entry")entry_cases();
    if(argc==1||std::string(argv[1])=="cleanup")cleanup_cases();
    std::cout<<"repair_port checks="<<checks<<" fake_api_only=true\n";return 0;
}catch(const std::exception& e){std::cout<<e.what()<<"\n";return 1;}}
