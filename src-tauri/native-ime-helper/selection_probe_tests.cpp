#define PF_SELECTION_TESTS 1
#include "selection_probe.cpp"
#include <functional>
#include <condition_variable>
#include <iostream>
#include <mutex>
#include <optional>
#include <stdexcept>
#include <string>
#include <thread>
#include <vector>

namespace {
using namespace selection;
void check(bool good,const char* message){if(!good)throw std::runtime_error(message);}
struct Fake final:Ops {
    const std::thread::id thread=std::this_thread::get_id();
    bool owner=true,begin_ok=true,identity_ok=true,away_ok=true,read_ok=true,compare_ok=true,finish_ok=true;
    int subscribe_failure=-1,unsubscribe_failure=-1;u64 clock=1;
    Range initial{1,true,true,true},current{1,true,true,true};int saved_position=2,current_position=2;
    unsigned begins=0,identities=0,subscriptions=0,removals=0,reads=0,comparisons=0,releases=0,finishes=0;
    std::array<std::optional<Callback>,3> handlers;
    std::function<void()> on_begin,on_identity,on_original,on_compare,on_unsubscribe,on_release;
    std::function<void(Event)> on_subscribe;
    bool owner_thread()const noexcept override{return owner&&std::this_thread::get_id()==thread;}
    u64 now()const noexcept override{return clock;}
    bool begin()override{++begins;if(on_begin)on_begin();return begin_ok;}
    bool identity()override{++identities;if(on_identity)on_identity();return identity_ok;}
    bool subscribe(Event e,const Callback& callback)override{auto i=unsigned(e);handlers[i]=callback;++subscriptions;if(on_subscribe)on_subscribe(e);return int(i)!=subscribe_failure;}
    bool original(Range& range)override{++reads;if(on_original)on_original();range=initial;saved_position=current_position;return read_ok;}
    bool expected_away()override{return away_ok;}
    bool compare(Range& range)override{++comparisons;if(on_compare)on_compare();range=current;range.equal=current_position==saved_position&&current.equal;return compare_ok;}
    bool unsubscribe(Event e)override{
        if(on_unsubscribe)on_unsubscribe();auto i=unsigned(e);if(int(i)==unsubscribe_failure)return false;
        if(handlers[i]){handlers[i].reset();++removals;}return true;
    }
    void release_ranges()override{++releases;if(on_release)on_release();}
    bool finish()override{++finishes;return finish_ok;}
    void event(Event e){check(handlers[unsigned(e)].has_value(),"registered callback required");handlers[unsigned(e)]->fire();}
};
void ready(Core& core){check(core.capture(),"capture");check(core.away(),"expected away");check(core.returned(),"return");}
void stable_roundtrip(){Fake f;Core c(f,100);ready(c);check(c.compare(),"same range");auto r=c.snapshot();check(r.candidate_consistent&&!r.product_permission,"candidate only");check(c.stop()&&c.stop(),"idempotent stop");check(f.removals==3&&f.releases==1&&f.finishes==1,"release once");check(!c.snapshot().candidate_consistent,"stopped candidate invalid");}
void selected_span(){Fake f;f.initial.degenerate=f.current.degenerate=false;Core c(f,100);ready(c);check(c.compare(),"non-degenerate range");check(!c.snapshot().degenerate,"selection metadata");}
void invalid_ranges(){for(bool final:{false,true})for(unsigned kind=0;kind<3;++kind){Fake f;Core c(f,100);if(final)ready(c);auto& r=final?f.current:f.initial;if(kind==0)r.count=0;else if(kind==1)r.count=2;else r.belongs=false;check(!(final?c.compare():c.capture()),"invalid range rejected");check(!c.snapshot().candidate_consistent,"no candidate");check(c.stop(),"cleanup");}}
void read_failures(){for(bool final:{false,true}){Fake f;Core c(f,100);if(final){ready(c);f.compare_ok=false;}else f.read_ok=false;check(!(final?c.compare():c.capture()),"read failure");check(c.snapshot().reason==Reason::Read,"read reason");}}
void wrong_stage(){Fake f;Core c(f,100);check(c.capture(),"capture");check(!c.compare(),"cannot compare without return");check(!c.away()&&!c.capture(),"terminal request");}
void wrong_identity(){for(unsigned call=1;call<=5;++call){Fake f;f.on_identity=[&]{if(f.identities==call)f.identity_ok=false;};Core c(f,100);if(c.capture()&&c.away()&&c.returned())check(!c.compare(),"identity changed at compare");check(!c.snapshot().candidate_consistent,"identity never qualifies");}}
void unexpected_away(){Fake f;Core c(f,100);check(c.capture(),"capture");f.away_ok=false;check(!c.away(),"unrelated window");f.away_ok=true;check(!c.away(),"cannot recover old request");}
void moved_caret(){Fake f;Core c(f,100);ready(c);f.current_position=7;check(!c.compare(),"different caret");check(c.snapshot().reason==Reason::DifferentRange,"different range reason");}
void contradictory_range_shape(){for(bool degenerate:{false,true}){Fake f;f.initial.degenerate=degenerate;f.current.degenerate=!degenerate;Core c(f,100);ready(c);check(!c.compare(),"equal endpoints cannot hide a changed caret/selection shape");}}
void caret_aba(){Fake f;Core c(f,100);ready(c);f.current_position=7;f.event(Event::Selection);f.current_position=2;check(f.current_position==f.saved_position,"endpoints returned");check(!c.compare(),"observed selection ABA must stay revoked even when endpoints match");}
void following_range(){Fake f;Core c(f,100);ready(c);f.saved_position=f.current_position=7;f.event(Event::Text);check(f.current_position==f.saved_position,"range followed edit");check(!c.compare(),"a range that followed an edit must not restore qualification");}
void structure_changed(){Fake f;Core c(f,100);ready(c);f.event(Event::Structure);check(!c.compare(),"structure change revokes");}
void callback_during_capture(){Fake f;Core c(f,100);f.on_original=[&]{f.event(Event::Selection);};check(!c.capture(),"callback inside capture");check(c.stop(),"cleanup after callback");}
void callback_during_compare(){Fake f;Core c(f,100);ready(c);f.on_compare=[&]{f.event(Event::Selection);};check(!c.compare(),"comparison success cannot override a concurrent callback");check(!c.snapshot().candidate_consistent,"late comparison revoked");}
void callback_during_subscribe(){for(unsigned kind=0;kind<3;++kind){Fake f;Core c(f,100);f.on_subscribe=[&](Event e){if(unsigned(e)==kind)f.event(e);};check(!c.capture(),"registration callback revokes initial capture");check(c.stop(),"partial registrations released");}}
void cached_candidate_revoked(){Fake f;Core c(f,100);ready(c);check(c.compare(),"initial comparison");f.event(Event::Selection);check(!c.snapshot().candidate_consistent,"callback revokes an already compared candidate");check(c.snapshot().phase==Phase::Revoked,"revoked metadata");}
void expiry_after_compare(){Fake f;Core c(f,100);ready(c);check(c.compare(),"comparison");f.clock=100;auto r=c.snapshot();check(!r.candidate_consistent&&r.reason==Reason::Deadline,"cached candidate expires");}
void cancel_before_begin(){Fake f;Core c(f,100);c.cancel();check(!c.capture()&&f.begins==0,"cancel before initialization");check(c.stop()&&f.finishes==0,"no phantom resources");}
void nested_capture(){Fake f;Core c(f,100);f.on_original=[&]{check(!c.capture(),"nested capture");};check(!c.capture(),"nested request cannot publish");check(c.snapshot().reason==Reason::Busy,"busy cause preserved");}
void finish_failure(){Fake f;Core c(f,100);ready(c);f.finish_ok=false;check(!c.stop()&&!c.snapshot().cleanup_confirmed,"finish unknown");check(!c.compare(),"no grant after failed finish");f.finish_ok=true;check(c.stop(),"finish can be confirmed");}
void unsubscribe_exception(){Fake f;Core c(f,100);ready(c);f.current.equal=false;check(!c.compare(),"primary range failure");f.on_unsubscribe=[]{throw std::runtime_error("private-cleanup-detail");};check(!c.stop(),"cleanup exception");check(c.snapshot().reason==Reason::DifferentRange,"primary cause kept");f.on_unsubscribe={};check(c.stop(),"cleanup retry");}
void concurrent_callback_retains_state(){
    Fake f;Core c(f,100);ready(c);auto callback=*f.handlers[0];std::mutex mutex;std::condition_variable changed;bool entered=false,leave=false;
    std::thread worker([&]{auto active=callback.enter();std::unique_lock<std::mutex> lock(mutex);entered=true;changed.notify_one();changed.wait(lock,[&]{return leave;});});
    {std::unique_lock<std::mutex> lock(mutex);changed.wait(lock,[&]{return entered;});}
    bool retained=!c.stop()&&f.releases==0&&f.finishes==0;
    {std::lock_guard<std::mutex> lock(mutex);leave=true;}changed.notify_one();worker.join();
    check(retained,"concurrent callback prevents premature release");check(c.stop(),"finish after callback leaves");
}
void callback_entry_first(){Fake f;Core c(f,100);ready(c);auto signal=c.signal();{auto active=f.handlers[0]->enter();check(signal->version()!=1,"callback revokes before delegate work");check(signal->active()==1,"in-flight reference");check(!c.stop(),"stop cannot dispose in-flight callback");check(f.releases==0&&f.finishes==0,"resources retained");}check(c.stop(),"retry after callback returns");}
void reentrant_capture_stop(){Fake f;Core c(f,100);f.on_original=[&]{check(!c.stop(),"busy stop must defer");};check(!c.capture(),"stopped capture cannot publish");check(c.stop(),"outer read has returned");}
void reentrant_compare_stop(){Fake f;Core c(f,100);ready(c);f.on_compare=[&]{check(!c.stop(),"busy stop must defer");};check(!c.compare(),"stopped comparison cannot publish");check(c.stop(),"cleanup");}
void reentrant_unsubscribe(){Fake f;Core c(f,100);ready(c);f.on_unsubscribe=[&]{check(!c.stop(),"nested stop cannot dispose");};check(c.stop(),"outer stop completes");check(f.releases==1&&f.finishes==1,"no double disposal");}
void reentrant_release(){Fake f;Core c(f,100);ready(c);f.on_release=[&]{check(!c.stop(),"release reentrancy defers");};check(c.stop(),"outer release completes");check(f.releases==1&&f.finishes==1,"released once");}
void partial_subscribe(){for(int fail=0;fail<3;++fail){Fake f;f.subscribe_failure=fail;Core c(f,100);check(!c.capture(),"registration failure");check(c.stop(),"remove attempted subscription too");check(f.subscriptions==unsigned(fail+1)&&f.removals==f.subscriptions,"all attempted callbacks removed");}}
void failed_unsubscribe(){Fake f;Core c(f,100);ready(c);f.unsubscribe_failure=1;check(!c.stop(),"unconfirmed stop");check(c.snapshot().phase==Phase::RetainedUnknown&&!c.snapshot().cleanup_confirmed,"unknown cleanup");check(f.releases==0&&f.finishes==0,"retain ranges and owner");f.event(Event::Selection);check(c.signal()->version()==0,"late callback cannot restore version");f.unsubscribe_failure=-1;check(c.stop(),"confirmed retry");}
void partial_begin(){Fake f;f.begin_ok=false;Core c(f,100);check(!c.capture(),"partial initialization");check(c.stop(),"cleanup partial state");check(f.releases==1&&f.finishes==1,"finish begun owner");}
void deadlines(){for(unsigned step=0;step<4;++step){Fake f;Core c(f,100);if(step==0)f.clock=100;else if(step==1)f.on_original=[&]{f.clock=100;};else{ready(c);if(step==2)f.clock=100;else f.on_compare=[&]{f.clock=100;};}check(!(step<2?c.capture():c.compare()),"deadline rejected");check(c.snapshot().reason==Reason::Deadline,"deadline reason");}}
void cancellation(){Fake f;Core c(f,100);ready(c);c.cancel();check(!c.compare(),"cancelled");f.event(Event::Text);check(c.signal()->version()==0,"cancel zero absorbing");check(!c.capture(),"no restart");check(c.snapshot().reason==Reason::Cancelled,"first failure retained");}
void wrong_thread(){Fake f;f.owner=false;Core c(f,100);check(!c.capture(),"wrong thread");check(f.begins==0,"no adapter call");check(!c.stop(),"wrong-thread cleanup unknown");f.owner=true;check(c.stop(),"owner can finish");}
void foreign_snapshot(){Fake f;Core c(f,100);ready(c);check(c.compare(),"comparison");Record foreign;std::thread reader([&]{foreign=c.snapshot();});reader.join();check(foreign.reason==Reason::Thread&&!foreign.candidate_consistent&&foreign.captured_version==0&&foreign.range_count==0,"foreign thread sees no owner-only data");check(c.snapshot().candidate_consistent,"foreign inspection does not cancel the owner");}
void zero_and_overflow(){Fake f;Core c(f,100);ready(c);auto signal=c.signal();signal->test_version(std::numeric_limits<u64>::max());f.event(Event::Selection);check(signal->version()==0,"overflow terminates");f.event(Event::Selection);check(signal->version()==0,"zero absorbing");check(!c.compare(),"overflow cannot qualify");}
void late_callback_ownership(){Fake f;std::optional<Callback> late;std::weak_ptr<Signal> weak;{Core c(f,100);ready(c);weak=c.signal();late=f.handlers[0];check(c.stop(),"unsubscribe");}check(!weak.expired(),"late callback must retain its signal owner before use");late->fire();check(weak.lock()->version()==0,"late callback stays cancelled");late.reset();check(weak.expired(),"last callback releases signal");}
void exceptions_and_metadata(){Fake f;Core c(f,100);f.on_original=[]{throw std::runtime_error("private-text-must-not-escape");};check(!c.capture(),"exception denied");auto text=to_json(c.snapshot());check(text.find("private-text")==std::string::npos,"no exception payload");check(text.find("\"product_permission\":false")!=std::string::npos,"no product grant");check(c.stop(),"cleanup exception");}
void output_fixture(){Fake f;Core c(f,100);ready(c);check(c.compare(),"fixture");std::cout<<"META "<<to_json(c.snapshot())<<'\n';check(c.stop(),"stop");std::cout<<"META "<<to_json(c.snapshot())<<'\n';}
const std::vector<std::pair<const char*,void(*)()>> cases={
    {"stable_roundtrip",stable_roundtrip},{"selected_span",selected_span},{"invalid_ranges",invalid_ranges},{"read_failures",read_failures},
    {"wrong_stage",wrong_stage},{"wrong_identity",wrong_identity},{"unexpected_away",unexpected_away},{"moved_caret",moved_caret},
    {"contradictory_range_shape",contradictory_range_shape},
    {"caret_aba",caret_aba},{"following_range",following_range},{"structure_changed",structure_changed},{"callback_during_capture",callback_during_capture},
    {"callback_during_compare",callback_during_compare},{"callback_entry_first",callback_entry_first},{"reentrant_capture_stop",reentrant_capture_stop},
    {"callback_during_subscribe",callback_during_subscribe},{"cached_candidate_revoked",cached_candidate_revoked},{"expiry_after_compare",expiry_after_compare},
    {"cancel_before_begin",cancel_before_begin},{"nested_capture",nested_capture},{"finish_failure",finish_failure},
    {"unsubscribe_exception",unsubscribe_exception},{"concurrent_callback_retains_state",concurrent_callback_retains_state},
    {"reentrant_compare_stop",reentrant_compare_stop},{"reentrant_unsubscribe",reentrant_unsubscribe},{"reentrant_release",reentrant_release},
    {"partial_subscribe",partial_subscribe},{"failed_unsubscribe",failed_unsubscribe},{"partial_begin",partial_begin},{"deadlines",deadlines},
    {"cancellation",cancellation},{"wrong_thread",wrong_thread},{"zero_and_overflow",zero_and_overflow},{"late_callback_ownership",late_callback_ownership},
    {"foreign_snapshot",foreign_snapshot},
    {"exceptions_and_metadata",exceptions_and_metadata},{"output_fixture",output_fixture},
};
}
int main(int argc,char** argv){
    if(argc==2&&std::string(argv[1])=="--list"){for(auto test:cases)std::cout<<test.first<<'\n';return 0;}
    std::string selected;if(argc==3&&std::string(argv[1])=="--case")selected=argv[2];else if(argc!=1)return 2;
    unsigned passed=0,failed=0;for(auto test:cases){if(!selected.empty()&&selected!=test.first)continue;try{test.second();++passed;std::cout<<"PASS "<<test.first<<'\n';}catch(const std::exception& e){++failed;std::cout<<"FAIL "<<test.first<<": "<<e.what()<<'\n';}catch(...){++failed;std::cout<<"FAIL "<<test.first<<": unexpected exception\n";}}
    std::cout<<"PF_SELECTION_FAKE_ONLY_V1 passed="<<passed<<" failed="<<failed<<'\n';return failed?1:passed?0:2;
}
