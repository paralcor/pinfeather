#define PF_SELECTION_ENTRY_TESTS
#include "selection_entry.cpp"
#include <functional>
#include <sstream>
#include <stdexcept>

namespace {
using namespace selection_entry;
void check(bool ok,const char* why){if(!ok)throw std::runtime_error(why);}
Config config(){return {std::string(32,'a'),std::string(64,'b')};}
const std::string OwnSha(64,'c');
std::map<std::string,std::string> material(){auto c=config();return {
    {"schema","2"},{"kind","native-ime-selection-reader"},{"trial",c.trial},{"probe_sha256",OwnSha},{"manifest_sha256",PF_SELECTION_MANIFEST_SHA},
    {"mode","roundtrip"},{"pid","123"},{"tid","456"},{"process_created","100000"},{"thread_created","100001"},{"window","789"},{"focus","790"},
    {"edge_version","157.0.4341.60"},{"away_pid","321"},{"away_process_created","100002"},{"away_window","791"},
    {"duration_ms","45000"},{"poll_ms","50"},{"max_records","24"},{"metadata_only","yes"},{"no_product_permission","yes"}};}
std::string bytes(const std::map<std::string,std::string>& m){std::string s;for(auto& p:m)s+=p.first+"="+p.second+"\n";return s;}
Grant grant(Mode mode=Mode::Roundtrip){auto m=material();m["mode"]=mode==Mode::Roundtrip?"roundtrip":"capture-only";Grant g;check(authorize(config(),bytes(m),config().sha,OwnSha,g),"valid fixture grant");return g;}
struct Fake:DriverOps,selection::Ops {
    mutable u64 clock=1000;u64 cancel_at=UINT64_MAX,setup_cost=0;bool owner=true,setup=true,begin_ok=true,id_ok=true,away_ok=true,compare_ok=true,unsub_ok=true,finish_ok=true;
    bool read_ok=true,belongs=true,equal=true,degenerate=true,current_degenerate=true,dirty_capture=false,dirty_compare=false,dirty_after_compare=false,dirty_stop=false;
    unsigned count=1,current_count=1,emits=0,fail_emit=0,releases=0,polls=0,captures=0,compares=0,finishes=0,unsubs=0;int dirty_poll=-1,reverse_poll=-1,throw_poll=-1;
    std::vector<Relation> route{Relation::Original,Relation::Away,Relation::Original};std::vector<selection::Callback> callbacks;std::string output;
    u64 now()const noexcept override{return clock;}
    bool cancelled()const noexcept override{return clock>=cancel_at;}
    selection::Ops* prepare(const Grant&)override{clock+=setup_cost;return setup?this:nullptr;}
    Relation poll()override{auto n=polls++;if(int(n)==throw_poll)throw std::runtime_error("fake poll");if(int(n)==dirty_poll&&!callbacks.empty())callbacks[0].fire();if(int(n)==reverse_poll)clock=1;return route.empty()?Relation::Original:route[std::min<std::size_t>(n,route.size()-1)];}
    void pause()override{clock+=Poll;}
    bool emit(const std::string& s)override{++emits;if(fail_emit==emits)return false;output+=s;if(dirty_after_compare&&s.find("\"stage\":\"compared\"")!=s.npos)callbacks[0].fire();return true;}
    void release()noexcept override{++releases;}
    bool owner_thread()const noexcept override{return owner;}
    bool begin()override{return begin_ok;}
    bool identity()override{return id_ok;}
    bool subscribe(selection::Event,const selection::Callback& c)override{callbacks.push_back(c);return true;}
    bool original(selection::Range& r)override{++captures;r={count,belongs,degenerate,false};if(dirty_capture)callbacks[0].fire();return read_ok;}
    bool expected_away()override{return away_ok;}
    bool compare(selection::Range& r)override{++compares;r={current_count,belongs,current_degenerate,equal};if(dirty_compare)callbacks[0].fire();return compare_ok;}
    bool unsubscribe(selection::Event)override{++unsubs;if(dirty_stop&&!callbacks.empty())callbacks[0].fire();return unsub_ok;}
    void release_ranges()override{}
    bool finish()override{++finishes;return finish_ok;}
};
int execute(Fake& f,Mode mode=Mode::Roundtrip){int code=run(grant(mode),f);check(f.releases==1,"one owner releases driver resources");check(validate_output(f.output,config(),mode,unsigned(code)),"producer output satisfies shared strict consumer");return code;}
void check_route_rejection(Relation relation, const char* classification, bool was_away, bool clean = true) {
    Fake f;
    f.route = {relation, Relation::Original};
    if (was_away) f.route.insert(f.route.begin(), Relation::Away);
    f.finish_ok = clean;

    check(execute(f) == (clean ? 1 : 2), "route rejection exit reflects cleanup");
    check(f.polls == (was_away ? 2u : 1u) && f.compares == 0, "route rejection stops polling and comparison");
    if (clean) check(f.unsubs == 3 && f.finishes == 1, "route rejection releases all subscriptions");

    std::istringstream records(f.output);
    std::string line;
    auto read_record = [&]() {
        Json row;
        check(std::getline(records, line) && Parser(line).parse(row), "expected metadata record");
        return row;
    };
    check(str(read_record(), "stage", "captured"), "capture precedes route rejection");
    if (was_away) check(str(read_record(), "stage", "away"), "away precedes route rejection");

    auto rejected = read_record();
    check(str(rejected, "stage", "rejected"), "route ends in rejection");
    check(str(rejected, "identity", classification) && str(rejected, "away_identity", classification),
          "rejected record preserves route classification");
    const auto* core = get(rejected, "core", Json::Object);
    check(core && str(*core, "reason", "cancelled"), "route rejection cancels the candidate");

    auto stopped = read_record();
    check(str(stopped, "stage", clean ? "stopped" : "retained_unknown"), "cleanup stage reflects the result");
    check(str(stopped, "identity", classification) && str(stopped, "away_identity", classification),
          "cleanup record preserves route classification");
    auto terminal = read_record();
    bool cleanup_confirmed = false;
    check(str(terminal, "trial_outcome", "rejected") &&
          flag(terminal, "cleanup_confirmed", cleanup_confirmed) && cleanup_confirmed == clean,
          "terminal rejects and reports only confirmed cleanup");
    check(!std::getline(records, line), "no records follow the terminal");
}
std::string replace_once(std::string s,const std::string& a,const std::string& b){auto p=s.find(a);check(p!=s.npos,"negative fixture anchor");s.replace(p,a.size(),b);return s;}
using Test=std::pair<const char*,std::function<void()>>;
std::vector<Test> tests(){return {
    {"roundtrip",[]{Fake f;check(execute(f)==0&&f.captures==1&&f.compares==1&&f.finishes==1,"one persistent owner handles complete roundtrip");check(f.output.find("\"candidate_consistent\":true")!=f.output.npos,"comparison metadata exists");}},
    {"capture_only",[]{Fake f;check(execute(f,Mode::CaptureOnly)==0&&!f.polls&&!f.compares,"capture does not invent an away transition");check(f.output.find("\"candidate_consistent\":true")==f.output.npos&&f.output.find("\"trial_outcome\":\"rejected\"")!=f.output.npos,"Q0 cannot pass roundtrip qualification");}},
    {"authorized_shapes",[]{for(auto mode:{Mode::CaptureOnly,Mode::Roundtrip}){auto g=grant(mode);check(g.pid==123&&g.tid==456&&g.away_pid==321&&g.mode==mode,"trusted typed grant");}}},
    {"grant_field_mutations",[]{for(auto p:material()){auto m=material();m[p.first]="invalid";Grant g;check(!authorize(config(),bytes(m),config().sha,OwnSha,g),"every declared field validated");}}},
    {"grant_missing_extra_duplicate",[]{for(auto p:material()){auto m=material();m.erase(p.first);Grant g;check(!authorize(config(),bytes(m),config().sha,OwnSha,g),"missing field rejected");}Grant g;auto b=bytes(material());for(auto s:{b+"schema=2\n",b+"extra=x\n",b.substr(0,b.size()-1),std::string(8193,'x'),b+"\n"})check(!authorize(config(),s,config().sha,OwnSha,g),"closed material syntax");}},
    {"grant_identity_boundaries",[]{for(auto p:std::vector<std::pair<const char*,const char*>>{{"pid","0"},{"pid","4294967296"},{"tid","0"},{"away_pid","0"},{"away_pid","4294967296"},{"away_pid","123"},{"away_window","789"},{"away_window","790"},{"window","18446744073709551616"},{"thread_created","-1"},{"process_created","0"},{"away_process_created","0"},{"duration_ms","45001"},{"poll_ms","0"},{"max_records","25"}}){auto m=material();m[p.first]=p.second;Grant g;check(!authorize(config(),bytes(m),config().sha,OwnSha,g),"identity and budget boundary");}}},
    {"grant_hash_trial_profile",[]{auto m=material();Grant g;check(!authorize(config(),bytes(m),std::string(64,'e'),OwnSha,g),"file digest mismatch");check(!authorize(config(),bytes(m),config().sha,std::string(64,'e'),g),"own image mismatch");for(auto kind:{"native-ime-c1","native-ime-c3a-revocation"}){m=material();m["kind"]=kind;check(!authorize(config(),bytes(m),config().sha,OwnSha,g),"old grant cannot cross profile");}}},
    {"cli_closed",[]{Config c;check(parse({L"--trial",wide(config().trial),L"--authorization-sha256",wide(config().sha)},c),"exact entry options");for(auto a:std::vector<std::vector<std::wstring>>{{},{L"--dll",L"x",L"--trial",wide(config().trial)},{L"--trial",wide(config().trial),L"--trial",wide(config().trial)},{L"--trial",L"../x",L"--authorization-sha256",wide(config().sha)}})check(!parse(a,c),"no arbitrary paths or duplicate options");}},
    {"setup_failure",[]{Fake f;f.setup=false;check(execute(f)==1&&!f.captures&&!f.compares,"bootstrap failure has no capture");}},
    {"initial_identity_failure",[]{Fake f;f.id_ok=false;check(execute(f)==1&&!f.captures&&f.finishes==1,"core verifies identity before original");}},
    {"thread_instance_failure",[]{Fake f;f.owner=false;check(execute(f)==2&&!f.captures&&!f.finishes,"foreign owner cannot access COM or report cleanup");}},
    {"missing_and_multiple_ranges",[]{for(unsigned n:{0u,2u}){Fake f;f.count=n;check(execute(f)==1&&!f.compares,"single range only");}}},
    {"wrong_container",[]{Fake f;f.belongs=false;check(execute(f)==1&&!f.compares,"range membership must hold");}},
    {"capture_callback",[]{Fake f;f.dirty_capture=true;check(execute(f)==1&&!f.compares,"callback during capture prevents initial candidate");}},
    {"no_away_no_compare",[]{Fake f;f.route={Relation::Original};f.cancel_at=1250;check(execute(f)==0&&!f.compares&&f.output.find("\"trial_outcome\":\"revoked\"")!=f.output.npos,"returning without away never compares");}},
    {"wrong_away",[]{for(bool was_away:{false,true})check_route_rejection(Relation::Other,"mismatch",was_away);}},
    {"instance_lost_while_away",[]{for(bool was_away:{false,true})check_route_rejection(Relation::Error,"error",was_away);}},
    {"route_rejection_cleanup_unknown",[]{check_route_rejection(Relation::Error,"error",false,false);}},
    {"away_api_failure",[]{Fake f;f.away_ok=false;check(execute(f)==0&&!f.compares,"failed expected-away check revokes");}},
    {"dirty_then_equal",[]{Fake f;f.dirty_poll=1;check(execute(f)==0&&!f.compares&&f.output.find("\"candidate_consistent\":true")==f.output.npos,"dirty history cannot be restored by equal endpoints");}},
    {"callback_during_compare",[]{Fake f;f.dirty_compare=true;check(execute(f)==0&&f.compares==1&&f.output.find("\"candidate_consistent\":true")==f.output.npos,"callback wins before comparison publication");}},
    {"callback_after_compare",[]{Fake f;f.dirty_after_compare=true;check(execute(f)==0&&f.output.find("\"trial_outcome\":\"revoked\"")!=f.output.npos,"later dirty cannot preserve summary consistency");}},
    {"different_range_or_shape",[]{for(bool shape:{false,true}){Fake f;if(shape)f.current_degenerate=false;else f.equal=false;check(execute(f)==0&&f.output.find("\"trial_outcome\":\"revoked\"")!=f.output.npos,"range equality and caret shape both required");}}},
    {"returned_read_failure",[]{Fake f;f.compare_ok=false;check(execute(f)==0&&f.compares==1,"provider failure revokes without retry");}},
    {"deadline_uses_original_start",[]{Fake f;f.setup_cost=Duration;check(execute(f)==1&&!f.captures,"bootstrap time consumes original budget");}},
    {"waiting_deadline",[]{Fake f;f.route={Relation::Original};check(execute(f)==0&&f.clock==1000+Duration&&!f.compares&&f.output.find("\"reason\":\"deadline\"")!=f.output.npos,"no stage resets deadline or mislabels it as cancellation");}},
    {"clock_reversal",[]{Fake f;f.reverse_poll=1;check(execute(f)==0&&!f.compares,"backward clock closes qualification");}},
    {"clock_overflow",[]{Fake f;f.clock=UINT64_MAX-10;check(execute(f)==1&&!f.captures,"overflow before native initialization");}},
    {"cancel_before_start",[]{Fake f;f.cancel_at=1000;check(execute(f)==1&&!f.captures,"cancelled operation cannot capture");}},
    {"adapter_exception",[]{Fake f;f.throw_poll=1;check(execute(f)==1&&f.finishes==1,"exception still closes owner");}},
    {"output_failure_no_retry",[]{for(unsigned n:{1u,3u,5u}){Fake f;f.fail_emit=n;int code=run(grant(),f);check(code==1&&f.emits==n&&f.releases==1,"output failure prohibits later writes");}}},
    {"cleanup_unknown",[]{for(bool finish:{false,true}){Fake f;if(finish)f.finish_ok=false;else f.unsub_ok=false;check(execute(f)==2&&f.output.find("\"cleanup_confirmed\":false")!=f.output.npos,"unknown cleanup never becomes clean success");}}},
    {"late_callback_ownership",[]{Fake f;check(execute(f)==0,"baseline");auto c=f.callbacks[0];c.fire();check(f.finishes==1,"callback outlives Core without accessing Ops or COM");}},
    {"metadata_closed_fields",[]{Fake f;check(execute(f)==0,"baseline");auto good=f.output;
        for(auto bad:std::vector<std::string>{replace_once(good,"\"product_permission\":false","\"product_permission\":true"),replace_once(good,"\"schema\":2","\"schema\":2,\"schema\":2"),replace_once(good,"\"schema\":2","\"schema\":2,\"text\":\"private\""),replace_once(good,"\"sequence\":1","\"sequence\":2"),replace_once(good,"\"elapsed_ms\":0","\"elapsed_ms\":true"),replace_once(good,"\"identity\":\"matched\"","\"identity\":\"unknown\""),replace_once(good,"\"range_count\":1","\"range_count\":2")})check(!validate_output(bad,config(),Mode::Roundtrip,0),"invalid metadata rejected at consumer");}},
    {"metadata_terminal_required",[]{Fake f;check(execute(f)==0,"baseline");auto good=f.output;auto last=good.rfind('{');check(last!=good.npos,"terminal location");for(auto bad:{good.substr(0,last),good+good.substr(last),good.substr(0,good.size()-1)})check(!validate_output(bad,config(),Mode::Roundtrip,0),"missing duplicate or truncated terminal");}},
    {"metadata_dirty_or_dead_candidate",[]{Fake f;check(execute(f)==0,"baseline");for(auto bad:std::vector<std::string>{replace_once(f.output,"\"event_count\":0","\"event_count\":1"),replace_once(f.output,"\"current_version\":1","\"current_version\":0"),replace_once(f.output,"\"candidate_consistent\":true","\"candidate_consistent\":false")})check(!validate_output(bad,config(),Mode::Roundtrip,0),"dirty, closed or inconsistent metadata cannot pass");}},
    {"metadata_q1_missing_away",[]{Fake f;check(execute(f,Mode::CaptureOnly)==0,"valid Q0 capture");check(!validate_output(f.output,config(),Mode::Roundtrip,0),"Q0 transcript cannot masquerade as Q1 with no away transition");}},
    {"metadata_limits_and_mode",[]{Fake f;check(execute(f)==0,"baseline");check(!validate_output(f.output,config(),Mode::CaptureOnly,0),"Q1 cannot be read as Q0");check(!validate_output(std::string(MaxRecords*MaxLine+1,'x'),config(),Mode::Roundtrip,0),"total bound");check(!validate_output(std::string(MaxLine,' ')+f.output,config(),Mode::Roundtrip,0),"line bound");auto wrong=config();wrong.trial=std::string(32,'e');check(!validate_output(f.output,wrong,Mode::Roundtrip,0),"trial mismatch");}},
};}
}
int main(int argc,char** argv){auto all=tests();if(argc==2&&std::string(argv[1])=="--list"){for(auto& t:all)std::printf("%s\n",t.first);return 0;}
std::string only;if(argc==3&&std::string(argv[1])=="--case")only=argv[2];else if(argc!=1)return 2;unsigned ran=0,failed=0;
for(auto& t:all){if(!only.empty()&&only!=t.first)continue;++ran;try{t.second();std::printf("PASS %s\n",t.first);}catch(const std::exception& e){++failed;std::printf("FAIL %s: %s\n",t.first,e.what());}}
if(!ran)return 2;std::printf("PF_SELECTION_ENTRY_FAKE_ONLY_V1 passed=%u failed=%u\n",ran-failed,failed);return failed?1:0;}
