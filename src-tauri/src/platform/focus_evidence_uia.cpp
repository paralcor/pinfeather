#include <windows.h>
#include <uiautomation.h>
#include <atomic>
#include <mutex>
#include <memory>
#include <vector>
#include <deque>
#include <condition_variable>
#include <thread>
#include <chrono>
#include <cstddef>

// Separate from the original WinEvent and policy adapter. Cached primitives only.
namespace {
struct Cached { int kind=0; LONG type=0; std::vector<LONG> runtime; unsigned long long sequence=0, tick=0; };
struct Reader { virtual HRESULT get(PROPERTYID id, VARIANT* out)=0; virtual ~Reader()=default; };
struct ElementReader:Reader { IUIAutomationElement* element; explicit ElementReader(IUIAutomationElement* e):element(e){} HRESULT get(PROPERTYID id,VARIANT* out) override {return element->GetCachedPropertyValueEx(id,TRUE,out);} };
bool integer(Reader& reader,PROPERTYID id,LONG& value) {VARIANT v;VariantInit(&v);HRESULT hr=reader.get(id,&v);bool ok=SUCCEEDED(hr)&&v.vt==VT_I4;if(ok)value=v.lVal;VariantClear(&v);return ok;}
Cached extract(Reader& reader,LONG target,LONG product=0) {
    Cached c;LONG pid=0;if(!integer(reader,UIA_ProcessIdPropertyId,pid)||pid<=0)return c;
    if(pid!=target){c.kind=pid==product?4:1;return c;}c.kind=2;
    // PID mismatch never reads even cached RuntimeId or ControlType.
    VARIANT v;VariantInit(&v);HRESULT hr=reader.get(UIA_RuntimeIdPropertyId,&v);LONG low=0,high=-1;
    VARTYPE array_type=VT_EMPTY;
    bool ok=SUCCEEDED(hr)&&v.vt==(VT_ARRAY|VT_I4)&&v.parray&&SafeArrayGetDim(v.parray)==1&&SUCCEEDED(SafeArrayGetVartype(v.parray,&array_type))&&array_type==VT_I4&&SafeArrayGetElemsize(v.parray)==sizeof(LONG)&&SUCCEEDED(SafeArrayGetLBound(v.parray,1,&low))&&SUCCEEDED(SafeArrayGetUBound(v.parray,1,&high));
    if(ok){LONGLONG count=(LONGLONG)high-low+1;ok=count>=1&&count<=64;if(ok){for(LONGLONG i=low;i<=high;++i){LONG index=(LONG)i,value=0;if(FAILED(SafeArrayGetElement(v.parray,&index,&value))){ok=false;break;}c.runtime.push_back(value);}}}
    VariantClear(&v);if(!ok||!integer(reader,UIA_ControlTypePropertyId,c.type)){c.runtime.clear();c.kind=3;}return c;
}
struct State {
    std::atomic<unsigned> admission{0};std::atomic<bool> quality{true},recording{false};std::atomic<unsigned long long> sequence{0};
    std::mutex gate;LONG pid,product_pid;std::vector<LONG> bound;unsigned long long expected=1;size_t bytes=0;std::deque<Cached> queue;
    bool initial=false,equal=false,different=false,unavailable=false,returned=false,product=false,target=false,other=false,unknown=false;
    const bool timing;
    State(LONG p,const LONG* ids,size_t n,LONG product=0,bool timing_enabled=false):pid(p),product_pid(product),bound(ids,ids+n),timing(timing_enabled){}
    void invalidate(){unsigned old=admission.load();while(!(old&1)&&!admission.compare_exchange_weak(old,old|3)){} }
    void callback(Reader& reader, unsigned long long tick=0) {
        unsigned long long seq;
        {std::unique_lock<std::mutex> lock(gate,std::try_to_lock);if(!lock.owns_lock()){invalidate();return;}
        if((admission.load(std::memory_order_acquire)&1))return;
        seq=sequence.fetch_add(1)+1;if(seq==0){invalidate();return;}
        if(!recording.load(std::memory_order_acquire)){invalidate();return;}}
        Cached c=extract(reader,pid,product_pid);
        std::unique_lock<std::mutex> lock(gate,std::try_to_lock);if(!lock.owns_lock()){invalidate();return;}
        if((admission.load()&1))return;
        if(seq!=expected||queue.size()>=64||bytes+sizeof(Cached)+c.runtime.size()*sizeof(LONG)>32768){quality=false;admission.fetch_or(1);return;}
        c.sequence=seq;c.tick=tick;++expected;bytes+=sizeof(Cached)+c.runtime.size()*sizeof(LONG);queue.push_back(std::move(c));
    }
    void seal(){std::lock_guard<std::mutex> lock(gate);admission.fetch_or(1);}
    bool arm(){std::lock_guard<std::mutex> lock(gate);if(admission.load(std::memory_order_acquire)!=0)return false;recording.store(true,std::memory_order_release);return admission.load(std::memory_order_acquire)==0;}
    void summarize(){std::lock_guard<std::mutex> lock(gate);for(const auto& c:queue){
        if(c.kind==0){unknown=true;unavailable=true;}else if(c.kind==1){other=true;}else if(c.kind==4){product=true;}else{target=true;if(c.kind==3){unavailable=true;}else if(c.runtime==bound){equal=true;if(different)returned=true;}else{different=true;}}
    }if(!target||unavailable||(admission.load()&2)||sequence.load()!=expected-1)quality=false;}
};
class Handler final:public IUIAutomationFocusChangedEventHandler {
    std::atomic<ULONG> refs{1};std::shared_ptr<State> state;
public:
    explicit Handler(std::shared_ptr<State> s):state(std::move(s)){}
    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID iid,void** out) override {if(!out)return E_POINTER;*out=nullptr;if(iid==IID_IUnknown||iid==__uuidof(IUIAutomationFocusChangedEventHandler)){*out=this;AddRef();return S_OK;}return E_NOINTERFACE;}
    ULONG STDMETHODCALLTYPE AddRef() override{return ++refs;}
    ULONG STDMETHODCALLTYPE Release() override{ULONG n=--refs;if(!n)delete this;return n;}
    void cached(Reader& reader,unsigned long long tick=0){try{state->callback(reader,tick);}catch(...){state->invalidate();}}
    HRESULT STDMETHODCALLTYPE HandleFocusChangedEvent(IUIAutomationElement* sender) override {
        LARGE_INTEGER tick{};
        const bool measured=state->timing&&QueryPerformanceCounter(&tick)&&tick.QuadPart>0;
        if(sender){ElementReader reader(sender);cached(reader,measured?static_cast<unsigned long long>(tick.QuadPart):0);}
        else{state->invalidate();}
        return S_OK;
    }
};
struct Owner{IUIAutomation* uia=nullptr;IUIAutomationCacheRequest* cache=nullptr;Handler* handler=nullptr;std::shared_ptr<State> state;bool subscribed=false;};
void release(Owner* o){if(o->handler)o->handler->Release();if(o->cache)o->cache->Release();if(o->uia)o->uia->Release();delete o;CoUninitialize();}
}
struct Raw {unsigned initial,equal,different,unavailable,returned,product,other,unknown,quality,unsubscribed;};
struct TraceRow {unsigned long long sequence;unsigned source,relation,control_type,reserved;};
struct RawTrace {Raw facts;unsigned schema,row_count;unsigned long long callback_count;TraceRow rows[64];};
static_assert(sizeof(Raw)==40&&sizeof(TraceRow)==24&&alignof(TraceRow)==8&&sizeof(RawTrace)==1592&&alignof(RawTrace)==8,"trace ABI size");
static_assert(offsetof(RawTrace,schema)==40&&offsetof(RawTrace,row_count)==44&&offsetof(RawTrace,callback_count)==48&&offsetof(RawTrace,rows)==56&&offsetof(TraceRow,source)==8&&offsetof(TraceRow,reserved)==20,"trace ABI offsets");
unsigned control_type(LONG type){switch(type){case UIA_EditControlTypeId:return 2;case UIA_DocumentControlTypeId:return 3;case UIA_PaneControlTypeId:return 4;case UIA_GroupControlTypeId:return 5;case UIA_WindowControlTypeId:return 6;default:return 7;}}
void snapshot(State& s,bool unsubscribed,RawTrace* out,unsigned long long* ticks=nullptr){
    // seal and summarize precede this snapshot; admitted in-flight readers cannot append.
    std::lock_guard<std::mutex> lock(s.gate);*out={};out->facts={s.initial,s.equal,s.different,s.unavailable,s.returned,s.product,s.other,s.unknown,s.quality.load(),unsubscribed};out->schema=1;out->callback_count=s.sequence.load();
    for(const auto& c:s.queue){
        if(ticks)ticks[out->row_count]=c.tick;
        auto& row=out->rows[out->row_count++];row.sequence=c.sequence;row.source=c.kind==3?2:c.kind;
        if(c.kind==1||c.kind==4){row.relation=1;row.control_type=1;}
        else if(c.kind==2){row.relation=c.runtime==s.bound?2:3;row.control_type=control_type(c.type);}
    }
}
unsigned initial_status(State& s,Reader& reader){Cached c=extract(reader,s.pid,s.product_pid);s.initial=c.kind==2&&c.runtime==s.bound;return s.initial?0:7;}
unsigned arm_status(State& s){return s.arm()?0:8;}
unsigned ready_status(const State& s){return s.admission.load(std::memory_order_acquire)==0?0:8;}
template<class Subscribe,class Initial>
HRESULT start_observation(State& s,unsigned& failure,Subscribe subscribe,Initial initial){
    // Arm before publishing the handler; retain callbacks received during initial binding.
    failure=arm_status(s);if(failure)return E_FAIL;
    failure=5;HRESULT hr=subscribe();
    if(SUCCEEDED(hr)){failure=6;hr=initial();}
    // Readiness must not take gate and invalidate a concurrent callback's try-lock.
    if(SUCCEEDED(hr)){failure=ready_status(s);if(failure)hr=E_FAIL;}
    return hr;
}
static void* start_focus(unsigned pid,unsigned product_pid,const int* runtime,unsigned count,unsigned* failure,bool timing) {
    if(!failure)return nullptr;*failure=1;
    if(!pid||!runtime||count<1||count>64)return nullptr;
    *failure=2;
    if(FAILED(CoInitializeEx(nullptr,COINIT_MULTITHREADED)))return nullptr;
    Owner* o=new Owner;o->state=std::make_shared<State>((LONG)pid,(const LONG*)runtime,count,(LONG)product_pid,timing);
    *failure=3;
    HRESULT hr=CoCreateInstance(CLSID_CUIAutomation,nullptr,CLSCTX_INPROC_SERVER,IID_PPV_ARGS(&o->uia));
    if(SUCCEEDED(hr)){*failure=4;hr=o->uia->CreateCacheRequest(&o->cache);}
    if(SUCCEEDED(hr))hr=o->cache->put_TreeScope(TreeScope_Element);
    if(SUCCEEDED(hr))hr=o->cache->put_AutomationElementMode(AutomationElementMode_None);
    IUIAutomationCondition* raw=nullptr;
    if(SUCCEEDED(hr))hr=o->uia->get_RawViewCondition(&raw);
    if(SUCCEEDED(hr))hr=o->cache->put_TreeFilter(raw);if(raw)raw->Release();
    for(PROPERTYID id:{UIA_ProcessIdPropertyId,UIA_RuntimeIdPropertyId,UIA_ControlTypePropertyId})if(SUCCEEDED(hr))hr=o->cache->AddProperty(id);
    if(SUCCEEDED(hr))hr=start_observation(*o->state,*failure,[&]{
        o->handler=new Handler(o->state);HRESULT subscribed=o->uia->AddFocusChangedEventHandler(o->cache,o->handler);o->subscribed=SUCCEEDED(subscribed);return subscribed;
    },[&]{
        IUIAutomationElement* initial=nullptr;HRESULT read=o->uia->GetFocusedElementBuildCache(o->cache,&initial);
        if(SUCCEEDED(read)&&initial){ElementReader reader(initial);*failure=initial_status(*o->state,reader);if(*failure)read=E_FAIL;}else read=E_FAIL;
        if(initial)initial->Release();return read;
    });
    if(FAILED(hr)){o->state->seal();if(o->subscribed)o->uia->RemoveFocusChangedEventHandler(o->handler);release(o);return nullptr;}return o;
}
extern "C" void* pf_focus_start_v2(unsigned pid,unsigned product_pid,const int* runtime,unsigned count,unsigned* failure) {
    return start_focus(pid,product_pid,runtime,count,failure,false);
}

extern "C" void* pf_focus_start_timed(unsigned pid,unsigned product_pid,const int* runtime,unsigned count,unsigned* failure) {
    return start_focus(pid,product_pid,runtime,count,failure,true);
}

extern "C" void pf_focus_stop_timed(void* ptr,RawTrace* out,unsigned long long* ticks){
    Owner* o=(Owner*)ptr;if(!o||!out)return;o->state->seal();HRESULT hr=o->uia->RemoveFocusChangedEventHandler(o->handler);o->state->summarize();auto& s=*o->state;
    snapshot(s,SUCCEEDED(hr),out,ticks);release(o);
}

extern "C" void pf_focus_stop_v2(void* ptr,RawTrace* out){
    pf_focus_stop_timed(ptr,out,nullptr);
}
#ifdef PF_TEST_FIXTURES
namespace {
struct FakeReader:Reader {int calls=0,pid=7,shape=0;LONG runtime=9;State* seal_during_read=nullptr;HRESULT get(PROPERTYID id,VARIANT* v) override{++calls;if(seal_during_read)seal_during_read->seal();VariantInit(v);if(id==UIA_ProcessIdPropertyId){v->vt=shape==1?VT_BOOL:VT_I4;v->lVal=pid;return S_OK;}if(id==UIA_ControlTypePropertyId){v->vt=shape==4?VT_BSTR:VT_I4;v->lVal=UIA_EditControlTypeId;if(shape==4)v->bstrVal=nullptr;return S_OK;}v->vt=VT_ARRAY|VT_I4;v->parray=SafeArrayCreateVector(VT_I4,0,shape==2?0:shape==3?65:1);LONG i=0,n=runtime;SafeArrayPutElement(v->parray,&i,&n);return S_OK;}};
}
extern "C" unsigned pf_focus_fake(unsigned which){
    FakeReader r;if(which==1)r.pid=8;if(which>=2&&which<=5)r.shape=(int)which-1;
    if(which<=5){Cached c=extract(r,7);return (unsigned)c.kind*10+r.calls;}
    LONG id=9;auto s=std::make_shared<State>(7,&id,1);s->initial=true;s->recording=true;
    if(which==18){s->recording=false;s->callback(r);return !s->arm()&&!s->recording&&(s->admission.load()&2)&&r.calls==0;}
    if(which==19){s->recording=false;return s->arm()&&s->recording&&s->sequence==0&&s->admission==0;}
    if(which==16||which==17){
        s->callback(r);
        struct BarrierReader:FakeReader {
            std::mutex mutex;std::condition_variable cv;bool entered=false,resume=false;
            HRESULT get(PROPERTYID property,VARIANT* out) override {
                if(property==UIA_RuntimeIdPropertyId){std::unique_lock<std::mutex> lock(mutex);entered=true;cv.notify_one();cv.wait(lock,[&]{return resume;});}
                return FakeReader::get(property,out);
            }
        } late;
        late.runtime=10;if(which==17)late.shape=2;
        Handler* h=new Handler(s);h->AddRef();
        std::thread callback([&]{h->cached(late);h->Release();});
        {std::unique_lock<std::mutex> lock(late.mutex);late.cv.wait(lock,[&]{return late.entered;});}
        s->seal();s->summarize();RawTrace before{};snapshot(*s,true,&before);bool complete=s->quality.load();auto queued=s->queue.size();bool equal=s->equal,different=s->different,unavailable=s->unavailable;
        {std::lock_guard<std::mutex> lock(late.mutex);late.resume=true;}late.cv.notify_one();callback.join();
        RawTrace after{};snapshot(*s,true,&after);bool stable=before.row_count==after.row_count&&before.callback_count==after.callback_count&&before.rows[0].sequence==after.rows[0].sequence&&before.facts.quality==0&&after.facts.quality==0&&before.callback_count==2&&before.row_count==1&&queued==s->queue.size()&&complete==s->quality.load()&&equal==s->equal&&different==s->different&&unavailable==s->unavailable;
        int reads=late.calls;h->cached(late);stable=stable&&reads==late.calls;h->Release();
        return !complete&&stable&&queued==1&&equal;
    }
    if(which==6){s->seal();s->callback(r);return r.calls;}
    if(which==7){for(int i=0;i<65;++i)s->callback(r);return s->quality?1:0;}
    if(which==8){s->sequence=1;s->callback(r);return s->quality?1:0;}
    if(which==9){s->summarize();return s->quality?1:0;}
    if(which==11){s->callback(r);r.runtime=10;s->callback(r);r.runtime=9;s->callback(r);s->seal();s->summarize();return s->equal&&s->different&&s->returned;}
    if(which==12){r.seal_during_read=s.get();s->callback(r);s->summarize();return (unsigned)s->queue.size();}
    if(which==13){Handler* h=new Handler(s);h->AddRef();h->Release();s->seal();h->HandleFocusChangedEvent(nullptr);h->Release();return (unsigned)s->queue.size();}
    if(which==14){s->recording=false;s->callback(r);s->seal();s->summarize();return r.calls;}
    if(which==15){s->sequence=~0ULL;s->callback(r);s->seal();s->summarize();return s->quality?1:0;}
    s->callback(r);s->seal();s->summarize();return s->equal&&s->quality?1:0;
}
extern "C" void pf_focus_fake_trace(unsigned which,RawTrace* out){
    LONG id=9;State s(7,&id,1,8);s.initial=true;FakeReader r;
    if(which==4){s.callback(r);s.arm();}else{s.arm();
        if(which==0||which==1){s.callback(r);if(which==1)s.callback(r);r.runtime=10;s.callback(r);r.runtime=9;s.callback(r);}
        else if(which==2){for(int i=0;i<65;++i)s.callback(r);}
        else if(which==3){r.shape=4;s.callback(r);}
        else if(which==5){s.callback(r);r.pid=8;s.callback(r);r.pid=10;s.callback(r);r.shape=1;s.callback(r);}
    }
    s.seal();s.summarize();snapshot(s,true,out);
}
extern "C" void pf_focus_fake_timed_snapshot(RawTrace* out,unsigned long long* ticks){
    LONG id=9;
    State s(7,&id,1,8,true);
    s.initial=true;
    s.arm();
    FakeReader r;
    s.callback(r,90);
    r.runtime=10;
    s.callback(r,150);
    r.runtime=9;
    s.callback(r,210);
    s.seal();
    s.callback(r,300);
    s.summarize();
    snapshot(s,true,out,ticks);
}
extern "C" unsigned pf_focus_fake_start(unsigned which){
    LONG id=9;State s(7,&id,1,8);FakeReader r;
    if(which==1)r.runtime=10;if(which==2)r.shape=4;if(which==3)s.callback(r);if(which==4)r.pid=8;
    unsigned status=initial_status(s,r);if(!status)status=arm_status(s);
    return status*10+r.calls;
}
extern "C" unsigned pf_focus_fake_initialization(unsigned which,RawTrace* out){
    LONG id=9;auto s=std::make_shared<State>(7,&id,1,8);FakeReader r;unsigned failure=0;bool subscribed=false,initial_read=false;
    struct BlockedReader:FakeReader {
        std::mutex mutex;std::condition_variable cv;bool entered=false,resume=false;
        HRESULT get(PROPERTYID property,VARIANT* out) override {
            if(property==UIA_RuntimeIdPropertyId){std::unique_lock<std::mutex> lock(mutex);entered=true;cv.notify_one();cv.wait(lock,[&]{return resume;});}
            return FakeReader::get(property,out);
        }
        void wait(){std::unique_lock<std::mutex> lock(mutex);cv.wait(lock,[&]{return entered;});}
        void release(){std::lock_guard<std::mutex> lock(mutex);resume=true;cv.notify_one();}
    } blocked;
    std::thread pending,ready_gate_owner;bool ready_blocked=false;
    if(which==8)s->callback(r);
    HRESULT hr=start_observation(*s,failure,[&]{
        subscribed=true;
        if(which==1||which==2)s->callback(r);
        if(which==3){Handler* h=new Handler(s);h->HandleFocusChangedEvent(nullptr);h->Release();}
        if(which==4){std::lock_guard<std::mutex> lock(s->gate);std::thread t([&]{s->callback(r);});t.join();}
        if(which==5){pending=std::thread([&]{s->callback(blocked);});blocked.wait();{std::lock_guard<std::mutex> lock(s->gate);blocked.release();pending.join();}}
        if(which==6)for(int i=0;i<65;++i)s->callback(r);
        if(which==9){pending=std::thread([&]{s->callback(blocked);});blocked.wait();}
        if(which==10)return E_FAIL;
        if(which==14){s->sequence=~0ULL;s->callback(r);}
        if(which==16){struct ThrowReader:Reader {HRESULT get(PROPERTYID,VARIANT*) override {throw 1;}} throwing;Handler* h=new Handler(s);h->cached(throwing);h->Release();}
        return S_OK;
    },[&]{
        initial_read=true;
        if(which==11)return E_FAIL;
        if(which==12)r.shape=4;
        if(which==13)r.seal_during_read=s.get();
        if(which==15){
            ready_gate_owner=std::thread([&]{
                std::lock_guard<std::mutex> gate(s->gate);std::unique_lock<std::mutex> lock(blocked.mutex);
                blocked.entered=true;blocked.cv.notify_one();
                // A deadline releases a broken final check instead of hanging the test.
                ready_blocked=!blocked.cv.wait_for(lock,std::chrono::seconds(2),[&]{return blocked.resume;});
            });blocked.wait();
        }
        if(which==2){
            std::thread initial([&]{failure=initial_status(*s,blocked);});blocked.wait();
            r.runtime=10;s->callback(r);r.runtime=9;s->callback(r);blocked.release();initial.join();
        }else{if(which==7)r.runtime=10;failure=initial_status(*s,r);}
        return failure?E_FAIL:S_OK;
    });
    if(which==8&&subscribed)failure=99;
    if(which==10&&initial_read)failure=99;
    if(ready_gate_owner.joinable()){blocked.release();ready_gate_owner.join();if(ready_blocked)failure=99;}
    s->seal();s->summarize();snapshot(*s,true,out);
    if(pending.joinable()){blocked.release();pending.join();RawTrace after{};snapshot(*s,true,&after);if(after.row_count!=out->row_count||after.callback_count!=out->callback_count)failure=99;}
    return failure==99?99:FAILED(hr)?failure:0;
}
#endif
