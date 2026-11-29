#include <array>
#include <atomic>
#include <cstdint>
#include <limits>
#include <memory>
#include <sstream>
#include <utility>

namespace selection {
using u64=std::uint64_t;
enum class Event:unsigned {Text,Selection,Structure};
enum class Phase:unsigned {Created,Subscribing,Captured,Away,Returned,Compared,Revoked,Stopping,Stopped,RetainedUnknown};
enum class Reason:unsigned {None,Changed,Cancelled,Deadline,Thread,Stage,Busy,Initialize,Identity,Subscribe,Read,MissingRange,MultipleRanges,Container,DifferentRange,Exception};
const char* phase_name(Phase p)noexcept{
    switch(p){case Phase::Created:return "created";case Phase::Subscribing:return "subscribing";case Phase::Captured:return "captured";case Phase::Away:return "away";case Phase::Returned:return "returned";case Phase::Compared:return "compared";case Phase::Revoked:return "revoked";case Phase::Stopping:return "stopping";case Phase::Stopped:return "stopped";default:return "retained_unknown";}
}
const char* reason_name(Reason r)noexcept{
    switch(r){case Reason::None:return "none";case Reason::Changed:return "changed";case Reason::Cancelled:return "cancelled";case Reason::Deadline:return "deadline";case Reason::Thread:return "thread";case Reason::Stage:return "stage";case Reason::Busy:return "busy";case Reason::Initialize:return "initialize";case Reason::Identity:return "identity";case Reason::Subscribe:return "subscribe";case Reason::Read:return "read";case Reason::MissingRange:return "missing_range";case Reason::MultipleRanges:return "multiple_ranges";case Reason::Container:return "container";case Reason::DifferentRange:return "different_range";default:return "exception";}
}
class Signal {
    std::atomic<u64> version_{1},events_{0};
    std::atomic<Reason> reason_{Reason::None};
    std::atomic<unsigned> active_{0};
    std::atomic<bool> revoked_{false};
public:
    void note(Reason r)noexcept{if(r!=Reason::None){auto expected=Reason::None;reason_.compare_exchange_strong(expected,r);}}
    void close(Reason r=Reason::None)noexcept{version_.store(0,std::memory_order_release);revoked_.store(true,std::memory_order_release);note(r);}
    void changed()noexcept{
        auto current=version_.load(std::memory_order_acquire);
        while(current&&!version_.compare_exchange_weak(current,current==std::numeric_limits<u64>::max()?0:current+1,std::memory_order_acq_rel)){}
        revoked_.store(true,std::memory_order_release);note(Reason::Changed);
        auto count=events_.load(std::memory_order_relaxed);
        while(count!=std::numeric_limits<u64>::max()&&!events_.compare_exchange_weak(count,count+1,std::memory_order_relaxed)){}
    }
    u64 version()const noexcept{return version_.load(std::memory_order_acquire);}
    u64 events()const noexcept{return events_.load(std::memory_order_acquire);}
    Reason reason()const noexcept{return reason_.load(std::memory_order_acquire);}
    unsigned active()const noexcept{return active_.load(std::memory_order_acquire);}
    bool valid(u64 pinned)const noexcept{return pinned!=0&&version()==pinned&&!revoked_.load(std::memory_order_acquire);}
    void enter()noexcept{changed();active_.fetch_add(1,std::memory_order_acq_rel);}
    void leave()noexcept{active_.fetch_sub(1,std::memory_order_acq_rel);}
#ifdef PF_SELECTION_TESTS
    void test_version(u64 v)noexcept{version_.store(v);}
#endif
};
class Entry {
    std::shared_ptr<Signal> signal_;
public:
    explicit Entry(std::shared_ptr<Signal> s):signal_(std::move(s)){if(signal_)signal_->enter();}
    Entry(const Entry&)=delete;Entry& operator=(const Entry&)=delete;
    Entry(Entry&&)=default;
    ~Entry(){if(signal_)signal_->leave();}
};
class Callback {
    std::shared_ptr<Signal> signal_;
public:
    explicit Callback(std::shared_ptr<Signal> s):signal_(std::move(s)){}
    Entry enter()const{return Entry(signal_);}
    void fire()const{auto active=enter();}
};
struct Range {unsigned count=0;bool belongs=false,degenerate=false,equal=false;};
class Ops {
public:
    virtual bool owner_thread()const noexcept=0;
    virtual u64 now()const noexcept=0;
    virtual bool begin()=0;
    virtual bool identity()=0;
    virtual bool subscribe(Event,const Callback&)=0;
    virtual bool original(Range&)=0;
    virtual bool expected_away()=0;
    virtual bool compare(Range&)=0;
    virtual bool unsubscribe(Event)=0;
    virtual void release_ranges()=0;
    virtual bool finish()=0;
    virtual ~Ops()=default;
};
struct Record {
    Phase phase=Phase::Created;Reason reason=Reason::None;u64 captured_version=0,current_version=0,event_count=0;
    unsigned range_count=0;bool degenerate=false,range_equal=false,candidate_consistent=false,cleanup_confirmed=false;
    static constexpr bool product_permission=false;
};
std::string to_json(const Record& r){
    std::ostringstream out;out<<"{\"schema\":1,\"kind\":\"selection_candidate\",\"phase\":\""<<phase_name(r.phase)<<"\",\"reason\":\""<<reason_name(r.reason)
        <<"\",\"captured_version\":"<<r.captured_version<<",\"current_version\":"<<r.current_version<<",\"event_count\":"<<r.event_count
        <<",\"range_count\":"<<r.range_count<<",\"degenerate\":"<<(r.degenerate?"true":"false")<<",\"range_equal\":"<<(r.range_equal?"true":"false")
        <<",\"candidate_consistent\":"<<(r.candidate_consistent?"true":"false")<<",\"cleanup_confirmed\":"<<(r.cleanup_confirmed?"true":"false")<<",\"product_permission\":false}";
    return out.str();
}
// Ops outlives Core; callbacks retain Signal without retaining either object.
class Core {
    Ops& ops_;std::shared_ptr<Signal> signal_=std::make_shared<Signal>();
    std::atomic<Phase> phase_{Phase::Created};u64 deadline_,pinned_=0;
    bool busy_=false,begun_=false;std::array<bool,3> attempted_{};Range range_;
    bool reject(Reason reason)noexcept{
        signal_->close(reason);auto p=phase_.load();if(p!=Phase::Stopped&&p!=Phase::RetainedUnknown)phase_.store(Phase::Revoked);return false;
    }
    bool valid()noexcept{
        if(!ops_.owner_thread())return reject(Reason::Thread);
        if(ops_.now()>=deadline_)return reject(Reason::Deadline);
        if(!signal_->valid(pinned_?pinned_:1))return reject(signal_->reason()==Reason::None?Reason::Changed:signal_->reason());
        return true;
    }
    struct Busy{Core& c;explicit Busy(Core& c):c(c){c.busy_=true;}~Busy(){c.busy_=false;}};
    bool range_valid(const Range& r){
        if(r.count==0)return reject(Reason::MissingRange);
        if(r.count!=1)return reject(Reason::MultipleRanges);
        if(!r.belongs)return reject(Reason::Container);return true;
    }
public:
    Core(Ops& ops,u64 deadline):ops_(ops),deadline_(deadline){}
    Core(const Core&)=delete;Core& operator=(const Core&)=delete;
    ~Core(){stop();}
    std::shared_ptr<Signal> signal()const{return signal_;}
    void cancel()noexcept{signal_->close(Reason::Cancelled);}
    bool capture()noexcept{
        if(!ops_.owner_thread())return reject(Reason::Thread);
        if(busy_)return reject(Reason::Busy);
        if(phase_.load()!=Phase::Created)return reject(Reason::Stage);
        if(!valid())return false;Busy active(*this);phase_.store(Phase::Subscribing);pinned_=signal_->version();
        try{
            begun_=true;if(!ops_.begin())return reject(Reason::Initialize);if(!valid())return false;
            if(!ops_.identity())return reject(Reason::Identity);if(!valid())return false;
            for(unsigned i=0;i<3;++i){attempted_[i]=true;if(!ops_.subscribe(Event(i),Callback(signal_)))return reject(Reason::Subscribe);if(!valid())return false;}
            if(!ops_.original(range_))return reject(Reason::Read);
            if(!range_valid(range_))return false;if(!valid())return false;
            if(!ops_.identity())return reject(Reason::Identity);if(!valid())return false;
            phase_.store(Phase::Captured);return true;
        }catch(...){return reject(Reason::Exception);}
    }
    bool away()noexcept{
        if(!ops_.owner_thread())return reject(Reason::Thread);if(busy_)return reject(Reason::Busy);
        if(phase_.load()!=Phase::Captured)return reject(Reason::Stage);if(!valid())return false;Busy active(*this);
        try{if(!ops_.expected_away())return reject(Reason::Identity);if(!valid())return false;phase_.store(Phase::Away);return true;}catch(...){return reject(Reason::Exception);}
    }
    bool returned()noexcept{
        if(!ops_.owner_thread())return reject(Reason::Thread);if(busy_)return reject(Reason::Busy);
        if(phase_.load()!=Phase::Away)return reject(Reason::Stage);if(!valid())return false;Busy active(*this);
        try{if(!ops_.identity())return reject(Reason::Identity);if(!valid())return false;phase_.store(Phase::Returned);return true;}catch(...){return reject(Reason::Exception);}
    }
    bool compare()noexcept{
        if(!ops_.owner_thread())return reject(Reason::Thread);if(busy_)return reject(Reason::Busy);
        if(phase_.load()!=Phase::Returned)return reject(Reason::Stage);if(!valid())return false;Busy active(*this);
        try{
            if(!ops_.identity())return reject(Reason::Identity);if(!valid())return false;
            Range now;if(!ops_.compare(now))return reject(Reason::Read);
            if(!range_valid(now))return false;range_.equal=now.equal;
            if(!valid())return false;if(!ops_.identity())return reject(Reason::Identity);if(!valid())return false;
            if(!now.equal||now.degenerate!=range_.degenerate)return reject(Reason::DifferentRange);phase_.store(Phase::Compared);return true;
        }catch(...){return reject(Reason::Exception);}
    }
    bool stop()noexcept{
        signal_->close();
        if(!ops_.owner_thread()){phase_.store(Phase::RetainedUnknown);return false;}
        if(phase_.load()==Phase::Stopped)return true;
        phase_.store(Phase::Stopping);
        if(busy_||signal_->active()){phase_.store(Phase::RetainedUnknown);return false;}
        Busy active(*this);bool clean=true;
        try{
            for(unsigned i=3;i>0;--i)if(attempted_[i-1]){if(ops_.unsubscribe(Event(i-1)))attempted_[i-1]=false;else clean=false;}
            if(!clean||signal_->active()){phase_.store(Phase::RetainedUnknown);return false;}
            if(begun_){ops_.release_ranges();if(signal_->active()||!ops_.finish()){phase_.store(Phase::RetainedUnknown);return false;}begun_=false;}
            phase_.store(Phase::Stopped);return true;
        }catch(...){phase_.store(Phase::RetainedUnknown);return false;}
    }
    Record snapshot()noexcept{
        if(!ops_.owner_thread()){Record r;r.phase=phase_.load();r.reason=Reason::Thread;r.current_version=signal_->version();r.event_count=signal_->events();return r;}
        if(phase_.load()<=Phase::Compared){
            if(ops_.now()>=deadline_)reject(Reason::Deadline);
            else if(!signal_->valid(pinned_?pinned_:1))reject(signal_->reason()==Reason::None?Reason::Changed:signal_->reason());
        }
        Record r;r.phase=phase_.load();r.reason=signal_->reason();r.captured_version=pinned_;r.current_version=signal_->version();r.event_count=signal_->events();
        r.range_count=range_.count;r.degenerate=range_.degenerate;r.range_equal=range_.equal;
        r.candidate_consistent=r.phase==Phase::Compared&&signal_->valid(pinned_)&&ops_.now()<deadline_;
        r.cleanup_confirmed=r.phase==Phase::Stopped;return r;
    }
};
}

#ifndef PF_SELECTION_TESTS
#define NOMINMAX
#include <windows.h>
#include <UIAutomation.h>
#include "capability_target.h"
namespace selection {
template<class T>class Com {
    T* p_=nullptr;
public:
    Com()=default;Com(const Com&)=delete;Com& operator=(const Com&)=delete;
    ~Com(){reset();}T* get()const{return p_;}T** put(){reset();return &p_;}
    T* operator->()const{return p_;}void reset(){if(p_){auto old=p_;p_=nullptr;old->Release();}}
};
class Sink final:public IUIAutomationEventHandler,public IUIAutomationStructureChangedEventHandler {
    std::atomic<ULONG> refs_{1};Callback callback_;
public:
    explicit Sink(const Callback& c):callback_(c){}
    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID id,void** out)override{
        if(!out)return E_POINTER;*out=nullptr;
        if(id==IID_IUnknown||id==__uuidof(IUIAutomationEventHandler))*out=static_cast<IUIAutomationEventHandler*>(this);
        else if(id==__uuidof(IUIAutomationStructureChangedEventHandler))*out=static_cast<IUIAutomationStructureChangedEventHandler*>(this);
        else return E_NOINTERFACE;AddRef();return S_OK;
    }
    ULONG STDMETHODCALLTYPE AddRef()override{return refs_.fetch_add(1)+1;}
    ULONG STDMETHODCALLTYPE Release()override{auto n=refs_.fetch_sub(1)-1;if(!n)delete this;return n;}
    HRESULT STDMETHODCALLTYPE HandleAutomationEvent(IUIAutomationElement*,EVENTID)override{callback_.fire();return S_OK;}
    HRESULT STDMETHODCALLTYPE HandleStructureChangedEvent(IUIAutomationElement*,StructureChangeType,SAFEARRAY*)override{callback_.fire();return S_OK;}
};
struct AwayWindow {std::uint64_t window=0,created=0;DWORD pid=0;};
class Native final:public Ops {
    struct Bundle {
        Com<IUIAutomation> automation;Com<IUIAutomationElement> bound;Com<IUIAutomationTextPattern> pattern;
        Com<IUIAutomationTextRange> original;std::array<Sink*,3> sinks{};HANDLE thread=nullptr;
        ~Bundle(){for(auto s:sinks)if(s)s->Release();if(thread)CloseHandle(thread);}
    };
    cap_target::Observation expected_;u64 thread_created_;AwayWindow away_;DWORD thread_=GetCurrentThreadId();bool apartment_=false,finished_=false;
    std::unique_ptr<Bundle> bundle_;
    static EVENTID event_id(Event e){return e==Event::Text?UIA_Text_TextChangedEventId:UIA_Text_TextSelectionChangedEventId;}
    bool belongs(IUIAutomationTextRange* range){
        if(!range||!bundle_)return false;
        Com<IUIAutomationElement> current;if(range->GetEnclosingElement(current.put())!=S_OK||!current.get())return false;
        Com<IUIAutomationTreeWalker> walker;if(bundle_->automation->get_RawViewWalker(walker.put())!=S_OK||!walker.get())return false;
        for(unsigned n=0;n<9&&current.get();++n){
            BOOL same=FALSE;if(bundle_->automation->CompareElements(current.get(),bundle_->bound.get(),&same)!=S_OK)return false;if(same==TRUE)return true;
            int pid=0;if(current->get_CurrentProcessId(&pid)!=S_OK||pid!=int(expected_.pid))return false;
            Com<IUIAutomationElement> parent;if(walker->GetParentElement(current.get(),parent.put())!=S_OK||!parent.get())return false;
            // Retain the new pointer before releasing the previous traversal node.
            parent->AddRef();auto raw=parent.get();current.reset();*current.put()=raw;
        }return false;
    }
    bool selection(Com<IUIAutomationTextRange>& range,Range& facts){
        Com<IUIAutomationTextRangeArray> ranges;
        if(!bundle_||bundle_->pattern->GetSelection(ranges.put())!=S_OK)return false;
        if(!ranges.get()){facts.count=0;return true;}
        int count=0;if(ranges->get_Length(&count)!=S_OK||count<0)return false;facts.count=unsigned(count);
        if(count!=1)return true;
        if(ranges->GetElement(0,range.put())!=S_OK||!range.get())return false;
        facts.belongs=belongs(range.get());int difference=0;
        if(range->CompareEndpoints(TextPatternRangeEndpoint_Start,range.get(),TextPatternRangeEndpoint_End,&difference)!=S_OK)return false;
        facts.degenerate=difference==0;return true;
    }
public:
    Native(const cap_target::Observation& expected,u64 thread_created,AwayWindow away):expected_(expected),thread_created_(thread_created),away_(away){}
    ~Native(){
        // Unconfirmed subscriptions retain the capsule until the bounded reader exits.
        if(!finished_&&(bundle_||apartment_)){bundle_.release();return;}
    }
    bool owner_thread()const noexcept override{return GetCurrentThreadId()==thread_;}
    u64 now()const noexcept override{return GetTickCount64();}
    bool begin()override{
        if(!owner_thread()||bundle_||apartment_||!expected_.count||expected_.count>64||!thread_created_||!away_.window||away_.window==expected_.window||!away_.pid||!away_.created)return false;
        auto hr=CoInitializeEx(nullptr,COINIT_MULTITHREADED);if(hr!=S_OK&&hr!=S_FALSE)return false;apartment_=true;bundle_=std::make_unique<Bundle>();
        bundle_->thread=OpenThread(THREAD_QUERY_LIMITED_INFORMATION|SYNCHRONIZE,FALSE,expected_.tid);if(!bundle_->thread)return false;
        if(CoCreateInstance(CLSID_CUIAutomation,nullptr,CLSCTX_INPROC_SERVER,IID_PPV_ARGS(bundle_->automation.put()))!=S_OK||!bundle_->automation.get())return false;
        if(bundle_->automation->GetFocusedElement(bundle_->bound.put())!=S_OK||!bundle_->bound.get())return false;
        if(bundle_->bound->GetCurrentPatternAs(UIA_TextPatternId,IID_PPV_ARGS(bundle_->pattern.put()))!=S_OK||!bundle_->pattern.get())return false;
        SupportedTextSelection supported=SupportedTextSelection_None;
        return bundle_->pattern->get_SupportedTextSelection(&supported)==S_OK&&supported!=SupportedTextSelection_None;
    }
    bool identity()override{
        if(!owner_thread()||!bundle_)return false;
        FILETIME created{},exit{},kernel{},user{};
        if(!bundle_->thread||WaitForSingleObject(bundle_->thread,0)!=WAIT_TIMEOUT||GetThreadId(bundle_->thread)!=expected_.tid||GetProcessIdOfThread(bundle_->thread)!=expected_.pid||!GetThreadTimes(bundle_->thread,&created,&exit,&kernel,&user))return false;
        if(((u64(created.dwHighDateTime)<<32)|created.dwLowDateTime)!=thread_created_)return false;
        cap_target::Observation observed;cap_target::FailureDetail failure;
        if(!cap_target::capture(expected_,observed,failure)||observed.count!=expected_.count)return false;
        for(unsigned i=0;i<observed.count;++i)if(observed.control[i]!=expected_.control[i])return false;
        Com<IUIAutomationElement> current;BOOL same=FALSE;
        return bundle_->automation->GetFocusedElement(current.put())==S_OK&&current.get()&&bundle_->automation->CompareElements(bundle_->bound.get(),current.get(),&same)==S_OK&&same==TRUE;
    }
    bool subscribe(Event e,const Callback& callback)override{
        if(!owner_thread()||!bundle_)return false;auto i=unsigned(e);if(i>=3||bundle_->sinks[i])return false;
        auto sink=new Sink(callback);bundle_->sinks[i]=sink;
        auto hr=e==Event::Structure?bundle_->automation->AddStructureChangedEventHandler(bundle_->bound.get(),TreeScope_Subtree,nullptr,sink):
            bundle_->automation->AddAutomationEventHandler(event_id(e),bundle_->bound.get(),TreeScope_Element,nullptr,sink);
        return hr==S_OK;
    }
    bool original(Range& facts)override{
        if(!owner_thread()||!bundle_)return false;Com<IUIAutomationTextRange> range;
        if(!selection(range,facts))return false;if(facts.count!=1||!facts.belongs)return true;
        if(range->Clone(bundle_->original.put())!=S_OK||!bundle_->original.get()||!belongs(bundle_->original.get()))return false;
        BOOL equal=FALSE;return range->Compare(bundle_->original.get(),&equal)==S_OK&&equal==TRUE;
    }
    bool expected_away()override{
        if(!owner_thread()||GetForegroundWindow()!=reinterpret_cast<HWND>(away_.window))return false;
        DWORD pid=0;if(!GetWindowThreadProcessId(reinterpret_cast<HWND>(away_.window),&pid)||pid!=away_.pid)return false;
        HANDLE process=OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION|SYNCHRONIZE,FALSE,pid);if(!process)return false;
        FILETIME created{},exit{},kernel{},user{};bool good=GetProcessTimes(process,&created,&exit,&kernel,&user)!=FALSE&&WaitForSingleObject(process,0)==WAIT_TIMEOUT;
        u64 birth=(u64(created.dwHighDateTime)<<32)|created.dwLowDateTime;CloseHandle(process);return good&&birth==away_.created;
    }
    bool compare(Range& facts)override{
        if(!owner_thread()||!bundle_||!bundle_->original.get())return false;Com<IUIAutomationTextRange> current;
        if(!selection(current,facts))return false;if(facts.count!=1||!facts.belongs)return true;
        if(!belongs(bundle_->original.get())){facts.belongs=false;return true;}
        BOOL equal=FALSE;if(bundle_->original->Compare(current.get(),&equal)!=S_OK)return false;facts.equal=equal==TRUE;return true;
    }
    bool unsubscribe(Event e)override{
        if(!owner_thread())return false;if(!bundle_||!bundle_->sinks[unsigned(e)])return true;
        auto sink=bundle_->sinks[unsigned(e)];
        return (e==Event::Structure?bundle_->automation->RemoveStructureChangedEventHandler(bundle_->bound.get(),sink):
            bundle_->automation->RemoveAutomationEventHandler(event_id(e),bundle_->bound.get(),sink))==S_OK;
    }
    void release_ranges()override{if(!owner_thread())return;if(bundle_)bundle_->original.reset();}
    bool finish()override{
        if(!owner_thread())return false;bundle_.reset();if(apartment_){apartment_=false;CoUninitialize();}finished_=true;return true;
    }
};
// Force real-adapter code generation without a runnable entry point.
std::unique_ptr<Ops> make_native(const cap_target::Observation& target,u64 thread_created,AwayWindow away){return std::make_unique<Native>(target,thread_created,away);}
}
#endif
