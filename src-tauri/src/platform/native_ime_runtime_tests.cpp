#include "native_ime_runtime.h"
#ifdef PF_TEST_FIXTURES
#include <cstring>
#include <new>
#include <algorithm>
#include <vector>

namespace {
using namespace pf_ime;
Claim fixture_claim(){Claim c;c.build.fill(160);c.helper.fill(17);c.tag.fill(34);c.identity={11,22,33,44,55,66,77};c.identity.nonce.fill(68);c.identity.dll_hash.fill(85);c.pipe=L"\\\\.\\pipe\\Pinfeather.IME.synthetic";c.map_namespace=L"Local\\Pinfeather.IME.Revoke.synthetic.";return c;}
struct Fake final:Kernel {
    unsigned scenario=0,claims=0,roots=0,dispatchers=0,workers=0,disposed=0,order=0,errors=0;
    bool peer=true,alive=true;std::uint64_t clock=100;Cell storage{};CellOwner* current=nullptr;
    void* fixture=pf_tsf_fixture_create(0);Runtime* runtime=nullptr;
    explicit Fake(unsigned s):scenario(s){if(s==9){pf_tsf_fixture_destroy(fixture);fixture=pf_tsf_fixture_create(28);}}
    bool open_claim(Claim& c,const Id& tag)override{if(scenario==1||tag!=fixture_claim().tag)return false;if(order!=0)++errors;order=1;c=fixture_claim();++claims;return true;}
    bool root_hold()override{if(order!=1)++errors;order=2;if(scenario==2)return false;++roots;return true;}
    bool dispatcher_start(Runtime* r)override{if(order!=2)++errors;order=3;if(scenario==3)return false;runtime=r;++dispatchers;return true;}
    bool worker_start(Runtime*)override{if(order!=3)++errors;order=4;if(scenario==4)return false;++workers;return true;}
    bool peer_parent(const Identity&)override{return peer;}
    bool parent_alive()override{return alive;}
    std::uint64_t now_ms()override{return clock;}
    CellOwner* open_cell(const Claim& c,std::uint64_t binding)override{if(scenario==7)return nullptr;initialize_cell(storage,c,binding);current=new(std::nothrow) CellOwner(&storage,this,[](void* p,Cell*){++static_cast<Fake*>(p)->disposed;static_cast<Fake*>(p)->current=nullptr;});return current;}
    pf_tsf::Reader* make_reader(CellOwner* cell)override{return pf_tsf_fixture_reader(fixture,cell);}
    bool wake_actor()override{return true;}
    void wake_worker()override{}
    bool dispatcher_stop()override{if(dispatchers)--dispatchers;return true;}
    void worker_stop()override{if(workers)--workers;}
    bool finish(){return pf_tsf_fixture_destroy(fixture);}
};
Frame frame(Kind k){Frame f;auto c=fixture_claim();f.kind=k;f.build=c.build;f.helper=c.helper;return f;}
bool authenticate(Runtime& r,Fake& k){
    auto hello=frame(Kind::Hello);hello.size=104;encode_identity(fixture_claim().identity,hello.payload.data());
    if(k.scenario==5)hello.payload[40]^=1;if(k.scenario==6)k.peer=false;
    bool accepted=r.receive(hello);r.actor_step();Frame ack;return accepted&&r.outgoing(ack)&&ack.kind==Kind::HelloAck;
}
bool bind(Runtime& r){auto f=frame(Kind::Bind);f.binding=2;bool accepted=r.receive(f);r.actor_step();Frame reply;return accepted&&r.outgoing(reply)&&reply.kind==Kind::Bound;}
Frame request(){auto f=frame(Kind::Snapshot);f.binding=2;f.request=4;f.subject.fill(34);f.stage=3;f.remaining_ms=1000;return f;}
struct Report {std::uint32_t failed,phase,claims,roots,dispatchers,workers,core_clean,disposed,frame_size;std::uint8_t bytes[4096];};
static_assert(sizeof(Report)==4132);
struct Driver {Fake kernel;Runtime runtime;explicit Driver():kernel(0),runtime(kernel){}};
}
extern "C" bool pf_ime_test_wire(const std::uint8_t* in,unsigned size,std::uint8_t* out,unsigned* out_size){
    if(!out_size)return false;Frame frame;if(!decode_frame(in,size,frame))return false;return encode_frame(frame,out,*out_size);
}
extern "C" bool pf_ime_runtime_case(unsigned scenario,Report* report){
    if(!report||scenario>12)return false;*report={};auto k=new(std::nothrow) Fake(scenario);if(!k||!k->fixture){delete k;return false;}
    auto runtime=new(std::nothrow) Runtime(*k);if(!runtime){k->finish();delete k;return false;}
    auto check=[&](bool good,unsigned bit){if(!good)report->failed|=bit;};
    bool started=runtime->bootstrap(fixture_claim().tag);
    if(scenario>=1&&scenario<=4){check(!started,1);check(k->claims==(scenario==1?0u:1u),2);check(k->roots==(scenario<=2?0u:1u),4);}
    else{
        check(started,8);
        if(started){
            check(!runtime->bootstrap(fixture_claim().tag),16);bool auth=authenticate(*runtime,*k);
            if(scenario==5||scenario==6)check(!auth,32);
            else if(auth){
                bool bound=bind(*runtime);if(scenario==7)check(!bound,64);else check(bound,128);
                if(bound){
                    if(scenario==8)pf_tsf_fixture_event(k->fixture,7);
                    if(scenario==10)pf_tsf_fixture_fail_stop(k->fixture,true);
                    if(scenario==11){runtime->disconnect();check(k->current&&k->current->version()==0,256);}
                    if(scenario==12){auto f=request();for(unsigned i=0;i<10;++i)runtime->receive(f);check(k->current&&k->current->version()==0,512);}
                    if(scenario!=11&&scenario!=12)runtime->receive(request());
                    runtime->actor_step();Frame reply;bool found=false;
                    while(runtime->outgoing(reply))if(reply.kind==Kind::Result){found=true;unsigned size=4096;check(encode_frame(reply,report->bytes,size),1024);report->frame_size=size;check(reply.state==(scenario==9?0u:2u),2048);}
                    if(scenario!=11&&scenario!=12)check(found,4096);
                    auto stop=frame(Kind::StopLease);stop.binding=2;runtime->receive(stop);runtime->actor_step();
                    if(scenario==10){check(runtime->phase()==Phase::RetainedBlocked&&k->current&&k->current->version()==0,8192);pf_tsf_fixture_fail_stop(k->fixture,false);runtime->receive(stop);runtime->actor_step();}
                    if(k->current)check(k->current->version()==0,16384);
                }
            }
            auto stop=frame(Kind::StopService);runtime->receive(stop);runtime->actor_step();
        }
    }
    report->phase=unsigned(runtime->phase());report->claims=k->claims;report->roots=k->roots;report->dispatchers=k->dispatchers;report->workers=k->workers;
    check(k->errors==0,32768);delete runtime;report->disposed=k->disposed;report->core_clean=k->finish();check(report->core_clean!=0,65536);delete k;return true;
}
extern "C" void* pf_ime_synthetic_open(){
    auto driver=new(std::nothrow) Driver;if(!driver||!driver->kernel.fixture){delete driver;return nullptr;}
    if(!driver->runtime.bootstrap(fixture_claim().tag)){driver->kernel.finish();delete driver;return nullptr;}return driver;
}
extern "C" bool pf_ime_synthetic_send(void* opaque,const std::uint8_t* bytes,unsigned size){
    auto driver=static_cast<Driver*>(opaque);Frame f;if(!driver||!decode_frame(bytes,size,f))return false;
    bool accepted=driver->runtime.receive(f);driver->runtime.actor_step();return accepted;
}
extern "C" bool pf_ime_synthetic_receive(void* opaque,std::uint8_t* bytes,unsigned* size){
    auto driver=static_cast<Driver*>(opaque);Frame f;return driver&&size&&driver->runtime.outgoing(f)&&encode_frame(f,bytes,*size);
}
extern "C" void* pf_ime_synthetic_cell(void* opaque,std::uint64_t binding){
    auto driver=static_cast<Driver*>(opaque);auto owner=driver?driver->kernel.current:nullptr;
    if(!owner||owner->storage()->binding!=binding)return nullptr;owner->retain();return owner;
}
extern "C" void pf_ime_synthetic_event(void* opaque,unsigned kind){auto d=static_cast<Driver*>(opaque);if(d)pf_tsf_fixture_event(d->kernel.fixture,kind);}
extern "C" void pf_ime_synthetic_retire(void* opaque){auto d=static_cast<Driver*>(opaque);if(d){auto f=frame(Kind::StopService);d->runtime.receive(f);d->runtime.actor_step();}}
extern "C" bool pf_ime_synthetic_ready(void* opaque){auto d=static_cast<Driver*>(opaque);return d&&!d->kernel.current&&(d->runtime.phase()==Phase::Authenticated||d->runtime.phase()==Phase::Idle);}
extern "C" bool pf_ime_synthetic_stop_lease(void* opaque,std::uint64_t binding){
    auto d=static_cast<Driver*>(opaque);if(!d)return false;auto f=frame(Kind::StopLease);f.binding=binding;d->runtime.receive(f);d->runtime.actor_step();
    Frame ack;while(d->runtime.outgoing(ack))if(ack.kind==Kind::LeaseStopped&&ack.binding==binding&&ack.size==8&&ack.payload[0]==3)return true;return false;
}
extern "C" bool pf_ime_synthetic_close(void* opaque){
    auto d=static_cast<Driver*>(opaque);if(!d)return true;pf_ime_synthetic_retire(d);
    if(d->kernel.current||!d->kernel.finish())return false;d->kernel.fixture=nullptr;delete d;return true;
}
extern "C" unsigned pf_ime_parent_retirement(unsigned scenario){
    if(scenario>2)return UINT32_MAX;Driver driver;unsigned failures=0;
    if(!driver.runtime.bootstrap(fixture_claim().tag)||!authenticate(driver.runtime,driver.kernel)||!bind(driver.runtime))return UINT32_MAX;
    struct Ops final:ParentOps {
        Runtime& runtime;Parent* parent=nullptr;unsigned signals=0,cancels=0,closes=0,unhooks=0;bool locked_disposal=false;
        explicit Ops(Runtime& r):runtime(r){}
        void signal(HANDLE)override{++signals;}
        void cancel(HANDLE)override{++cancels;}
        void close(HANDLE)override{++closes;if(!test_parent_locks_available(parent))locked_disposal=true;runtime.disconnect();runtime.actor_step();}
        bool unhook(HHOOK)override{++unhooks;return true;}
    } ops(driver.runtime);
    auto view=driver.kernel.current;view->retain();auto parent=test_parent(ops,view);ops.parent=parent;
    if(scenario&&!test_parent_hold_io(parent))failures|=1;
    parent_retire(parent);if(view->version()!=0)failures|=2;
    if(scenario){
        if(ops.closes||driver.runtime.phase()!=Phase::Observing)failures|=4;
        if(test_parent_handoff(parent,scenario==1))failures|=8;
    }
    if(ops.closes!=1||test_parent_pipe_open(parent)||driver.runtime.phase()!=Phase::Retired)failures|=16;
    parent_retire(parent);if(ops.closes!=1||ops.unhooks!=1)failures|=32;
    if(driver.kernel.disposed!=0||driver.kernel.roots!=1)failures|=64;
    if(ops.locked_disposal||ops.cancels!=1)failures|=256;
    // Teardown is independent of the assertions, so a red test retains no fake COM.
    driver.runtime.disconnect();driver.runtime.actor_step();test_parent_destroy(parent);view->release();
    if(driver.kernel.disposed!=1||!driver.kernel.finish())failures|=128;return failures;
}
extern "C" LRESULT CALLBACK PinfeatherImeGetMsgProc(int,WPARAM,LPARAM);
extern "C" unsigned pf_ime_runtime_contract(unsigned scenario){
    unsigned failures=0;auto check=[&](bool value,unsigned bit){if(!value)failures|=bit;};
    if(scenario==0){
        auto c=fixture_claim();alignas(8) std::uint8_t bytes[4096];unsigned size=4096;check(encode_claim(c,bytes,size),1);Claim parsed;
        check(decode_claim(bytes,size,parsed)&&parsed.tag==c.tag&&parsed.pipe==c.pipe,2);
        for(auto index:{0,8,12,14,168,172}){auto saved=bytes[index];bytes[index]=255;check(!decode_claim(bytes,size,parsed),4);bytes[index]=saved;}
        check(!decode_claim(bytes,size-1,parsed),8);auto name=claim_name(22,66,33,77);c.build.fill(99);c.tag.fill(88);
        check(name==claim_name(c.identity.target,c.identity.target_created,c.identity.tid,c.identity.thread_created),16);
        Queue queue;Frame f;for(unsigned i=0;i<8;++i){f.request=i;check(queue.push(f),32);}check(!queue.push(f),64);
        for(unsigned i=0;i<8;++i){check(queue.pop(f)&&f.request==i,128);}check(!queue.pop(f),256);return failures;
    }
    if(scenario==1){
        Fake k(0);Runtime runtime(k);struct Route {Runtime* runtime;unsigned calls=0,starts=0;};Route route{&runtime};
        HookOps ops{&route,WM_APP+1457,[](void* p,int,WPARAM,LPARAM)->LRESULT{++static_cast<Route*>(p)->calls;return 777;},[](void* p,const Id& tag){auto r=static_cast<Route*>(p);++r->starts;r->runtime->bootstrap(tag);}};
        test_hook_route(&ops);check(PinfeatherImeGetMsgProc(-1,0,1)==777&&route.starts==0,1);
        MSG message{};message.message=ops.message;auto tag=fixture_claim().tag;std::memcpy(&message.wParam,tag.data(),8);std::memcpy(&message.lParam,tag.data()+8,8);auto original=message;
        check(PinfeatherImeGetMsgProc(HC_ACTION,PM_NOREMOVE,reinterpret_cast<LPARAM>(&message))==777&&route.starts==0,2);
        PinfeatherImeGetMsgProc(HC_ACTION,PM_REMOVE,reinterpret_cast<LPARAM>(&message));PinfeatherImeGetMsgProc(HC_ACTION,PM_REMOVE,reinterpret_cast<LPARAM>(&message));
        check(route.calls==4&&k.claims==1&&k.roots==1&&k.dispatchers==1&&k.workers==1,4);check(std::memcmp(&message,&original,sizeof(MSG))==0,8);
        auto stop=frame(Kind::StopService);runtime.receive(stop);runtime.actor_step();test_hook_route(nullptr);check(k.finish(),16);return failures;
    }
    if(scenario==2){
        unsigned disposed=0;auto storage=new Cell;auto c=fixture_claim();initialize_cell(*storage,c,2);
        auto owner=new CellOwner(storage,&disposed,[](void* p,Cell* s){++*static_cast<unsigned*>(p);delete s;});
        auto fixture=pf_tsf_fixture_create(0);auto reader=pf_tsf_fixture_reader(fixture,owner);check(reader&&reader->start(),1);owner->release();check(disposed==0,2);
        pf_tsf_fixture_event(fixture,7);check(owner->version()==2&&reader->version()==2,4);
        owner->test_version(UINT64_MAX);pf_tsf_fixture_event(fixture,7);check(owner->version()==0,8);pf_tsf_fixture_event(fixture,7);check(owner->version()==0,16);
        check(reader->stop(),32);reader->release();check(disposed==1&&pf_tsf_fixture_destroy(fixture),64);return failures;
    }
    if(scenario==3){
        Fake k(0);{Runtime runtime(k);check(runtime.bootstrap(fixture_claim().tag)&&authenticate(runtime,k)&&bind(runtime),1);
            auto old=request();old.binding=1;runtime.receive(old);auto foreign=request();foreign.helper.fill(99);runtime.receive(foreign);
            runtime.receive(request());runtime.actor_step();Frame result;check(runtime.outgoing(result)&&result.kind==Kind::Result&&result.publication==1&&result.state==2,2);
            auto late=request();runtime.receive(late);k.clock+=4000;runtime.actor_step();check(runtime.outgoing(result)&&result.kind==Kind::Result&&result.state==0&&result.reason==Deadline,4);
            auto stop=frame(Kind::StopService);runtime.receive(stop);runtime.actor_step();}
        check(k.finish()&&k.disposed==1,8);return failures;
    }
    if(scenario==4){
        auto fixture=pf_tsf_fixture_create(0);auto c=fixture_claim();Cell storage;initialize_cell(storage,c,2);unsigned disposed=0;
        auto owner=new CellOwner(&storage,&disposed,[](void* p,Cell*){++*static_cast<unsigned*>(p);});
        auto reader=pf_tsf_fixture_reader(fixture,owner);check(reader&&reader->start(),1);
        struct Notice{pf_tsf::Reader* reader;bool blocked=false;};Notice notice{reader};
        owner->notify_with(&notice,[](void* p){auto n=static_cast<Notice*>(p);n->blocked=!n->reader->stop();});
        pf_tsf_fixture_event(fixture,7);check(notice.blocked&&reader->version()==0,2);owner->notify_with(nullptr,nullptr);
        check(reader->stop(),4);reader->release();owner->release();check(disposed==1&&pf_tsf_fixture_destroy(fixture),8);return failures;
    }
    return UINT32_MAX;
}
namespace {
struct FakeIo final:pf_ime::Io {
    unsigned scenario,created=0,closed=0,cancels=0,offset=0,pending=0;DWORD last=0;
    void* destination=nullptr;bool writing=false;std::vector<std::uint8_t> input,output;
    explicit FakeIo(unsigned s):scenario(s){auto f=frame(pf_ime::Kind::Result);f.binding=2;f.publication=3;f.request=4;f.subject.fill(34);f.version=5;f.context=6;f.stage=3;f.state=2;f.remaining_ms=1000;std::uint8_t b[4096];unsigned n=4096;if(pf_ime::encode_frame(f,b,n))input.assign(b,b+n);}
    HANDLE event()override{++created;return reinterpret_cast<HANDLE>(1);}
    void close(HANDLE)override{++closed;}
    DWORD error()override{return last;}
    BOOL read(HANDLE,void* p,DWORD n,DWORD* done,OVERLAPPED*)override{
        if(scenario==4&&offset>=14){*done=0;return TRUE;}
        auto amount=std::min<unsigned>(7,std::min<unsigned>(n,unsigned(input.size())-offset));
        if(scenario>=1&&scenario<=5&&scenario!=4){destination=p;pending=amount;last=ERROR_IO_PENDING;return FALSE;}
        std::memcpy(p,input.data()+offset,amount);offset+=amount;*done=amount;return TRUE;
    }
    BOOL write(HANDLE,const void* p,DWORD n,DWORD* done,OVERLAPPED*)override{
        writing=true;if(scenario==4&&offset>=14){*done=0;return TRUE;}
        auto amount=std::min<DWORD>(7,n);
        if(scenario>=1&&scenario<=5&&scenario!=4){destination=const_cast<void*>(p);pending=amount;last=ERROR_IO_PENDING;return FALSE;}
        auto bytes=static_cast<const std::uint8_t*>(p);output.insert(output.end(),bytes,bytes+amount);offset+=amount;*done=amount;return TRUE;
    }
    DWORD wait(DWORD,const HANDLE*,DWORD)override{return scenario==2||scenario==3?WAIT_TIMEOUT:WAIT_OBJECT_0;}
    BOOL result(HANDLE,OVERLAPPED*,DWORD* done)override{
        if(scenario==5||cancels){last=scenario==3||scenario==5?ERROR_IO_INCOMPLETE:ERROR_OPERATION_ABORTED;return FALSE;}
        if(writing){auto bytes=static_cast<const std::uint8_t*>(destination);output.insert(output.end(),bytes,bytes+pending);}
        else std::memcpy(destination,input.data()+offset,pending);offset+=pending;*done=pending;return TRUE;
    }
    void cancel(HANDLE,OVERLAPPED*)override{++cancels;}
    std::uint64_t now()override{return 100;}
};
}
extern "C" unsigned pf_ime_io_contract(unsigned scenario){
    if(scenario>5)return UINT32_MAX;FakeIo io(scenario);std::uint8_t output[4096];unsigned size=4096;void* retained=nullptr;
    auto good=pf_ime::test_receive(io,output,size,retained);unsigned failures=0;
    if(scenario<=1){if(!good||size!=io.input.size()||std::memcmp(output,io.input.data(),size))failures|=1;}
    else if(good)failures|=2;
    if((scenario==2||scenario==3||scenario==5)!=(io.cancels==1))failures|=4;
    if(scenario==3||scenario==5){if(!retained||io.closed+1!=io.created)failures|=8;
        // Simulate completion/process exit before releasing the retained buffer.
        pf_ime::test_release_completed(retained);
    }else if(retained)failures|=16;
    if(io.created!=io.closed)failures|=32;
    FakeIo writer(scenario);retained=nullptr;good=pf_ime::test_send(writer,writer.input.data(),unsigned(writer.input.size()),retained);
    if(scenario<=1){if(!good||writer.output!=writer.input)failures|=64;}else if(good)failures|=128;
    if((scenario==2||scenario==3||scenario==5)!=(writer.cancels==1))failures|=256;
    if(scenario==3||scenario==5){if(!retained||writer.closed+1!=writer.created)failures|=512;pf_ime::test_release_completed(retained);}else if(retained)failures|=1024;
    if(writer.created!=writer.closed)failures|=2048;return failures;
}
#endif
