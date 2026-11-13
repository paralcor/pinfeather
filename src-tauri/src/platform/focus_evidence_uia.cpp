#include <windows.h>
#include <uiautomation.h>
#include <atomic>
#include <mutex>
#include <memory>
#include <vector>
#include <deque>
#include <condition_variable>
#include <thread>

// Separate from the original WinEvent and policy adapter. Cached primitives only.
namespace {
struct Cached { int kind=0; LONG type=0; std::vector<LONG> runtime; };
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
    State(LONG p,const LONG* ids,size_t n,LONG product=0):pid(p),product_pid(product),bound(ids,ids+n){}
    void invalidate(){unsigned old=admission.load();while(!(old&1)&&!admission.compare_exchange_weak(old,old|3)){} }
    void callback(Reader& reader) {
        unsigned long long seq;
        {std::unique_lock<std::mutex> lock(gate,std::try_to_lock);if(!lock.owns_lock()){invalidate();return;}
        if((admission.load(std::memory_order_acquire)&1))return;
        seq=sequence.fetch_add(1)+1;if(seq==0){invalidate();return;}
        if(!recording.load(std::memory_order_acquire)){invalidate();return;}}
        Cached c=extract(reader,pid,product_pid);
        std::unique_lock<std::mutex> lock(gate,std::try_to_lock);if(!lock.owns_lock()){invalidate();return;}
        if((admission.load()&1))return;
        if(seq!=expected||queue.size()>=64||bytes+sizeof(Cached)+c.runtime.size()*sizeof(LONG)>32768){quality=false;admission.fetch_or(1);return;}
        ++expected;bytes+=sizeof(Cached)+c.runtime.size()*sizeof(LONG);queue.push_back(std::move(c));
    }
    void seal(){std::lock_guard<std::mutex> lock(gate);admission.fetch_or(1);}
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
    void cached(Reader& reader){state->callback(reader);}
    HRESULT STDMETHODCALLTYPE HandleFocusChangedEvent(IUIAutomationElement* sender) override {try{if(sender){ElementReader reader(sender);cached(reader);}else{state->invalidate();}}catch(...){state->invalidate();}return S_OK;}
};
struct Owner{IUIAutomation* uia=nullptr;IUIAutomationCacheRequest* cache=nullptr;Handler* handler=nullptr;std::shared_ptr<State> state;bool subscribed=false;};
void release(Owner* o){if(o->handler)o->handler->Release();if(o->cache)o->cache->Release();if(o->uia)o->uia->Release();delete o;CoUninitialize();}
}
struct Raw {unsigned initial,equal,different,unavailable,returned,product,other,unknown,quality,unsubscribed;};
extern "C" void* pf_focus_start(unsigned pid,unsigned product_pid,const int* runtime,unsigned count) {
    if(!pid||!runtime||count<1||count>64)return nullptr;
    if(FAILED(CoInitializeEx(nullptr,COINIT_MULTITHREADED)))return nullptr;
    Owner* o=new Owner;o->state=std::make_shared<State>((LONG)pid,(const LONG*)runtime,count,(LONG)product_pid);
    HRESULT hr=CoCreateInstance(CLSID_CUIAutomation,nullptr,CLSCTX_INPROC_SERVER,IID_PPV_ARGS(&o->uia));
    if(SUCCEEDED(hr))hr=o->uia->CreateCacheRequest(&o->cache);
    if(SUCCEEDED(hr))hr=o->cache->put_TreeScope(TreeScope_Element);
    if(SUCCEEDED(hr))hr=o->cache->put_AutomationElementMode(AutomationElementMode_None);
    IUIAutomationCondition* raw=nullptr;
    if(SUCCEEDED(hr))hr=o->uia->get_RawViewCondition(&raw);
    if(SUCCEEDED(hr))hr=o->cache->put_TreeFilter(raw);if(raw)raw->Release();
    for(PROPERTYID id:{UIA_ProcessIdPropertyId,UIA_RuntimeIdPropertyId,UIA_ControlTypePropertyId})if(SUCCEEDED(hr))hr=o->cache->AddProperty(id);
    if(SUCCEEDED(hr)){o->handler=new Handler(o->state);hr=o->uia->AddFocusChangedEventHandler(o->cache,o->handler);o->subscribed=SUCCEEDED(hr);}
    IUIAutomationElement* initial=nullptr;
    if(SUCCEEDED(hr))hr=o->uia->GetFocusedElementBuildCache(o->cache,&initial);
    if(SUCCEEDED(hr)&&initial){ElementReader reader(initial);Cached c=extract(reader,(LONG)pid,(LONG)product_pid);o->state->initial=c.kind==2&&c.runtime==o->state->bound;if(!o->state->initial)hr=E_FAIL;}else hr=E_FAIL;
    if(initial)initial->Release();
    if(FAILED(hr)){o->state->seal();if(o->subscribed)o->uia->RemoveFocusChangedEventHandler(o->handler);release(o);return nullptr;}
    o->state->recording.store(true,std::memory_order_release);return o;
}
extern "C" void pf_focus_stop(void* ptr,Raw* out){
    Owner* o=(Owner*)ptr;if(!o||!out)return;o->state->seal();HRESULT hr=o->uia->RemoveFocusChangedEventHandler(o->handler);o->state->summarize();auto& s=*o->state;
    *out={s.initial,s.equal,s.different,s.unavailable,s.returned,s.product,s.other,s.unknown,s.quality.load(),SUCCEEDED(hr)};release(o);
}
#ifdef PF_TEST_FIXTURES
namespace {
struct FakeReader:Reader {int calls=0,pid=7,shape=0;LONG runtime=9;State* seal_during_read=nullptr;HRESULT get(PROPERTYID id,VARIANT* v) override{++calls;if(seal_during_read)seal_during_read->seal();VariantInit(v);if(id==UIA_ProcessIdPropertyId){v->vt=shape==1?VT_BOOL:VT_I4;v->lVal=pid;return S_OK;}if(id==UIA_ControlTypePropertyId){v->vt=shape==4?VT_BSTR:VT_I4;v->lVal=UIA_EditControlTypeId;if(shape==4)v->bstrVal=nullptr;return S_OK;}v->vt=VT_ARRAY|VT_I4;v->parray=SafeArrayCreateVector(VT_I4,0,shape==2?0:shape==3?65:1);LONG i=0,n=runtime;SafeArrayPutElement(v->parray,&i,&n);return S_OK;}};
}
extern "C" unsigned pf_focus_fake(unsigned which){
    FakeReader r;if(which==1)r.pid=8;if(which>=2&&which<=5)r.shape=(int)which-1;
    if(which<=5){Cached c=extract(r,7);return (unsigned)c.kind*10+r.calls;}
    LONG id=9;auto s=std::make_shared<State>(7,&id,1);s->initial=true;s->recording=true;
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
        s->seal();s->summarize();bool complete=s->quality.load();auto queued=s->queue.size();bool equal=s->equal,different=s->different,unavailable=s->unavailable;
        {std::lock_guard<std::mutex> lock(late.mutex);late.resume=true;}late.cv.notify_one();callback.join();
        bool stable=queued==s->queue.size()&&complete==s->quality.load()&&equal==s->equal&&different==s->different&&unavailable==s->unavailable;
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
#endif
