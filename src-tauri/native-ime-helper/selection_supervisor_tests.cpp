#define PF_SUPERVISOR_TESTS
#define PF_SELECTION_SUPERVISION 1
#include "capability_supervisor.cpp"
#include <functional>
#include <stdexcept>

namespace {
using namespace s1;
void check(bool b,const char* why){if(!b)throw std::runtime_error(why);}
Config config(){return {std::string(32,'a'),std::string(64,'b')};}
const std::string OwnSha(64,'c'),InnerSha(64,'d');
std::string material(const std::map<std::string,std::string>& values){std::string r;for(const auto& p:values)r+=p.first+"="+p.second+"\n";return r;}
std::map<std::string,std::string> outer(const Config& c){return {
    {"schema","2"},{"kind","native-ime-selection-supervision"},{"trial",c.trial},{"supervisor_sha256",OwnSha},{"probe_sha256",PF_S1_PROBE_SHA},
    {"probe_authorization_sha256",InnerSha},{"wall_ms","90000"},{"kill_wait_ms","5000"},{"terminate_owned_child_on_timeout","yes"},{"metadata_only","yes"},{"no_product_permission","yes"}};}
std::map<std::string,std::string> inner(const Config& c){return {
    {"schema","2"},{"kind","native-ime-selection-reader"},{"trial",c.trial},{"probe_sha256",PF_S1_PROBE_SHA},{"manifest_sha256",PF_SELECTION_MANIFEST_SHA},
    {"mode","roundtrip"},{"pid","123"},{"tid","456"},{"process_created","100000"},{"thread_created","100001"},{"window","789"},{"focus","790"},
    {"edge_version","157.0.4341.60"},{"away_pid","321"},{"away_process_created","100002"},{"away_window","791"},
    {"duration_ms","45000"},{"poll_ms","50"},{"max_records","24"},{"metadata_only","yes"},{"no_product_permission","yes"}};}
std::string sample(const Config& c,bool capture=false){
    std::string out;unsigned seq=0;
    auto row=[&](const char* phase){bool compared=std::string(phase)=="compared",stopped=std::string(phase)=="stopped";
        out+="{\"schema\":2,\"kind\":\"selection_observation\",\"trial\":\""+c.trial+"\",\"sequence\":"+std::to_string(++seq)+",\"stage\":\""+phase+"\",\"elapsed_ms\":0,\"identity\":\"matched\",\"away_identity\":\""+(capture?"not_checked":"matched")+"\",\"core\":{\"schema\":1,\"kind\":\"selection_candidate\",\"phase\":\""+phase+"\",\"reason\":\"none\",\"captured_version\":1,\"current_version\":"+(stopped?"0":"1")+",\"event_count\":0,\"range_count\":1,\"degenerate\":true,\"range_equal\":"+(compared?"true":"false")+",\"candidate_consistent\":"+(compared?"true":"false")+",\"cleanup_confirmed\":"+(stopped?"true":"false")+",\"product_permission\":false},\"product_permission\":false}\n";};
    row("captured");if(!capture){row("away");row("compared");}row("stopped");
    return out+"{\"schema\":2,\"kind\":\"selection_trial_result\",\"trial\":\""+c.trial+"\",\"sequence\":"+std::to_string(++seq)+",\"trial_outcome\":\""+(capture?"rejected":"observed_consistent")+"\",\"cleanup_confirmed\":true,\"product_permission\":false}\n";
}
struct Fake:Ops {
    std::map<std::wstring,File> files;u64 clock=1000,exit_at=1200,cancel_at=UINT64_MAX,job_cost=0,create_cost=0,verify_cost=0,output_cost=0;
    bool consumed=false,closed=false,live=false,signaled=false,own_ok=true,consume_ok=true,job_ok=true,create_ok=true,verify_ok=true,resume_ok=true;
    bool wait_fail=false,code_ok=true,terminate_ok=true,terminate_exits=true,throw_verify=false,throw_terminate=false,output_ok=true;
    unsigned creates=0,resumes=0,jobs=0,terminations=0,checks=0,closes=0,max_wait=0;bool terminated_job=false;u32 code=0;Launch launch;JobPolicy policy;std::string output;
    explicit Fake(const Config& c){files[authorization_path(c,true)]={material(outer(c)),c.authorization_sha};files[authorization_path(c,false)]={material(inner(c)),InnerSha};
        files[ProbePath]={"probe",PF_S1_PROBE_SHA};files[PF_SELECTION_MANIFEST_PATH]={"manifest",PF_SELECTION_MANIFEST_SHA};output=sample(c);}
    bool own_image(File& f)override{f={"self",OwnSha};return own_ok;}
    bool read_locked(const std::wstring& p,unsigned,File& f)override{auto i=files.find(p);if(i==files.end())return false;f=i->second;return true;}
    bool consume(const Config&)override{if(consumed||!consume_ok)return false;consumed=true;return true;}
    u64 now()override{return clock;}
    bool cancelled()override{return clock>=cancel_at;}
    bool create_job(const JobPolicy& p)override{++jobs;policy=p;clock+=job_cost;return job_ok;}
    bool create_child(const Launch& l)override{++creates;launch=l;clock+=create_cost;live=create_ok;return create_ok;}
    bool verify_child()override{clock+=verify_cost;if(throw_verify)throw std::runtime_error("fake verify");return verify_ok;}
    bool resume()override{++resumes;return resume_ok;}
    Wait wait(u32 ms)override{max_wait=std::max(max_wait,ms);if(wait_fail)return Wait::Failed;if(signaled)return Wait::Signaled;clock+=ms;if(clock>=exit_at)signaled=true;return signaled?Wait::Signaled:Wait::Timeout;}
    bool exit_code(u32& c)override{c=code;return code_ok;}
    bool terminate(bool job)override{++terminations;terminated_job=job;if(throw_terminate)throw std::runtime_error("fake terminate");if(terminate_ok&&terminate_exits)signaled=true;return terminate_ok;}
    bool validate_output(const Config& c,u32 exit)override{++checks;clock+=output_cost;return output_ok&&selection_entry::validate_output(output,{c.trial,c.authorization_sha},launch.mode,exit);}
    void close_resources()noexcept override{if(!closed){++closes;closed=true;}live=false;}
};
void rejected(Fake& f){auto c=config();auto r=run(c,f);check(r.reason==Reason::Rejected&&!f.jobs&&!f.creates&&f.closes==1,"rejection before process or job");}
using Test=std::pair<const char*,std::function<void()>>;
std::vector<Test> tests(){return {
    {"new_profile_accepted",[]{auto c=config();Fake f(c);auto r=run(c,f);check(success(r)&&f.creates==1&&f.resumes==1&&f.checks==1&&f.closed,"selection grant must launch only its pinned reader");}},
    {"outer_fields",[]{auto c=config();for(auto p:outer(c)){Fake f(c);auto m=outer(c);m[p.first]="invalid";f.files[authorization_path(c,true)].bytes=material(m);rejected(f);}}},
    {"inner_fields",[]{auto c=config();for(auto p:inner(c)){Fake f(c);auto m=inner(c);m[p.first]="invalid";f.files[authorization_path(c,false)].bytes=material(m);rejected(f);}}},
    {"missing_duplicate_unknown",[]{auto c=config();for(bool out:{false,true})for(int variant=0;variant<4;++variant){Fake f(c);auto& s=f.files[authorization_path(c,out)].bytes;if(variant==0)s+="schema=2\n";if(variant==1)s+="extra=x\n";if(variant==2)s.pop_back();if(variant==3)s="";rejected(f);}}},
    {"hashes_and_inputs",[]{auto c=config();Fake sample(c);for(auto p:sample.files){Fake f(c);f.files[p.first].sha=std::string(64,'e');rejected(f);Fake g(c);g.files.erase(p.first);rejected(g);}Fake f(c);f.own_ok=false;rejected(f);}},
    {"old_profiles_rejected",[]{auto c=config();for(bool out:{false,true})for(auto kind:{"native-ime-c1","native-ime-c3a-revocation","native-ime-c1-supervision","native-ime-c3a-revocation-supervision"}){Fake f(c);auto m=out?outer(c):inner(c);m["kind"]=kind;f.files[authorization_path(c,out)].bytes=material(m);rejected(f);}}},
    {"exact_reader_contract",[]{auto c=config();Fake f(c);Launch l;check(prepare(c,f,l),"valid preparation");selection_entry::Config child;selection_entry::Grant g;
        check(l.application==ProbePath&&l.arguments.size()==4&&selection_entry::parse(l.arguments,child)&&selection_entry::authorize(child,f.files[authorization_path(c,false)].bytes,InnerSha,PF_S1_PROBE_SHA,g),"same reader parser validates forwarded four arguments");}},
    {"capture_only_forwarded",[]{auto c=config();Fake f(c);auto m=inner(c);m["mode"]="capture-only";f.files[authorization_path(c,false)].bytes=material(m);f.output=sample(c,true);check(success(run(c,f))&&f.launch.mode==selection_entry::Mode::CaptureOnly,"distinct observation mode pinned by grant");}},
    {"duplicate_consumption",[]{auto c=config();Fake f(c);f.consumed=true;rejected(f);}},
    {"receipt_failure",[]{auto c=config();Fake f(c);f.consume_ok=false;rejected(f);}},
    {"job_failure",[]{auto c=config();Fake f(c);f.job_ok=false;auto r=run(c,f);check(r.reason==Reason::StartupFailed&&!f.creates&&!f.terminations,"no launch without job");}},
    {"child_creation_failure",[]{auto c=config();Fake f(c);f.create_ok=false;auto r=run(c,f);check(r.reason==Reason::StartupFailed&&!r.child_created&&!f.terminations,"no fabricated child handle");}},
    {"unverified_child_not_resumed",[]{auto c=config();Fake f(c);f.verify_ok=false;auto r=run(c,f);check(r.reason==Reason::StartupFailed&&!f.resumes&&f.terminations==1&&!f.terminated_job&&r.exit_confirmed,"only original returned handle before verification");}},
    {"resume_failure",[]{auto c=config();Fake f(c);f.resume_ok=false;auto r=run(c,f);check(r.reason==Reason::StartupFailed&&f.terminations==1&&f.terminated_job&&r.exit_confirmed,"owned job cleanup after failed resume");}},
    {"private_job_policy",[]{auto c=config();Fake f(c);run(c,f);check(f.policy.kill_on_close&&!f.policy.inheritable&&!f.policy.breakaway&&f.policy.active_limit==1&&f.launch.std_handles_only&&!f.launch.inherit_job&&f.launch.flags==CreationFlags,"single-member private suspended launch");}},
    {"blocked_child_deadline",[]{auto c=config();Fake f(c);f.exit_at=UINT64_MAX;auto r=run(c,f);check(r.reason==Reason::Timeout&&r.elapsed==90000&&r.exit_confirmed&&f.terminated_job&&f.terminations==1&&f.max_wait<=250&&!f.checks,"external deadline stops only owned child");}},
    {"kill_call_not_exit_confirmation",[]{auto c=config();Fake f(c);f.exit_at=UINT64_MAX;f.terminate_exits=false;auto r=run(c,f);check(r.reason==Reason::TerminationUnconfirmed&&r.elapsed==95000&&!r.exit_confirmed&&!success(r)&&f.terminations==1,"5 second confirmation bound");}},
    {"termination_failure",[]{auto c=config();Fake f(c);f.exit_at=UINT64_MAX;f.terminate_ok=false;auto r=run(c,f);check(r.reason==Reason::TerminationUnconfirmed&&!r.exit_confirmed&&f.terminations==1,"no retry after failed termination");}},
    {"termination_exception",[]{auto c=config();Fake f(c);f.exit_at=UINT64_MAX;f.throw_terminate=true;auto r=run(c,f);check(r.reason==Reason::TerminationUnconfirmed&&f.terminations==1&&f.closes==1,"exception cannot repeat termination");}},
    {"wait_failure",[]{auto c=config();Fake f(c);f.wait_fail=true;auto r=run(c,f);check(!success(r)&&f.terminations==1&&!f.checks,"unknown exit cannot accept metadata");}},
    {"exit_code_unknown",[]{auto c=config();Fake f(c);f.code_ok=false;auto r=run(c,f);check(r.reason==Reason::WaitFailed&&r.exit_confirmed&&!f.checks,"missing exit code not zero");}},
    {"cancel_before_create",[]{auto c=config();Fake f(c);f.cancel_at=1000;auto r=run(c,f);check(r.reason==Reason::Cancelled&&!f.creates&&!f.jobs,"early cancellation");}},
    {"cancel_running",[]{auto c=config();Fake f(c);f.exit_at=UINT64_MAX;f.cancel_at=1500;auto r=run(c,f);check(r.reason==Reason::Cancelled&&r.elapsed==500&&r.exit_confirmed&&f.terminations==1,"cancellation shares original owner");}},
    {"setup_consumes_budget",[]{auto c=config();for(int stage=0;stage<3;++stage){Fake f(c);if(stage==0)f.job_cost=90000;if(stage==1)f.create_cost=90000;if(stage==2)f.verify_cost=90000;auto r=run(c,f);check(r.deadline_exceeded&&!f.resumes&&!success(r),"startup does not reset deadline");}}},
    {"deadline_signal_race",[]{auto c=config();Fake f(c);f.exit_at=91000;auto r=run(c,f);check(r.exit_confirmed&&r.deadline_exceeded&&!success(r),"signal at deadline is not success");}},
    {"clock_overflow",[]{auto c=config();Fake f(c);f.clock=UINT64_MAX-10;auto r=run(c,f);check(!f.creates&&!f.jobs&&!success(r),"overflow before resource acquisition");}},
    {"clock_reversal",[]{auto c=config();Fake f(c);f.create_cost=UINT64_MAX;auto r=run(c,f);check(!f.resumes&&f.terminations==1&&!success(r),"clock reversal closes original child");}},
    {"exception_after_creation",[]{auto c=config();Fake f(c);f.throw_verify=true;auto r=run(c,f);check(!f.resumes&&f.terminations==1&&!f.terminated_job&&r.exit_confirmed&&f.closes==1,"exception retains original child handle");}},
    {"output_failure",[]{auto c=config();Fake f(c);f.output_ok=false;auto r=run(c,f);check(r.reason==Reason::OutputFailed&&r.exit_confirmed&&!success(r)&&f.checks==1,"natural exit requires verified metadata");}},
    {"truncated_output",[]{auto c=config();Fake f(c);f.output.pop_back();auto r=run(c,f);check(r.reason==Reason::OutputFailed&&!success(r),"partial output is not a trial");}},
    {"terminal_cleanup_mismatch",[]{auto c=config();Fake f(c);f.code=2;auto r=run(c,f);check(r.reason==Reason::OutputFailed&&!success(r),"unknown cleanup exit cannot carry clean terminal");}},
    {"output_validation_budget",[]{auto c=config();Fake f(c);f.output_cost=90000;auto r=run(c,f);check(r.deadline_exceeded&&!success(r)&&f.checks==1,"validation cannot reset outer deadline");}},
    {"metadata_separation",[]{auto c=config();Fake f(c);auto r=run(c,f);auto s=result_json(c,r);check(s.find("\"schema\":2")!=s.npos&&s.find("selection_supervision_result")!=s.npos&&s.find("\"product_permission\":false")!=s.npos&&s.find(InnerSha)==s.npos,"selection result has distinct kind and no grant bytes");}},
    {"cleanup_idempotent",[]{auto c=config();Fake f(c);run(c,f);f.close_resources();check(f.closes==1&&!f.live,"one owned cleanup");}},
};}
}
int main(int argc,char** argv){auto all=tests();if(argc==2&&std::string(argv[1])=="--list"){for(auto& t:all)std::printf("%s\n",t.first);return 0;}
std::string only;if(argc==3&&std::string(argv[1])=="--case")only=argv[2];else if(argc!=1)return 2;unsigned ran=0,failed=0;
for(auto& t:all){if(!only.empty()&&only!=t.first)continue;++ran;try{t.second();std::printf("PASS %s\n",t.first);}catch(const std::exception& e){++failed;std::printf("FAIL %s: %s\n",t.first,e.what());}}
if(!ran)return 2;std::printf("PF_SELECTION_SUPERVISOR_FAKE_ONLY_V1 passed=%u failed=%u\n",ran-failed,failed);return failed?1:0;}
