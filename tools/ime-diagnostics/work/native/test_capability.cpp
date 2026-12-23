// Capability-only diagnostic tests. Fake API only: no window, no registration, no input.
#include <string_view>
#include <cstdint>
#include <iostream>
#include <stdexcept>
#include <string>
#include <vector>
#include "evidence.hpp"

namespace {
int assertions=0;
void require(bool condition,const char* label){++assertions;if(!condition)throw std::runtime_error(label);}

struct Fake {
    static Fake* current;
    std::vector<RAWINPUTDEVICE> entries;
    HWND window=reinterpret_cast<HWND>(2001);
    std::uint32_t stored_flags=RIDEV_INPUTSINK;
    HWND stored_target=reinterpret_cast<HWND>(2001);
    bool register_ok=true,register_effect=false,remove_ok=true;
    UINT copied=sizeof(RAWINPUTHEADER),reported=sizeof(RAWINPUTHEADER),kind=RIM_TYPEKEYBOARD,
         packet=sizeof(RAWINPUTHEADER)+16;
    DWORD error=ERROR_SUCCESS;
    int adds=0,removes=0,reads=0,cleanups=0;
    Fake(){current=this;}
    static UINT WINAPI inventory(PRAWINPUTDEVICE data,PUINT count,UINT size){
        auto& f=*current;require(size==sizeof(RAWINPUTDEVICE),"registration ABI size");
        if(!data){*count=static_cast<UINT>(f.entries.size());
            f.error=ERROR_INSUFFICIENT_BUFFER;return f.entries.empty()?0:static_cast<UINT>(-1);}
        require(*count>=f.entries.size(),"bounded inventory capacity");
        for(std::size_t i=0;i<f.entries.size();++i)data[i]=f.entries[i];
        *count=static_cast<UINT>(f.entries.size());return *count;
    }
    static BOOL WINAPI registration(PCRAWINPUTDEVICE data,UINT count,UINT size){
        auto& f=*current;require(count==1&&size==sizeof(RAWINPUTDEVICE),"one registration ABI");
        require(data[0].usUsagePage==1&&data[0].usUsage==6,"keyboard usage only");
        if(data[0].dwFlags==RIDEV_REMOVE){++f.removes;require(data[0].hwndTarget==nullptr,"remove target must be null");
            if(f.remove_ok)f.entries.clear();return f.remove_ok?TRUE:FALSE;}
        ++f.adds;
        require(data[0].dwFlags==(RIDEV_INPUTSINK|RIDEV_DEVNOTIFY),"request flags unchanged");
        require(data[0].hwndTarget==f.window,"registration owned window");
        RAWINPUTDEVICE stored=data[0];
        stored.dwFlags=f.stored_flags;stored.hwndTarget=f.stored_target;
        if(f.register_ok||f.register_effect)f.entries={stored};
        return f.register_ok?TRUE:FALSE;
    }
    static UINT WINAPI header(HRAWINPUT,UINT command,LPVOID data,PUINT size,UINT header_size){
        auto& f=*current;++f.reads;
        require(command==RID_HEADER,"RID_HEADER only");
        require(data&&*size==sizeof(RAWINPUTHEADER)&&header_size==sizeof(RAWINPUTHEADER),"fixed header buffer ABI");
        auto* h=static_cast<RAWINPUTHEADER*>(data);h->dwType=f.kind;h->dwSize=f.packet;
        h->hDevice=reinterpret_cast<HANDLE>(0x12345678);h->wParam=1;
        *size=f.reported;return f.copied;
    }
    static LRESULT WINAPI cleanup(HWND window,UINT message,WPARAM code,LPARAM){
        auto& f=*current;++f.cleanups;
        require(window==f.window&&message==WM_INPUT&&code==RIM_INPUT,"foreground cleanup exact message");return 0;}
    static DWORD WINAPI last_error(){return current->error;}
    pf::Api api(){return {inventory,registration,header,cleanup,last_error};}
};
Fake* Fake::current=nullptr;

// One measured-shape world: registration succeeds, readback is 0x0100, target matches.
struct CapabilityWorld {
    Fake fake;pf::Observation observation;pf::HeaderPort port;
    CapabilityWorld():port(fake.api(),fake.window,observation){}
};
int gidc_arrival(){return GIDC_ARRIVAL;}
int gidc_removal(){return GIDC_REMOVAL;}

void state_cases(){
    {CapabilityWorld w;
     require(w.port.subscribe_diagnostic()==pf::Outcome::capability_only,"measured mismatch enters capability");
     require(!w.observation.registration_verified,"capability is not registration_verified");
     require(w.observation.veto&&w.observation.unknown,"capability keeps veto and unknown");
     require(std::string_view(w.observation.reason)=="registration_unverified","capability keeps reason");
     require(w.port.capability().entered,"capability recorded as entered");
     require(w.port.capability().observed_flags&&*w.port.capability().observed_flags==RIDEV_INPUTSINK,
             "capability records measured flags");
     require(w.port.capability().denial_reason&&std::string_view(w.port.capability().denial_reason)=="keyboard_flags_mismatch","capability denial detail");
     require(std::string_view(w.port.capability().termination)=="not_entered","capability not terminated yet");
     require(!w.port.capability().fatal,"capability entry is not fatal");
     require(w.fake.adds==1&&w.fake.removes==0,"capability did not remove");}
    {CapabilityWorld w;w.fake.stored_flags=RIDEV_INPUTSINK|RIDEV_DEVNOTIFY;
     require(w.port.subscribe_diagnostic()==pf::Outcome::owned,"exact readback stays owned");
     require(w.observation.registration_verified,"owned still verified");
     require(!w.port.capability().entered,"owned does not enter capability");}
    {CapabilityWorld w;w.fake.stored_flags=RIDEV_INPUTSINK|RIDEV_DEVNOTIFY|RIDEV_NOLEGACY;
     require(w.port.subscribe_diagnostic()==pf::Outcome::refused,"unexpected flags refused");
     require(!w.port.capability().entered&&!w.observation.registration_verified,"unexpected flags not capability");
     require(w.port.capability().denial_reason&&std::string_view(w.port.capability().denial_reason)=="flags_shape_unknown","unexpected flags reason");}
    {CapabilityWorld w;w.fake.entries={{1,6,RIDEV_INPUTSINK,reinterpret_cast<HWND>(9999)}};
     require(w.port.subscribe_diagnostic()==pf::Outcome::refused,"foreign registration refused");
     require(w.fake.adds==0,"foreign registration never registered");
     require(w.port.capability().denial_reason&&std::string_view(w.port.capability().denial_reason)=="pre_registration_not_empty","foreign reason");}
    {CapabilityWorld w;w.fake.stored_target=reinterpret_cast<HWND>(9999);
     require(w.port.subscribe_diagnostic()==pf::Outcome::refused,"target mismatch refused");
     require(!w.port.capability().entered,"target mismatch not capability");}
    {CapabilityWorld w;w.fake.register_ok=false;w.fake.register_effect=true;
     w.fake.stored_flags=RIDEV_INPUTSINK|RIDEV_DEVNOTIFY;
     require(w.port.subscribe_diagnostic()==pf::Outcome::refused,"failed registration refused");
     require(w.port.capability().denial_reason&&std::string_view(w.port.capability().denial_reason)=="registration_failed","failed registration reason");
     require(w.port.remove_owned()&&w.fake.removes==1,"failed registration cleans partial effect");}
    {CapabilityWorld w;
     require(!w.port.subscribe(),"subscribe alias still refuses measured mismatch");
     require(!w.observation.registration_verified,"subscribed alias grants nothing");}
}

void input_cases(){
    {CapabilityWorld w;require(w.port.subscribe_diagnostic()==pf::Outcome::capability_only,"capability before input");
     w.port.consume(RIM_INPUT,reinterpret_cast<HRAWINPUT>(1),false,true);
     require(w.observation.keyboard_packets==1&&w.fake.reads==1,"capability reads RID_HEADER only");
     require(w.port.capability().keyboard_packets==1&&w.port.capability().raw_messages==1,"capability counts packet");
     require(!w.port.capability().fatal&&std::string_view(w.port.capability().termination)=="not_entered",
             "valid header does not terminate");
     require(w.fake.cleanups==1&&w.port.capability().foreground_cleanups==1,"capability forwards RIM_INPUT cleanup");
     require(!w.observation.registration_verified,"input does not grant verification");}
    {CapabilityWorld w;require(w.port.subscribe_diagnostic()==pf::Outcome::capability_only,"capability before sink input");
     w.port.consume(RIM_INPUTSINK,reinterpret_cast<HRAWINPUT>(1),false,true);
     require(w.port.capability().keyboard_packets==1&&w.fake.cleanups==0,"sink input counted without cleanup");}
    for(int fault=0;fault<5;++fault){
        CapabilityWorld w;require(w.port.subscribe_diagnostic()==pf::Outcome::capability_only,"capability before fault");
        if(fault==0)w.fake.copied=static_cast<UINT>(-1);
        if(fault==1)--w.fake.reported;
        if(fault==2)--w.fake.copied;
        if(fault==3)w.fake.kind=RIM_TYPEMOUSE;
        if(fault==4)w.fake.packet=1;
        w.port.consume(RIM_INPUT,reinterpret_cast<HRAWINPUT>(1),false,true);
        require(w.port.capability().header_invalid==1,"bad header counted invalid");
        require(w.port.capability().keyboard_packets==0,"bad header grants no packet");
        require(w.port.capability().fatal,"bad header is fatal");
        require(std::string_view(w.port.capability().termination)=="header_invalid","bad header termination code");}
}

void device_cases(){
    {CapabilityWorld w;require(w.port.subscribe_diagnostic()==pf::Outcome::capability_only,"capability before arrival");
     w.port.note_device_change(static_cast<WPARAM>(gidc_arrival()));
     require(w.port.capability().device_change_messages==1&&w.port.capability().device_arrival==1,
             "arrival counted");
     require(w.port.capability().device_removal==0&&!w.port.capability().fatal,"arrival is not fatal");
     require(!w.observation.registration_verified,"arrival grants nothing");}
    {CapabilityWorld w;require(w.port.subscribe_diagnostic()==pf::Outcome::capability_only,"capability before removal");
     w.port.note_device_change(static_cast<WPARAM>(gidc_removal()));
     require(w.port.capability().device_change_messages==1&&w.port.capability().device_removal==1,
             "removal counted");
     require(w.port.capability().device_arrival==0&&!w.port.capability().fatal,"removal is not fatal");}
    {CapabilityWorld w;require(w.port.subscribe_diagnostic()==pf::Outcome::capability_only,"capability before unknown");
     w.port.note_device_change(static_cast<WPARAM>(7));
     require(w.port.capability().unknown_notifications==1,"unknown category counted");
     require(w.port.capability().device_change_messages==1,"unknown category is a device change message");
     require(w.port.capability().device_arrival==0&&w.port.capability().device_removal==0,"unknown category not classified");
     require(w.port.capability().fatal&&std::string_view(w.port.capability().termination)=="unknown_notification",
             "unknown category is fatal");}
    {CapabilityWorld w;require(w.port.subscribe_diagnostic()==pf::Outcome::capability_only,"capability before stops");
     w.port.capability().note_stop("header_invalid");
     w.port.capability().note_stop("queue_bound");
     require(std::string_view(w.port.capability().termination)=="header_invalid","first stop reason wins");}
    {CapabilityWorld w;w.port.note_device_change(static_cast<WPARAM>(gidc_arrival()));
     require(w.port.capability().device_change_messages==0,"no device counting outside the capability state");}
}

void serializer_cases(){
    CapabilityWorld w;
    require(w.port.subscribe_diagnostic()==pf::Outcome::capability_only,"capability before serialization");
    w.port.consume(RIM_INPUT,reinterpret_cast<HRAWINPUT>(1),false,true);
    w.port.note_device_change(static_cast<WPARAM>(gidc_arrival()));
    w.port.capability().note_stop("queue_bound");
    const std::string json=pf::capability_json("0123456789abcdef0123456789abcdef",
        w.port.capability(),w.observation,1500,false);
    require(json.size()<=4096,"capability sidecar bounded");
    const auto has=[&](const char* needle){return json.find(needle)!=std::string::npos;};
    require(has("\"schema_version\":4"),"schema version 4");
    require(has("\"scope\":\"rawinput-capability-diagnosis-v4\""),"capability scope");
    require(has("\"mode\":\"capability_only\""),"capability mode serialized");
    require(has("\"observed_keyboard_flags\":256"),"measured flags serialized");
    require(has("\"registration_verified\":false"),"permission stays false");
    require(has("\"automatic_paste_allowed\":false"),"paste stays disallowed");
    require(has("\"ime_judgement\":\"none\""),"ime judgement stays none");
    require(has("\"code\":\"queue_bound\",\"fatal\":true"),"termination serialized");
    require(has("\"removal\":{\"attempted\":false,\"reason\":\"ownership_unproven\"}"),"removal not attempted");
    // The serializer must report the state it was given. A hardcoded false would hide an upgrade.
    CapabilityWorld owned_world;
    owned_world.fake.stored_flags=RIDEV_INPUTSINK|RIDEV_DEVNOTIFY;
    require(owned_world.port.subscribe_diagnostic()==pf::Outcome::owned,"owned before serializer");
    const std::string owned=pf::capability_json("0123456789abcdef0123456789abcdef",
        owned_world.port.capability(),owned_world.observation,1200,false);
    require(owned.find("\"registration_verified\":true")!=std::string::npos,
            "serializer reflects real state, not a constant");
}

}

int main(int argc,char** argv){
    try{
        state_cases();input_cases();device_cases();serializer_cases();
        std::cout<<"{\"fake_api_only\":true,\"assertions\":"<<assertions<<",\"native_input_calls\":0}\n";
        return 0;
    }catch(const std::exception& e){
        std::cout<<"offline assertion failed: "<<e.what()<<"\n";return 1;
    }
}
