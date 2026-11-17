#include "native_ime_tsf.h"
#include <new>
#include <thread>
#include <limits>
#include <utility>

namespace pf_tsf {
namespace {
template<class T>class Com {
    T* value_=nullptr;
public:
    Com()=default;~Com(){reset();}
    Com(const Com&)=delete;Com& operator=(const Com&)=delete;
    Com(Com&& other) noexcept:value_(std::exchange(other.value_,nullptr)){}
    Com& operator=(Com&& other) noexcept{if(this!=&other)reset(std::exchange(other.value_,nullptr));return *this;}
    T* get()const{return value_;}T* operator->()const{return value_;}
    T** put(){reset();return &value_;}
    void reset(T* value=nullptr){auto old=std::exchange(value_,value);if(old)old->Release();}
    T* take(){return std::exchange(value_,nullptr);}
};
template<class T>bool identity(T* value,Com<IUnknown>& result){
    return value&&value->QueryInterface(__uuidof(IUnknown),reinterpret_cast<void**>(result.put()))==S_OK&&result.get();
}
struct Shape {
    Com<ITfDocumentMgr> document;Com<IUnknown> document_id;
    Com<ITfContext> contexts[2];Com<IUnknown> ids[2],base,top;
    unsigned count=0;bool valid=false;
};
bool load_shape(ITfThreadMgr* manager,Shape& shape){
    if(manager->GetFocus(shape.document.put())!=S_OK||!shape.document.get()||!identity(shape.document.get(),shape.document_id))return false;
    Com<IEnumTfContexts> all;
    if(shape.document->EnumContexts(all.put())!=S_OK||!all.get())return false;
    bool complete=false;
    for(unsigned i=0;i<3;++i){
        Com<ITfContext> context;ULONG fetched=0;auto hr=all->Next(1,context.put(),&fetched);
        if(hr==S_FALSE&&fetched==0&&!context.get()){complete=true;break;}
        if(hr!=S_OK||fetched!=1||!context.get()||i==2)return false;
        shape.contexts[i]=std::move(context);
        if(!identity(shape.contexts[i].get(),shape.ids[i]))return false;
        if(i&&shape.ids[0].get()==shape.ids[1].get())return false;
        ++shape.count;
    }
    if(!complete||!shape.count)return false;
    Com<ITfContext> base,top;
    if(shape.document->GetBase(base.put())!=S_OK||!identity(base.get(),shape.base)||
       shape.document->GetTop(top.put())!=S_OK||!identity(top.get(),shape.top))return false;
    auto member=[&](IUnknown* p){for(unsigned i=0;i<shape.count;++i)if(shape.ids[i].get()==p)return true;return false;};
    shape.valid=member(shape.base.get())&&member(shape.top.get())&&((shape.count==1)==(shape.base.get()==shape.top.get()));
    return shape.valid;
}
bool same_shape(const Shape& a,const Shape& b){
    if(!a.valid||!b.valid||a.document_id.get()!=b.document_id.get()||a.count!=b.count||a.base.get()!=b.base.get()||a.top.get()!=b.top.get())return false;
    for(unsigned i=0;i<a.count;++i){bool found=false;for(unsigned j=0;j<b.count;++j)found|=a.ids[i].get()==b.ids[j].get();if(!found)return false;}
    return true;
}
struct Registration {Com<ITfSource> source;DWORD cookie=TF_INVALID_COOKIE;bool uncertain=false;};
struct Registry {
    Com<IUnknown> objects[6];std::uint64_t ids[6]{};unsigned count=0;std::uint64_t& next;
    explicit Registry(std::uint64_t& counter):next(counter){}
    std::uint64_t id(IUnknown* object){
        for(unsigned i=0;i<count;++i)if(objects[i].get()==object)return ids[i];
        if(!object||count==6||next==0||next==std::numeric_limits<std::uint64_t>::max())return 0;
        object->AddRef();objects[count].reset(object);ids[count]=next++;return ids[count++];
    }
    bool describe(const Shape& shape,Stack& out){
        if(!shape.valid)return false;
        out.document=id(shape.document_id.get());out.base=id(shape.base.get());out.top=id(shape.top.get());out.count=shape.count;
        bool valid=out.document&&out.base&&out.top;
        for(unsigned i=0;i<shape.count;++i){out.contexts[i]=id(shape.ids[i].get());valid=valid&&out.contexts[i];}
        out.valid=valid;return valid;
    }
};
class LocalRevocation final:public Revocation {
    volatile LONG refs_=1;mutable volatile LONG64 version_=1,context_=1;
    static void advance(volatile LONG64& value){
        auto current=static_cast<std::uint64_t>(InterlockedCompareExchange64(&value,0,0));
        while(current){auto next=current==std::numeric_limits<std::uint64_t>::max()?0:current+1;
            auto seen=static_cast<std::uint64_t>(InterlockedCompareExchange64(&value,static_cast<LONG64>(next),static_cast<LONG64>(current)));
            if(seen==current)return;current=seen;}
    }
public:
    void retain()noexcept override{InterlockedIncrement(&refs_);}
    void release()noexcept override{if(!InterlockedDecrement(&refs_))delete this;}
    std::uint64_t version()const noexcept override{return static_cast<std::uint64_t>(InterlockedCompareExchange64(&version_,0,0));}
    std::uint64_t context()const noexcept override{return static_cast<std::uint64_t>(InterlockedCompareExchange64(&context_,0,0));}
    void dirty(bool structure)noexcept override{advance(version_);if(structure){advance(context_);if(!context())stop();}}
    void notify()noexcept override{}
    void stop()noexcept override{InterlockedExchange64(&version_,0);}
#ifdef PF_TEST_FIXTURES
    void test_version(std::uint64_t value)noexcept override{InterlockedExchange64(&version_,static_cast<LONG64>(value));}
#endif
};
Candidate classify(const Snapshot& s){
    if(!s.subscriptions_ready||!s.before.valid||!s.after.valid||!s.version_before||s.version_before!=s.version_after||
       s.before.document!=s.after.document||s.before.base!=s.after.base||s.before.top!=s.after.top||s.before.count!=s.after.count||
       s.read_count!=s.before.count)return Candidate::Unknown;
    for(unsigned i=0;i<s.before.count;++i){
        bool found=false;for(unsigned j=0;j<s.after.count;++j)found|=s.before.contexts[i]==s.after.contexts[j];
        if(!found||s.reads[i].identity!=s.before.contexts[i])return Candidate::Unknown;
    }
    bool unknown=false,composing=false;
    for(unsigned i=0;i<s.read_count;++i){auto r=s.reads[i];
        if(r.hresult==S_OK&&r.fetched==1&&r.object_present==1)composing=true;
        else if(!(r.hresult==S_FALSE&&r.fetched==0&&r.object_present==0))unknown=true;
    }
    return composing?Candidate::Composing:unknown?Candidate::Unknown:Candidate::NoComposition;
}
class Core final:public Reader,public ITfThreadMgrEventSink,public ITfThreadFocusSink,public ITfTextEditSink {
    volatile LONG refs_=1;Revocation* revocation_;
    GetThreadMgr getter_;const std::thread::id owner_=std::this_thread::get_id();
    Phase phase_=Phase::Constructed;bool busy_=false,retained_=false;volatile LONG callback_depth_=0;
    Com<ITfThreadMgr> manager_;Shape subscribed_;Registration registrations_[4];std::uint64_t next_identity_=1;
    bool owner()const{return owner_==std::this_thread::get_id();}
    HRESULT event(bool structure){
        add_ref(); // Own the object across a reentrant notification/Unadvise.
        revocation_->dirty(structure);
        InterlockedIncrement(&callback_depth_);
        if(!owner())revocation_->stop();
        revocation_->notify();
        InterlockedDecrement(&callback_depth_);release();return S_OK;
    }
    template<class T>bool subscribe(T* object,REFIID id,IUnknown* sink,Registration& slot){
        if(object->QueryInterface(__uuidof(ITfSource),reinterpret_cast<void**>(slot.source.put()))!=S_OK||!slot.source.get())return false;
        auto hr=slot.source->AdviseSink(id,sink,&slot.cookie);
        slot.uncertain=hr==S_OK&&slot.cookie==TF_INVALID_COOKIE;
        return hr==S_OK&&slot.cookie!=TF_INVALID_COOKIE;
    }
public:
    explicit Core(GetThreadMgr getter,Revocation* revocation):revocation_(revocation),getter_(getter){revocation_->retain();}
    ~Core()override{revocation_->release();}
    ULONG add_ref() noexcept override{return static_cast<ULONG>(InterlockedIncrement(&refs_));}
    ULONG release() noexcept override{auto n=InterlockedDecrement(&refs_);if(!n)delete this;return static_cast<ULONG>(n);}
    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID id,void** out)override{
        if(!out)return E_POINTER;*out=nullptr;
        if(id==__uuidof(IUnknown)||id==__uuidof(ITfThreadMgrEventSink))*out=static_cast<ITfThreadMgrEventSink*>(this);
        else if(id==__uuidof(ITfThreadFocusSink))*out=static_cast<ITfThreadFocusSink*>(this);
        else if(id==__uuidof(ITfTextEditSink))*out=static_cast<ITfTextEditSink*>(this);else return E_NOINTERFACE;
        add_ref();return S_OK;
    }
    ULONG STDMETHODCALLTYPE AddRef()override{return add_ref();}
    ULONG STDMETHODCALLTYPE Release()override{return release();}
    HRESULT STDMETHODCALLTYPE OnInitDocumentMgr(ITfDocumentMgr*)override{return event(true);}
    HRESULT STDMETHODCALLTYPE OnUninitDocumentMgr(ITfDocumentMgr*)override{return event(true);}
    HRESULT STDMETHODCALLTYPE OnSetFocus(ITfDocumentMgr*,ITfDocumentMgr*)override{return event(true);}
    HRESULT STDMETHODCALLTYPE OnPushContext(ITfContext*)override{return event(true);}
    HRESULT STDMETHODCALLTYPE OnPopContext(ITfContext*)override{return event(true);}
    HRESULT STDMETHODCALLTYPE OnSetThreadFocus()override{return event(true);}
    HRESULT STDMETHODCALLTYPE OnKillThreadFocus()override{return event(true);}
    HRESULT STDMETHODCALLTYPE OnEndEdit(ITfContext*,TfEditCookie,ITfEditRecord*)override{return event(false);}
    bool start() noexcept override{
        if(!owner()||phase_!=Phase::Constructed)return false;
        phase_=Phase::Starting;busy_=true;retained_=true;add_ref();const auto initial=version();bool ok=false;
        {
            Shape initial_shape;
            if(getter_&&getter_(manager_.put())==S_OK&&manager_.get()&&
               subscribe(manager_.get(),__uuidof(ITfThreadMgrEventSink),static_cast<ITfThreadMgrEventSink*>(this),registrations_[0])&&
               subscribe(manager_.get(),__uuidof(ITfThreadFocusSink),static_cast<ITfThreadFocusSink*>(this),registrations_[1])&&
               load_shape(manager_.get(),initial_shape)){
                ok=true;
                for(unsigned i=0;i<initial_shape.count;++i)if(!subscribe(initial_shape.contexts[i].get(),__uuidof(ITfTextEditSink),static_cast<ITfTextEditSink*>(this),registrations_[i+2])){ok=false;break;}
                if(ok)subscribed_=std::move(initial_shape);
            }
        }
        busy_=false;
        if(!ok||!initial||version()!=initial||phase_!=Phase::Starting){stop();return false;}
        phase_=Phase::Observing;return true;
    }
    Snapshot read() noexcept override{
        Snapshot result{};
        if(!owner()||phase_!=Phase::Observing||busy_||!version())return result;
        busy_=true;result.version_before=version();bool complete=false;
        {
            Registry registry(next_identity_);Shape before,after;
            if(load_shape(manager_.get(),before)&&same_shape(subscribed_,before)&&registry.describe(before,result.before)){
                for(unsigned i=0;i<before.count;++i){
                    auto& item=result.reads[i];item.identity=result.before.contexts[i];item.hresult=E_NOINTERFACE;++result.read_count;
                    Com<ITfContextComposition> compositions;Com<IEnumITfCompositionView> all;Com<ITfCompositionView> view;
                    auto hr=before.contexts[i]->QueryInterface(__uuidof(ITfContextComposition),reinterpret_cast<void**>(compositions.put()));
                    if(hr==S_OK&&compositions.get()){
                        hr=compositions->EnumCompositions(all.put());
                        if(hr==S_OK&&all.get()){ULONG fetched=0;hr=all->Next(1,view.put(),&fetched);item.hresult=hr;item.fetched=fetched;item.object_present=view.get()!=nullptr;}
                    }
                }
                complete=load_shape(manager_.get(),after)&&registry.describe(after,result.after)&&same_shape(subscribed_,after);
            }
        }
        // Release can reenter too. All temporary COM references retire before this check.
        busy_=false;result.version_after=version();
        result.subscriptions_ready=complete&&phase_==Phase::Observing;
        result.candidate=static_cast<std::uint32_t>(classify(result));return result;
    }
    bool stop() noexcept override{
        revocation_->stop();
        if(!owner())return false;
        if(phase_==Phase::Stopped)return true;
        phase_=Phase::Stopping;if(busy_||InterlockedCompareExchange(&callback_depth_,0,0))return false;
        busy_=true;bool clean=true;
        for(unsigned i=4;i>0;--i){auto& slot=registrations_[i-1];
            if(slot.uncertain){clean=false;continue;}
            if(slot.cookie!=TF_INVALID_COOKIE){
                if(slot.source->UnadviseSink(slot.cookie)!=S_OK){clean=false;continue;}
                slot.cookie=TF_INVALID_COOKIE;
            }
            slot.source.reset();
        }
        if(clean){subscribed_=Shape{};manager_.reset();}
        busy_=false;phase_=clean?Phase::Stopped:Phase::RetainedBlocked;
        if(clean&&retained_){retained_=false;release();}return clean;
    }
    Phase phase()const noexcept override{return phase_;}
    std::uint64_t version()const noexcept override{return revocation_->version();}
    std::uint64_t context()const noexcept override{return revocation_->context();}
#ifdef PF_TEST_FIXTURES
    void test_version(std::uint64_t value) noexcept override{revocation_->test_version(value);}
#endif
};
}
Reader* Reader::create(GetThreadMgr getter,Revocation* shared) noexcept{
    auto local=shared?nullptr:new(std::nothrow) LocalRevocation;
    if(!shared&&!local)return nullptr;
    auto core=new(std::nothrow) Core(getter,shared?shared:local);
    if(local)local->release();return core;
}
}
