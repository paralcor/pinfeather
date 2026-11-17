#include "native_ime_tsf.h"
#ifdef PF_TEST_FIXTURES
#include <new>
#include <limits>

namespace {
using namespace pf_tsf;
struct Manager;struct Document;struct Context;
struct Env {
    Manager* manager=nullptr;Document* document=nullptr;Document* other=nullptr;
    Context* contexts[3]{};Context* alias=nullptr;Reader* reader=nullptr;
    unsigned scenario=0,count=1,advise_calls=0,unadvise_calls=0,focus_calls=0,enum_calls=0,next_calls=0;
    unsigned forbidden=0,subscriptions=0,getters=0,callbacks=0,checks=0,triggered=0;
    long extra=0;bool reading=false,fail_unadvise=false;
    bool composition_override=false;unsigned active_mask=0,composition_next[3]{};
    HRESULT forbid(){++forbidden;return E_NOTIMPL;}
    void event(unsigned kind=7);
    void trigger(unsigned point);
    void check(bool value,unsigned bit){if(!value)checks|=bit;}
};
struct Node {
    Env& e;ULONG refs=1;bool heap;
    Node(Env& env,bool dynamic=false):e(env),heap(dynamic){if(heap)++e.extra;}
    virtual ~Node()=default;
    ULONG more(){++e.extra;return ++refs;}
    ULONG less(){--e.extra;auto n=--refs;if(!n&&heap)delete this;return n;}
};
#define REFS ULONG STDMETHODCALLTYPE AddRef()override{return more();} ULONG STDMETHODCALLTYPE Release()override{return less();}
#define NO(method,...) HRESULT STDMETHODCALLTYPE method(__VA_ARGS__)override{return e.forbid();}
template<class T>HRESULT give(T* value,T** out){*out=value;if(value)value->AddRef();return S_OK;}
struct Slots {
    Env& e;IUnknown* sinks[2]{};GUID ids[2]{};
    explicit Slots(Env& env):e(env){}
    HRESULT advise(REFIID id,IUnknown* value,DWORD* cookie){
        *cookie=TF_INVALID_COOKIE;unsigned call=++e.advise_calls;
        if((e.scenario>=22&&e.scenario<=25&&call==e.scenario-21)||e.scenario==26)return e.scenario==26?S_OK:E_FAIL;
        for(unsigned i=0;i<2;++i)if(!sinks[i]){
            void* p=nullptr;if(value->QueryInterface(id,&p)!=S_OK||!p)return E_NOINTERFACE;
            sinks[i]=static_cast<IUnknown*>(p);ids[i]=id;*cookie=i+1;++e.subscriptions;e.trigger(1);return S_OK;
        }return E_FAIL;
    }
    HRESULT unadvise(DWORD cookie){
        ++e.unadvise_calls;if(e.fail_unadvise)return E_FAIL;
        if(cookie<1||cookie>2||!sinks[cookie-1])return E_INVALIDARG;
        e.trigger(4);auto old=sinks[cookie-1];sinks[cookie-1]=nullptr;--e.subscriptions;old->Release();return S_OK;
    }
};
struct View final:Node,ITfCompositionView {
    explicit View(Env& e):Node(e){} REFS
    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID id,void** out)override{*out=nullptr;if(id==__uuidof(IUnknown)||id==__uuidof(ITfCompositionView)){*out=static_cast<ITfCompositionView*>(this);AddRef();return S_OK;}return E_NOINTERFACE;}
    NO(GetOwnerClsid,CLSID*) NO(GetRange,ITfRange**)
};
struct CompositionEnum final:Node,IEnumITfCompositionView {
    View& view;bool composing;unsigned index;
    CompositionEnum(Env& e,View& v,bool active,unsigned i):Node(e,true),view(v),composing(active),index(i){} REFS
    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID id,void** out)override{*out=nullptr;if(id==__uuidof(IUnknown)||id==__uuidof(IEnumITfCompositionView)){*out=static_cast<IEnumITfCompositionView*>(this);AddRef();return S_OK;}return E_NOINTERFACE;}
    HRESULT STDMETHODCALLTYPE Next(ULONG n,ITfCompositionView** out,ULONG* fetched)override{
        ++e.next_calls;++e.composition_next[index];*out=nullptr;*fetched=0;if(n!=1)return e.forbid();e.trigger(2);
        HRESULT hr=composing?S_OK:S_FALSE;bool object=composing;*fetched=composing?1:0;
        switch(e.scenario){case 10:hr=E_FAIL;break;case 11:hr=S_OK;break;case 12:hr=S_FALSE;*fetched=1;object=true;break;
        case 13:hr=S_OK;*fetched=1;break;case 14:object=true;break;case 15:hr=S_OK;*fetched=2;object=true;break;
        case 44:hr=E_FAIL;*fetched=1;object=true;break;}
        if(object)give<ITfCompositionView>(&view,out);return hr;
    }
    NO(Clone,IEnumITfCompositionView**) NO(Reset) NO(Skip,ULONG)
    ~CompositionEnum(){if(e.scenario==30&&e.reading&&!e.triggered){++e.triggered;e.event();}}
};
struct Context final:Node,ITfContext,ITfContextComposition,ITfSource {
    Context* canonical;Slots slots;View view;unsigned index;
    Context(Env& e,unsigned i,Context* identity=nullptr):Node(e),canonical(identity?identity:this),slots(e),view(e),index(i){} REFS
    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID id,void** out)override{
        *out=nullptr;if(e.scenario==47&&id==__uuidof(IUnknown))return E_NOINTERFACE;
        if(id==__uuidof(IUnknown)){*out=static_cast<ITfContext*>(canonical);canonical->AddRef();return S_OK;}
        if(id==__uuidof(ITfContext))*out=static_cast<ITfContext*>(this);
        else if(id==__uuidof(ITfContextComposition)){if(e.scenario==7)return E_NOINTERFACE;*out=static_cast<ITfContextComposition*>(canonical);}
        else if(id==__uuidof(ITfSource))*out=static_cast<ITfSource*>(canonical);else return E_NOINTERFACE;
        static_cast<IUnknown*>(*out)->AddRef();return S_OK;
    }
    HRESULT STDMETHODCALLTYPE EnumCompositions(IEnumITfCompositionView** out)override{
        *out=nullptr;if(e.scenario==8)return E_FAIL;if(e.scenario==9)return S_OK;
        const bool composing=e.composition_override?(e.active_mask&(1u<<index))!=0:(e.scenario==2&&index==0)||(e.scenario==3&&index==1);
        *out=new(std::nothrow) CompositionEnum(e,view,composing,index);return *out?S_OK:E_OUTOFMEMORY;
    }
    HRESULT STDMETHODCALLTYPE AdviseSink(REFIID id,IUnknown* value,DWORD* cookie)override{return slots.advise(id,value,cookie);}
    HRESULT STDMETHODCALLTYPE UnadviseSink(DWORD cookie)override{return slots.unadvise(cookie);}
    NO(RequestEditSession,TfClientId,ITfEditSession*,DWORD,HRESULT*) NO(InWriteSession,TfClientId,BOOL*)
    NO(GetSelection,TfEditCookie,ULONG,ULONG,TF_SELECTION*,ULONG*) NO(SetSelection,TfEditCookie,ULONG,const TF_SELECTION*)
    NO(GetStart,TfEditCookie,ITfRange**) NO(GetEnd,TfEditCookie,ITfRange**) NO(GetActiveView,ITfContextView**)
    NO(EnumViews,IEnumTfContextViews**) NO(GetStatus,TF_STATUS*) NO(GetProperty,REFGUID,ITfProperty**)
    NO(GetAppProperty,REFGUID,ITfReadOnlyProperty**) NO(TrackProperties,const GUID**,ULONG,const GUID**,ULONG,ITfReadOnlyProperty**)
    NO(EnumProperties,IEnumTfProperties**) NO(GetDocumentMgr,ITfDocumentMgr**) NO(CreateRangeBackup,TfEditCookie,ITfRange*,ITfRangeBackup**)
    NO(StartComposition,TfEditCookie,ITfRange*,ITfCompositionSink*,ITfComposition**)
    NO(FindComposition,TfEditCookie,ITfRange*,IEnumITfCompositionView**) NO(TakeOwnership,TfEditCookie,ITfCompositionView*,ITfCompositionSink*,ITfComposition**)
};
struct ContextEnum final:Node,IEnumTfContexts {
    unsigned index=0;
    explicit ContextEnum(Env& e):Node(e,true){} REFS
    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID id,void** out)override{*out=nullptr;if(id==__uuidof(IUnknown)||id==__uuidof(IEnumTfContexts)){*out=static_cast<IEnumTfContexts*>(this);AddRef();return S_OK;}return E_NOINTERFACE;}
    HRESULT STDMETHODCALLTYPE Next(ULONG n,ITfContext** out,ULONG* fetched)override{
        *out=nullptr;*fetched=0;if(n!=1)return e.forbid();if(e.scenario==45)return S_OK;
        if(index>=e.count)return S_FALSE;
        auto c=e.contexts[(e.scenario==18||e.scenario==33&&e.enum_calls>=3)?0:index];
        if(e.scenario==31&&e.reading&&index==0)c=e.alias;
        ++index;*fetched=1;return give<ITfContext>(c,out);
    }
    NO(Clone,IEnumTfContexts**) NO(Reset) NO(Skip,ULONG)
};
struct Document final:Node,ITfDocumentMgr {
    explicit Document(Env& e):Node(e){} REFS
    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID id,void** out)override{*out=nullptr;if(id==__uuidof(IUnknown)||id==__uuidof(ITfDocumentMgr)){*out=static_cast<ITfDocumentMgr*>(this);AddRef();return S_OK;}return E_NOINTERFACE;}
    HRESULT STDMETHODCALLTYPE GetTop(ITfContext** out)override{e.trigger(3);return give<ITfContext>(e.count?e.contexts[e.scenario==19?0:e.count-1]:nullptr,out);}
    HRESULT STDMETHODCALLTYPE GetBase(ITfContext** out)override{return give<ITfContext>(e.count?e.contexts[0]:nullptr,out);}
    HRESULT STDMETHODCALLTYPE EnumContexts(IEnumTfContexts** out)override{
        ++e.enum_calls;*out=nullptr;if(e.scenario==20)return E_FAIL;if(e.scenario==46)return S_OK;
        *out=new(std::nothrow) ContextEnum(e);return *out?S_OK:E_OUTOFMEMORY;
    }
    NO(CreateContext,TfClientId,DWORD,IUnknown*,ITfContext**,TfEditCookie*) NO(Push,ITfContext*) NO(Pop,DWORD)
};
struct Manager final:Node,ITfThreadMgr,ITfSource {
    Slots slots;explicit Manager(Env& e):Node(e),slots(e){} REFS
    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID id,void** out)override{
        *out=nullptr;if(id==__uuidof(IUnknown)||id==__uuidof(ITfThreadMgr))*out=static_cast<ITfThreadMgr*>(this);
        else if(id==__uuidof(ITfSource)){if(e.scenario==21)return E_NOINTERFACE;*out=static_cast<ITfSource*>(this);}else return E_NOINTERFACE;
        AddRef();return S_OK;
    }
    HRESULT STDMETHODCALLTYPE GetFocus(ITfDocumentMgr** out)override{++e.focus_calls;return give<ITfDocumentMgr>(e.scenario==32&&e.focus_calls>=3?e.other:e.document,out);}
    HRESULT STDMETHODCALLTYPE AdviseSink(REFIID id,IUnknown* value,DWORD* cookie)override{return slots.advise(id,value,cookie);}
    HRESULT STDMETHODCALLTYPE UnadviseSink(DWORD cookie)override{return slots.unadvise(cookie);}
    NO(Activate,TfClientId*) NO(Deactivate) NO(CreateDocumentMgr,ITfDocumentMgr**) NO(EnumDocumentMgrs,IEnumTfDocumentMgrs**)
    NO(SetFocus,ITfDocumentMgr*) NO(AssociateFocus,HWND,ITfDocumentMgr*,ITfDocumentMgr**) NO(IsThreadFocus,BOOL*)
    NO(GetFunctionProvider,REFCLSID,ITfFunctionProvider**) NO(EnumFunctionProviders,IEnumTfFunctionProviders**) NO(GetGlobalCompartment,ITfCompartmentMgr**)
};
thread_local Env* active=nullptr;
HRESULT WINAPI getter(ITfThreadMgr** out){
    auto& e=*active;++e.getters;*out=nullptr;if(e.scenario==4)return E_FAIL;if(e.scenario==5)return S_OK;
    return give<ITfThreadMgr>(e.manager,out);
}
void Env::event(unsigned kind){
    ++callbacks;for(unsigned i=0;i<2;++i){auto sink=manager->slots.sinks[i];if(!sink)continue;
        if(manager->slots.ids[i]==__uuidof(ITfThreadMgrEventSink)){
            auto p=static_cast<ITfThreadMgrEventSink*>(sink);
            switch(kind){case 0:p->OnInitDocumentMgr(document);break;case 1:p->OnUninitDocumentMgr(document);break;
            case 2:p->OnSetFocus(document,nullptr);break;case 3:p->OnPushContext(contexts[0]);break;case 4:p->OnPopContext(contexts[0]);break;}
        }else if(manager->slots.ids[i]==__uuidof(ITfThreadFocusSink)){
            auto p=static_cast<ITfThreadFocusSink*>(sink);if(kind==5)p->OnSetThreadFocus();if(kind==6)p->OnKillThreadFocus();
        }
    }
    if(kind==7&&contexts[0]->slots.sinks[0])static_cast<ITfTextEditSink*>(contexts[0]->slots.sinks[0])->OnEndEdit(contexts[0],0,nullptr);
}
void Env::trigger(unsigned point){
    if(triggered)return;
    if((scenario==27&&point==1)||(scenario==28&&reading&&point==2)||(scenario==29&&reading&&point==3)||
       (scenario==38&&reading&&point==2)||(scenario==39&&reading&&point==2)||(scenario==43&&point==4)){
        ++triggered;auto before=reader->version();event(point==1?2:7);
        check(before==0?reader->version()==0:reader->version()!=before,1);
        if(scenario==38)check(reader->read().candidate==0,2);
        if(scenario==39||scenario==43)check(!reader->stop(),4);
    }
}
struct Fixture {
    Env e;Context a,b,c,alias;Document doc,other;Manager manager;
    explicit Fixture(unsigned scenario):a(e,0),b(e,1),c(e,2),alias(e,0,&a),doc(e),other(e),manager(e){
        e.scenario=scenario;e.manager=&manager;e.document=&doc;e.other=&other;
        e.contexts[0]=&a;e.contexts[1]=&b;e.contexts[2]=&c;e.alias=&alias;
        e.count=(scenario==1||scenario==3||scenario==18||scenario==19||scenario==25||scenario==33||scenario==50)?2:scenario==16?0:scenario==17?3:1;
        e.composition_override=scenario==49||scenario==50;e.active_mask=scenario==50?3:1;
    }
};
// An unconfirmed registration has no safe cookie to remove. Keep its fake owner
// alive until the unit-test process exits, exactly as the native retention rule.
thread_local Fixture* unconfirmed_registration=nullptr;
}

extern "C" bool pf_tsf_test_case(std::uint32_t scenario,pf_tsf::TestReport* out){
    if(!out||scenario>50||(scenario==26&&unconfirmed_registration))return false;*out={};
    auto fixture=new(std::nothrow) Fixture(scenario);if(!fixture)return false;auto& e=fixture->e;
    active=&e;auto reader=Reader::create(scenario==6?nullptr:getter);if(!reader){active=nullptr;delete fixture;return false;}e.reader=reader;
    out->started=reader->start();
    if(out->started){
        if(scenario==36)reader->test_version(0);
        if(scenario==37){reader->test_version(std::numeric_limits<std::uint64_t>::max());e.event();}
        if(scenario==35){for(unsigned k=0;k<8;++k){auto version=reader->version();auto calls=e.next_calls;e.event(k);e.check(reader->version()==version+1&&e.next_calls==calls,8);}}
        if(scenario==41){auto calls=e.advise_calls;e.check(!reader->start()&&e.advise_calls==calls,16);}
        if(scenario==49||scenario==50){
            const auto context=reader->context();
            auto read=[&](Candidate expected){
                const auto version=reader->version();const auto calls=e.next_calls;const auto refs=e.extra;
                unsigned per_context[2]={e.composition_next[0],e.composition_next[1]};
                e.reading=true;out->sample=reader->read();e.reading=false;
                e.check(out->sample.candidate==static_cast<unsigned>(expected),131072);
                e.check(version&&out->sample.version_before==version&&out->sample.version_after==version,262144);
                e.check(e.next_calls==calls+e.count,524288);
                for(unsigned i=0;i<e.count;++i)e.check(e.composition_next[i]==per_context[i]+1,524288);
                e.check(e.getters==1&&e.advise_calls==e.count+2&&e.subscriptions==e.count+2,1048576);
                e.check(e.extra==refs,4194304);
                e.check(reader->context()==context,8388608);
            };
            auto change=[&](unsigned mask,unsigned changed){
                e.active_mask=mask;const auto version=reader->version();const auto calls=e.next_calls;
                auto sink=e.contexts[changed]->slots.sinks[0];
                e.check(sink!=nullptr,2097152);
                if(sink){++e.callbacks;e.check(static_cast<ITfTextEditSink*>(sink)->OnEndEdit(e.contexts[changed],0,nullptr)==S_OK,2097152);}
                e.check(reader->version()==version+1&&e.next_calls==calls&&reader->context()==context,2097152);
            };
            read(Candidate::Composing);
            if(scenario==49){
                change(0,0);read(Candidate::NoComposition);
                change(1,0);read(Candidate::Composing);
            }else{
                change(2,0);read(Candidate::Composing);
                change(0,1);read(Candidate::NoComposition);
            }
        }else{e.reading=true;out->sample=reader->read();e.reading=false;}
        if(scenario==34){auto v=out->sample.version_after;e.event();e.check(reader->version()!=v,32);}
        if(scenario==36||scenario==37){e.event();e.check(reader->version()==0,64);}
        if(scenario==40){e.fail_unadvise=true;e.check(!reader->stop(),128);e.check(reader->version()==0&&reader->phase()==Phase::RetainedBlocked&&e.subscriptions>0&&e.extra>0,256);e.event();e.check(reader->version()==0,512);e.fail_unadvise=false;}
        if(scenario==48){auto p=fixture->a.slots.sinks[0];if(p){p->AddRef();e.check(reader->stop(),1024);static_cast<ITfTextEditSink*>(p)->OnEndEdit(&fixture->a,0,nullptr);e.check(reader->version()==0,2048);p->Release();}else e.check(false,4096);}
    }
    out->stopped=reader->stop();
    if(scenario==41){auto calls=e.unadvise_calls;e.check(reader->stop()&&e.unadvise_calls==calls,8192);}
    if(scenario==42)e.check(reader->read().candidate==0,16384);
    e.check(reader->phase()==(scenario==26?Phase::RetainedBlocked:Phase::Stopped),32768);
    e.check(reader->release()==(scenario==26?1:0),65536);
    out->checks_failed=e.checks;out->forbidden=e.forbidden;out->active_subscriptions=e.subscriptions;
    out->extra_refs=static_cast<std::uint32_t>(e.extra);out->getter_calls=e.getters;out->callbacks=e.callbacks;
    active=nullptr;if(scenario==26)unconfirmed_registration=fixture;else delete fixture;return true;
}
extern "C" void* pf_tsf_fixture_create(unsigned scenario){
    if(scenario>48||scenario==26)return nullptr;
    auto fixture=new(std::nothrow) Fixture(scenario);if(fixture)active=&fixture->e;return fixture;
}
extern "C" pf_tsf::Reader* pf_tsf_fixture_reader(void* opaque,pf_tsf::Revocation* shared){
    auto f=static_cast<Fixture*>(opaque);if(!f)return nullptr;active=&f->e;
    auto reader=pf_tsf::Reader::create(getter,shared);f->e.reader=reader;f->e.reading=true;return reader;
}
extern "C" void pf_tsf_fixture_event(void* opaque,unsigned event){auto f=static_cast<Fixture*>(opaque);if(f){active=&f->e;f->e.event(event);}}
extern "C" void pf_tsf_fixture_fail_stop(void* opaque,bool fail){auto f=static_cast<Fixture*>(opaque);if(f)f->e.fail_unadvise=fail;}
extern "C" bool pf_tsf_fixture_destroy(void* opaque){
    auto f=static_cast<Fixture*>(opaque);if(!f)return true;
    if(f->e.extra||f->e.subscriptions||f->e.forbidden)return false;
    if(active==&f->e)active=nullptr;delete f;return true;
}
#undef NO
#undef REFS
#endif
