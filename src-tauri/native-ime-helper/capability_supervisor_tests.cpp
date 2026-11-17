#define PF_SUPERVISOR_TESTS
#include "capability_supervisor.cpp"
#define PF_CAPABILITY_TESTS
#include "capability_probe.cpp"
#include <functional>
#include <stdexcept>
#include <cstdlib>

// The shared probe parser is exercised here; protocol execution is outside S1.
namespace pf_ime {
bool decode_frame(const std::uint8_t*, unsigned, Frame&) noexcept { std::abort(); }
}

namespace {
using namespace s1;
void check(bool ok, const char* message) { if (!ok) throw std::runtime_error(message); }
Config config() { return {std::string(32, 'a'), std::string(64, 'b')}; }
const std::string OwnSha(64, 'c'), InnerSha(64, 'd');
std::string material(const std::map<std::string, std::string>& values) {
    std::string result; for (const auto& p : values) result += p.first + "=" + p.second + "\n"; return result;
}
std::map<std::string, std::string> outer(const Config& c) {
    return {{"schema","1"},{"kind",OuterKind},{"trial",c.trial},{"supervisor_sha256",OwnSha},{"probe_sha256",PF_S1_PROBE_SHA},{"probe_authorization_sha256",InnerSha},
        {"wall_ms","90000"},{"kill_wait_ms","5000"},{"terminate_owned_child_on_timeout","yes"},{"retain_until_target_exit","yes"},{"metadata_only","yes"},{"no_product_permission","yes"}};
}
std::map<std::string, std::string> inner(const Config& c) {
    return {{"schema","1"},{"kind",InnerKind},{"trial",c.trial},{"probe_sha256",PF_S1_PROBE_SHA},{"dll_sha256",PF_C1_DLL_SHA},{"build_id",PF_C1_BUILD_ID},
        {"pid","123"},{"tid","456"},{"process_created","100000"},{"thread_created","100001"},{"window","789"},{"focus","790"},{"duration_ms",RevokeProfile?"45000":"80000"},{"requests",RevokeProfile?"2":"24"},{"interval_ms",RevokeProfile?"0":"1000"},
        {"edge_version","157.0.4341.60"},{"ime_profile","microsoft-pinyin-declared"},{"retain_until_target_exit","yes"},{"metadata_only","yes"},{"no_product_permission","yes"}};
}
struct Fake : Ops {
    std::map<std::wstring, File> files;
    u64 clock = 1000, exit_at = 1200, cancel_at = UINT64_MAX, job_cost = 0, child_cost = 0, verify_cost = 0, resume_cost = 0;
    bool own_ok = true, consume_ok = true, consumed = false, job_ok = true, child_ok = true, verify_ok = true, resume_ok = true;
    bool wait_fail = false, query_ok = true, terminate_ok = true, terminate_exits = true, throw_verify = false, throw_terminate = false;
    bool closed = false, job_live = false, child_live = false, child_signaled = false, resumed = false, last_termination_job = false;
    unsigned consumes = 0, jobs = 0, creates = 0, verifies = 0, resumes = 0, waits = 0, terminations = 0, closes = 0, close_calls = 0, queries = 0;
    u32 child_exit = 0, max_wait = 0;
    JobPolicy policy; Launch launch;
    explicit Fake(const Config& c) {
        files[authorization_path(c, true)] = {material(outer(c)), c.authorization_sha};
        files[authorization_path(c, false)] = {material(inner(c)), InnerSha};
        files[PF_C1_PROBE_PATH] = {"probe", PF_S1_PROBE_SHA};
        files[PF_C1_MANIFEST_PATH] = {"manifest", PF_C1_MANIFEST_SHA};
        files[PF_C1_DLL_PATH] = {"dll", PF_C1_DLL_SHA};
    }
    bool own_image(File& out) override { out = {"self", OwnSha}; return own_ok; }
    bool read_locked(const std::wstring& path, unsigned limit, File& out) override {
        auto it = files.find(path); if (it == files.end() || it->second.bytes.size() > limit) return false; out = it->second; return true;
    }
    bool consume(const Config&) override { ++consumes; if (consumed || !consume_ok) return false; consumed = true; return true; }
    u64 now() override { return clock; }
    bool cancelled() override { return clock >= cancel_at; }
    bool create_job(const JobPolicy& value) override { ++jobs; policy = value; clock += job_cost; job_live = job_ok; return job_ok; }
    bool create_child(const Launch& value) override {
        ++creates; launch = value; clock += child_cost; check(job_live, "creation needs a private job"); child_live = child_ok; return child_ok;
    }
    bool verify_child() override { ++verifies; clock += verify_cost; if (throw_verify) throw std::runtime_error("verify failure"); return verify_ok; }
    bool resume() override { ++resumes; clock += resume_cost; check(child_live && verifies && verify_ok, "resume requires verified ownership"); resumed = resume_ok; return resume_ok; }
    Wait wait(u32 duration) override {
        ++waits; max_wait = std::max(max_wait, duration); check(child_live, "wait only original owned process");
        if (wait_fail) return Wait::Failed;
        if (child_signaled || (resumed && clock >= exit_at)) { child_signaled = true; return Wait::Signaled; }
        clock += duration;
        if (resumed && clock >= exit_at) { child_signaled = true; return Wait::Signaled; }
        return Wait::Timeout;
    }
    bool exit_code(u32& value) override { ++queries; check(child_signaled, "exit code never proves liveness"); value = child_exit; return query_ok; }
    bool terminate(bool through_job) override {
        ++terminations; last_termination_job = through_job; check(child_live, "terminate only original owned process");
        if (throw_terminate) throw std::runtime_error("termination adapter failure");
        if (through_job) check(verify_ok && verifies, "unverified job membership needs original handle fallback");
        if (terminate_ok && terminate_exits) { child_signaled = true; child_exit = 0xe001; }
        return terminate_ok;
    }
    void close_resources() noexcept override {
        ++close_calls; if (closed) return; closed = true; ++closes; job_live = false; child_live = false;
    }
};
void rejected(const Config& c, Fake& f) {
    auto result = run(c, f); check(result.reason == Reason::Rejected && !result.child_created && f.creates == 0 && f.consumes == 0, "invalid material must fail before consumption and creation");
}
}
int main() {
    using Test = std::pair<const char*, std::function<void()>>;
    std::vector<Test> tests = {
        {"strict_cli", [] { Config c; auto good = config(); check(parse({L"--trial",wide(good.trial),L"--supervision-authorization-sha256",wide(good.authorization_sha)},c) && c.trial == good.trial,"valid CLI");
            check(!parse({L"--trial",wide(good.trial),L"--trial",wide(good.trial)},c),"duplicate CLI"); check(!parse({L"--pid",L"1",L"--trial",wide(good.trial)},c),"no PID control");
            check(!parse({L"--trial",L"..",L"--supervision-authorization-sha256",wide(good.authorization_sha)},c),"no traversal"); check(!parse({},c),"no defaults"); }},
        {"natural_exit", [] { auto c=config(); Fake f(c); auto r=run(c,f); check(success(r) && r.child_created && r.exit_confirmed && !r.termination_requested && f.resumes==1 && f.closes==1,"normal owned process completes"); }},
        {"nonzero_child", [] { auto c=config(); Fake f(c); f.child_exit=14; auto r=run(c,f); check(!success(r)&&r.reason==Reason::NaturalExit&&r.exit_code==14&&r.exit_confirmed,"preserve probe refusal"); }},
        {"outer_field_mutations", [] { auto c=config(); for(const auto& p:outer(c)) { Fake f(c);auto values=outer(c);values[p.first]="invalid";f.files[authorization_path(c,true)].bytes=material(values);rejected(c,f); } }},
        {"inner_field_mutations", [] { auto c=config(); for(const auto& p:inner(c)) { Fake f(c);auto values=inner(c);values[p.first]="invalid";f.files[authorization_path(c,false)].bytes=material(values);rejected(c,f); } }},
        {"malformed_material", [] { auto c=config(); for(bool is_outer:{true,false}) for(unsigned n=0;n<6;++n) { Fake f(c);auto& bytes=f.files[authorization_path(c,is_outer)].bytes;
            if(n==0)bytes+="schema=1\n";if(n==1)bytes+="unknown=x\n";if(n==2)bytes.pop_back();if(n==3)bytes+="\n";if(n==4)bytes.assign(8193,'x');if(n==5)bytes[0]='\0';rejected(c,f); } }},
        {"wrong_hashes", [] { auto c=config(); for(const auto& p:std::vector<std::wstring>{authorization_path(c,true),authorization_path(c,false),PF_C1_PROBE_PATH,PF_C1_MANIFEST_PATH,PF_C1_DLL_PATH}) { Fake f(c);f.files[p].sha=std::string(64,'e');rejected(c,f); } }},
        {"missing_inputs", [] { auto c=config(); Fake sample(c); for(const auto& p:sample.files) { Fake f(c);f.files.erase(p.first);rejected(c,f); } Fake f(c);f.own_ok=false;rejected(c,f); }},
        {"numeric_boundaries", [] { auto c=config(); for(const auto& p:std::vector<std::pair<const char*,const char*>>{{"pid","0"},{"pid","4294967296"},{"tid","0"},{"tid","4294967296"},{"window","0"},{"focus","0"},{"process_created","0"},{"thread_created","0"},{"duration_ms","0"},{"duration_ms","80001"},{"requests","0"},{"requests","25"},{"interval_ms","999"},{"interval_ms","90001"},{"window","18446744073709551616"},{"requests","-1"},{"duration_ms","23000"}}) {
            Fake f(c);auto v=inner(c);v[p.first]=p.second;f.files[authorization_path(c,false)].bytes=material(v);rejected(c,f); } }},
        {"single_request_interval", [] { auto c=config();Fake f(c);auto v=inner(c);v["requests"]="1";v["interval_ms"]="0";f.files[authorization_path(c,false)].bytes=material(v);check(success(run(c,f))==!RevokeProfile,"single request is only a snapshot contract"); }},
        {"crlf_and_order", [] { auto c=config();Fake f(c);for(bool is_outer:{true,false}) { auto& bytes=f.files[authorization_path(c,is_outer)].bytes;std::string crlf;for(char ch:bytes)crlf+=ch=='\n'?"\r\n":std::string(1,ch);bytes=crlf; }check(success(run(c,f)),"existing CRLF contract"); }},
        {"fresh_consumption_required", [] { auto c=config();Fake f(c);f.consumed=true;auto r=run(c,f);check(r.reason==Reason::Rejected&&f.consumes==1&&!f.creates,"duplicate trial cannot launch"); }},
        {"consumption_failure", [] { auto c=config();Fake f(c);f.consume_ok=false;auto r=run(c,f);check(!r.child_created&&!f.jobs&&!f.creates,"receipt failure precedes job"); }},
        {"job_failure", [] { auto c=config();Fake f(c);f.job_ok=false;auto r=run(c,f);check(r.reason==Reason::StartupFailed&&f.jobs==1&&!f.creates&&f.consumed&&f.closes==1,"no fallback launch"); }},
        {"creation_failure", [] { auto c=config();Fake f(c);f.child_ok=false;auto r=run(c,f);check(r.reason==Reason::StartupFailed&&f.creates==1&&!f.resumes&&!f.terminations&&f.closes==1,"failed creation owns no process"); }},
        {"failed_creation_deadline", [] { auto c=config();Fake f(c);f.child_ok=false;f.child_cost=90000;auto r=run(c,f);check(r.reason==Reason::Timeout&&r.deadline_exceeded&&r.elapsed==90000&&!r.child_created,"failed startup retains elapsed deadline evidence"); }},
        {"membership_failure_original_handle", [] { auto c=config();Fake f(c);f.verify_ok=false;auto r=run(c,f);check(r.reason==Reason::StartupFailed&&r.exit_confirmed&&f.terminations==1&&!f.last_termination_job&&!f.resumes,"unverified member uses only returned child handle"); }},
        {"resume_failure", [] { auto c=config();Fake f(c);f.resume_ok=false;auto r=run(c,f);check(r.reason==Reason::StartupFailed&&r.exit_confirmed&&f.terminations==1&&f.last_termination_job,"resume failure still retires owned child"); }},
        {"blocked_child_timeout", [] { auto c=config();Fake f(c);f.exit_at=UINT64_MAX;auto r=run(c,f);check(r.reason==Reason::Timeout&&r.deadline_exceeded&&r.exit_confirmed&&f.terminations==1&&f.last_termination_job&&f.max_wait<=250&&r.elapsed==90000,"one deadline interrupts uncooperative child in fake model"); }},
        {"termination_not_confirmation", [] { auto c=config();Fake f(c);f.exit_at=UINT64_MAX;f.terminate_exits=false;auto r=run(c,f);check(r.reason==Reason::TerminationUnconfirmed&&r.termination_succeeded&&!r.exit_confirmed&&!success(r)&&r.elapsed==95000,"termination call success is not signal"); }},
        {"termination_call_failure", [] { auto c=config();Fake f(c);f.exit_at=UINT64_MAX;f.terminate_ok=false;auto r=run(c,f);check(r.reason==Reason::TerminationUnconfirmed&&!r.termination_succeeded&&!r.exit_confirmed&&f.terminations==1,"failed termination never retries"); }},
        {"wait_failure", [] { auto c=config();Fake f(c);f.wait_fail=true;auto r=run(c,f);check(!success(r)&&r.reason==Reason::TerminationUnconfirmed&&f.terminations==1&&f.closes==1,"wait error cannot claim exit"); }},
        {"exit_code_failure", [] { auto c=config();Fake f(c);f.query_ok=false;auto r=run(c,f);check(!success(r)&&r.reason==Reason::WaitFailed&&r.exit_confirmed&&result_json(c,r).find("\"child_exit_code\":null")!=std::string::npos,"unknown exit code cannot become zero"); }},
        {"cancel_before_start", [] { auto c=config();Fake f(c);f.cancel_at=1000;auto r=run(c,f);check(r.reason==Reason::Cancelled&&!f.consumes&&!f.creates,"cancel before consumption"); }},
        {"cancel_running", [] { auto c=config();Fake f(c);f.exit_at=UINT64_MAX;f.cancel_at=1500;auto r=run(c,f);check(r.reason==Reason::Cancelled&&r.exit_confirmed&&f.terminations==1&&r.elapsed==500,"cancel no fresh budget"); }},
        {"startup_cost_not_reset", [] { auto c=config();Fake f(c);f.child_cost=89000;f.exit_at=UINT64_MAX;auto r=run(c,f);check(r.reason==Reason::Timeout&&r.elapsed==90000,"creation consumes original budget"); }},
        {"expired_before_resume", [] { auto c=config();Fake f(c);f.verify_cost=90000;auto r=run(c,f);check(r.deadline_exceeded&&r.exit_confirmed&&!f.resumes&&f.terminations==1,"do not resume expired child"); }},
        {"expired_before_create", [] { auto c=config();Fake f(c);f.job_cost=90000;auto r=run(c,f);check(r.reason==Reason::Timeout&&!f.creates&&r.elapsed==90000,"job setup uses same deadline"); }},
        {"deadline_signal_race", [] { auto c=config();Fake f(c);f.exit_at=91000;auto r=run(c,f);check(r.exit_confirmed&&r.deadline_exceeded&&!success(r)&&!f.terminations,"late signal never promotes success"); }},
        {"clock_overflow", [] { auto c=config();Fake f(c);f.clock=UINT64_MAX-10;auto r=run(c,f);check(!success(r)&&!f.jobs&&!f.creates,"overflow rejects before creating resources"); }},
        {"clock_reversal", [] { auto c=config();Fake f(c);f.child_cost=UINT64_MAX;auto r=run(c,f);check(!success(r)&&!f.resumes&&f.terminations==1,"clock reversal stops owned child"); }},
        {"exception_after_create", [] { auto c=config();Fake f(c);f.throw_verify=true;auto r=run(c,f);check(!success(r)&&f.terminations==1&&!f.last_termination_job&&f.closes==1,"exception preserves original handle fallback"); }},
        {"termination_exception_no_retry", [] { auto c=config();Fake f(c);f.exit_at=UINT64_MAX;f.throw_terminate=true;auto r=run(c,f);check(r.reason==Reason::TerminationUnconfirmed&&f.terminations==1&&f.closes==1,"adapter exception cannot repeat termination or reset its budget"); }},
        {"launch_policy", [] { auto c=config();Fake f(c);run(c,f);check(f.policy.kill_on_close&&!f.policy.inheritable&&!f.policy.breakaway&&f.policy.active_limit==1,"private one-member last-close job");
            check(f.launch.flags==CreationFlags&&f.launch.std_handles_only&&!f.launch.inherit_job&&f.launch.application==PF_C1_PROBE_PATH,"only pinned suspended no-window process"); }},
        {"exact_child_arguments", [] { auto c=config();Fake f(c);run(c,f);auto& a=f.launch.arguments;check(a.size()==30,"existing fifteen options only");std::map<std::wstring,std::wstring> v;for(unsigned i=0;i<a.size();i+=2)check(v.emplace(a[i],a[i+1]).second,"no duplicate forwarding");
            check(v[L"--output"]==trial_path(c,false)&&v[L"--authorization"]==authorization_path(c,false)&&v[L"--authorization-sha256"]==wide(InnerSha)&&v[L"--pid"]==L"123"&&v[L"--duration-ms"]==(RevokeProfile?L"45000":L"80000"),"frozen inner scope drives child"); }},
        {"actual_probe_contract", [] { auto c=config();for(unsigned variant=0;variant<3;++variant) { Fake f(c);auto values=inner(c);if(variant==1)values["pid"]="00123";if(variant==2){values["requests"]="1";values["interval_ms"]="0";}
            auto& file=f.files[authorization_path(c,false)];file.bytes=material(values);Launch launch;if(RevokeProfile&&variant==2){check(!prepare(c,f,launch),"C3 rejects a snapshot request");continue;}check(prepare(c,f,launch),"supervisor accepts valid inner material");c1::Config child;
            check(c1::parse(launch.arguments,child)&&c1::authorize(child,{file.bytes,file.sha},PF_S1_PROBE_SHA),"forwarded material must pass unchanged probe parser and authorization"); } }},
        {"profile_kind_separation", [] {auto c=config();for(bool outer_case:{false,true}){Fake f(c);auto values=outer_case?outer(c):inner(c);values["kind"]=outer_case?(RevokeProfile?"native-ime-c1-supervision":"native-ime-c3a-revocation-supervision"):(RevokeProfile?"native-ime-c1":"native-ime-c3a-revocation");f.files[authorization_path(c,outer_case)].bytes=material(values);auto result=run(c,f);check(!success(result)&&f.jobs==0&&f.creates==0,"wrong profile is rejected before job/process");}}},
        {"windows_quoting", [] { check(quote(L"")==L"\"\"","empty");check(quote(L"a b")==L"\"a b\"","space");check(quote(L"a\\")==L"\"a\\\\\"","trailing slash");check(quote(L"a\"b")==L"\"a\\\"b\"","embedded quote"); }},
        {"separate_output_paths", [] { auto c=config();check(trial_path(c,true)!=trial_path(c,false)&&trial_path(c,true).find(L"\\supervision\\")!=std::wstring::npos,"supervisor never reserves probe directory"); }},
        {"cleanup_once", [] { auto c=config();Fake f(c);run(c,f);check(f.close_calls==1&&f.closes==1&&!f.child_live&&!f.job_live,"all resources owned by one scope");f.close_resources();check(f.closes==1,"repeated disposal safe"); }},
        {"metadata_result", [] { auto c=config();Result r;auto text=result_json(c,r);check(std::count(text.begin(),text.end(),':')==13,"fixed thirteen fields");check(text.find("\"service_retirement\":\"unconfirmed\"")!=text.npos&&text.find("\"product_permission\":false")!=text.npos&&text.find(c.authorization_sha)==text.npos&&text.find(InnerSha)==text.npos&&text.find("nonce")==text.npos,"no payload or authorization bytes"); }},
    };
    unsigned failed=0;
    for(const auto& test:tests) { try { test.second(); std::printf("PASS %s\n",test.first); } catch(const std::exception& e) { ++failed;std::printf("FAIL %s: %s\n",test.first,e.what()); } }
    std::printf("S1_TEST_RESULT passed=%u failed=%u live_adapters_compiled=0\n",unsigned(tests.size())-failed,failed);
    return failed?1:0;
}
