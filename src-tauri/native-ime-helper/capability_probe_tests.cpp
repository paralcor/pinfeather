#define PF_CAPABILITY_TESTS 1
#include "capability_probe.cpp"
#define PF_CAPABILITY_TARGET_TESTS
#include "capability_target.cpp"
#include <stdexcept>

namespace {
using namespace c1;
void check(bool good,const char* what){if(!good)throw std::runtime_error(what);}
std::wstring wide(const std::string& value){return {value.begin(),value.end()};}
std::vector<std::wstring> arguments(){
    const std::wstring trial(32,L'1');
    return {L"--dll",PF_C1_DLL_PATH,L"--manifest",PF_C1_MANIFEST_PATH,L"--authorization",std::wstring(TaskRoot)+L"\\authorizations\\"+trial+L".auth",
        L"--output",std::wstring(TaskRoot)+L"\\trials\\"+trial,L"--trial",trial,L"--authorization-sha256",std::wstring(64,L'e'),
        L"--pid",L"22",L"--tid",L"33",L"--process-created",L"66",L"--thread-created",L"77",L"--window",L"1",L"--focus",L"2",
        L"--duration-ms",RevokeProfile?L"45000":L"10000",L"--requests",RevokeProfile?L"2":L"3",L"--interval-ms",RevokeProfile?L"0":L"1000"};
}
Config config(){Config c;check(parse(arguments(),c),"valid explicit config");return c;}
File authorization(const Config& c){
    std::string text="kind="+std::string(GrantKind)+"\nschema=1\ntrial="+c.trial+"\nprobe_sha256="+std::string(64,'d')+"\ndll_sha256="+PF_C1_DLL_SHA+"\nbuild_id="+PF_C1_BUILD_ID+"\n";
    for(auto pair:std::vector<std::pair<std::string,u64>>{{"pid",c.pid},{"tid",c.tid},{"process_created",c.process_created},{"thread_created",c.thread_created},{"window",c.window},{"focus",c.focus},{"duration_ms",c.duration},{"requests",c.requests},{"interval_ms",c.interval}})text+=pair.first+"="+std::to_string(pair.second)+"\n";
    text+="edge_version=157.0.4341.60\nime_profile=microsoft-pinyin-declared\nretain_until_target_exit=yes\nmetadata_only=yes\nno_product_permission=yes\n";
    return {text,c.authorization_sha};
}
class Fake:public Ops {
public:
    Config cfg;u64 clock=100,read_cost=0,version_value=1;unsigned attaches=0,retires=0,consumes=0,sends=0,probes=0;
    bool consumed=false,stop=false,target_good=true,attach_good=true,output_good=true,wrong_request=false;
    bool bad_hello=false,bad_bound=false,gap=false,unknown=false,stale=false,foreign=false,bad_route=false,stop_ack=true;
    unsigned target_fail_at=0,target_dirty_at=0,cancel_receive_at=0,receives=0,throw_target_at=0;bool throw_attach=false;
    File auth;std::string own=std::string(64,'d'),manifest_sha=PF_C1_MANIFEST_SHA,dll_sha=PF_C1_DLL_SHA;
    cap_target::Ops* metadata=nullptr;cap_target::FailureDetail metadata_failure{cap_target::Failure::Focus};
    Route route;std::vector<Frame> queue;std::vector<Observation> observations;u64 sequence=0;
    explicit Fake(const Config& c):cfg(c),auth(authorization(c)){
        route.helper.fill(17);decode_id(PF_C1_BUILD_ID,route.build);
        pf_ime::Identity identity;identity.parent=11;identity.target=c.pid;identity.tid=c.tid;identity.session=44;
        identity.parent_created=55;identity.target_created=c.process_created;identity.thread_created=c.thread_created;identity.nonce.fill(68);identity.dll_hash.fill(85);
        pf_ime::encode_identity(identity,route.identity.data());
    }
    u64 now()override{return clock;}bool cancelled()override{return stop;}void wait_until(u64 until)override{clock=std::max(clock,until);}
    bool read(const std::wstring& path,unsigned,File& f)override{
        if(path==cfg.authorization)f=auth;else if(path==cfg.manifest)f={"manifest",manifest_sha};else if(path==cfg.dll)f={"",dll_sha};else return false;return true;
    }
    std::string self_sha()override{return own;}
    bool consume(const Config&,const std::string&)override{++consumes;if(consumed)return false;consumed=true;return true;}
    bool target(const Config& c)override{++probes;metadata_failure={cap_target::Failure::Focus};if(probes==throw_target_at)throw std::runtime_error("fake target exception");if(probes==target_dirty_at)++version_value;if(!target_good||probes==target_fail_at)return false;if(metadata){cap_target::Observation expected{},out;expected.window=c.window;expected.focus=c.focus;expected.created=c.process_created;expected.pid=c.pid;expected.tid=c.tid;return cap_target::read(*metadata,expected,out,metadata_failure);}return true;}
    cap_target::FailureDetail target_failure()const noexcept override{return metadata_failure;}
    bool attach(const Config&,u64 until,Route& out)override{++attaches;if(throw_attach)throw std::runtime_error("fake attach exception");out=route;if(bad_route)out.identity[4]^=1;return clock<until&&attach_good;}
    Frame base(Kind k){Frame f;f.kind=k;f.helper=route.helper;f.build=route.build;return f;}
    bool send(const Frame& f,u64)override{
        ++sends;Frame reply;
        if(f.kind==Kind::Hello){reply=base(Kind::HelloAck);reply.size=104;std::memcpy(reply.payload.data(),route.identity.data(),104);if(bad_hello)reply.payload[40]^=1;}
        else if(f.kind==Kind::Bind){reply=base(Kind::Bound);reply.binding=bad_bound?3:2;reply.version=version_value;reply.context=1;}
        else if(f.kind==Kind::Snapshot){reply=base(Kind::Result);reply.binding=2;reply.publication=++sequence+(gap?1:0);reply.request=f.request+(wrong_request?1:0);reply.subject=f.subject;reply.stage=f.stage;reply.state=unknown?0:2;reply.reason=unknown?15:0;reply.version=version_value;reply.context=1;reply.remaining_ms=1000;if(foreign){auto old=reply;old.binding=777;old.publication=UINT64_MAX;old.context=UINT64_MAX;queue.push_back(old);}}
        else if(f.kind==Kind::StopLease){reply=base(Kind::LeaseStopped);reply.binding=2;reply.size=8;reply.payload[0]=stop_ack?3:4;}
        else return false;queue.push_back(reply);return true;
    }
    bool receive(std::vector<std::uint8_t>& bytes,u64)override{
        clock+=read_cost;if(++receives==cancel_receive_at)stop=true;if(queue.empty())return false;auto f=queue.front();queue.erase(queue.begin());bytes.resize(4096);unsigned n=4096;
        if(!pf_ime::encode_frame(f,bytes.data(),n))return false;bytes.resize(n);if(stale&&f.kind==Kind::Result)++version_value;return true;
    }
    u64 version()override{return version_value;}
    bool log(const Config&,const Observation& o)override{observations.push_back(o);return output_good;}
    void retire()override{++retires;version_value=0;}
};
void valid_arguments(){auto c=config();check(c.pid==22&&c.tid==33&&c.requests==3,"parsed identity and limit");}
void invalid_arguments(){
    auto a=arguments();a.push_back(L"--unknown");a.push_back(L"secret");Config c;check(!parse(a,c),"unknown option");
    a=arguments();a.push_back(L"--pid");a.push_back(L"22");check(!parse(a,c),"duplicate option");
    for(auto key:{L"--pid",L"--requests",L"--duration-ms"}){a=arguments();for(unsigned i=0;i<a.size();i+=2)if(a[i]==key)a[i+1]=L"18446744073709551616";check(!parse(a,c),"overflow");}
}
void grant_scope(){auto c=config();auto a=authorization(c);check(authorize(c,a,std::string(64,'d')),"exact grant");check(!authorize(c,a,std::string(64,'f')),"probe hash binding");a.bytes+="other=AUTH_SECRET_DO_NOT_LOG\n";check(!authorize(c,a,std::string(64,'d')),"unknown grant field");}
void actual_engine(){auto c=config();Fake f(c);auto r=run(c,f);check(r.code==Code::Complete&&r.samples==3&&r.lease_stopped,"actual engine completes");check(f.attaches==1&&f.retires==1&&f.consumes==1&&f.observations.size()==3,"bounded lifecycle");}
void refusal_before_attach(){auto c=config();Fake f(c);f.auth.sha=std::string(64,'0');auto r=run(c,f);check(r.code==Code::Authorization&&f.attaches==0&&f.consumes==0,"bad grant refuses before consume/attach");}
void once_only(){auto c=config();Fake f(c);auto first=run(c,f);auto second=run(c,f);check(first.code==Code::Complete&&second.code==Code::Consumed&&f.attaches==1,"one consumed trial one attach");}
void unmatched_result_is_not_logged(){auto c=config();Fake f(c);f.wrong_request=true;auto r=run(c,f);check(r.code==Code::Protocol&&r.samples==0&&f.observations.empty()&&f.retires==1,"unmatched result is never attributed to target A");}
void target_change_is_not_logged_as_candidate(){auto c=config();Fake f(c);f.target_fail_at=3;auto r=run(c,f);check(r.code==Code::Target&&r.samples==0&&f.observations.empty(),"post-read target failure produces no positive observation");}
void cancellation_during_receive(){auto c=config();Fake f(c);f.cancel_receive_at=3;auto r=run(c,f);check(r.code==Code::Cancelled&&r.samples==0&&f.observations.empty()&&f.retires==1,"cancelled receive cannot emit an observation");}
void original_deadline(){auto c=config();Fake f(c);f.read_cost=2500;auto r=run(c,f);check(r.code==Code::Expired&&r.samples==1&&f.observations.size()==1&&f.attaches==1&&f.retires==1,"all requests consume the same run deadline");}
void bounded_parameters(){
    for(auto pair:std::vector<std::pair<std::wstring,std::wstring>>{{L"--requests",L"25"},{L"--duration-ms",L"90001"},{L"--pid",L"0"},{L"--thread-created",L"0"},{L"--interval-ms",L"0"},{L"--output",L"D:\\outside"},{L"--dll",L"relative.dll"},{L"--trial",std::wstring(32,L'0')},{L"--authorization",std::wstring(TaskRoot)+L"\\authorizations\\..\\other.auth"}}){auto a=arguments();for(unsigned i=0;i<a.size();i+=2)if(a[i]==pair.first)a[i+1]=pair.second;Config c;check(!parse(a,c),"bounded exact parameters");}
}
void grant_mutations(){
    auto c=config();auto good=authorization(c);std::vector<std::pair<std::string,std::string>> changes={{"pid=22\n","pid=23\n"},{"trial="+c.trial,"trial="+std::string(32,'2')},{"retain_until_target_exit=yes","retain_until_target_exit=no"},{"metadata_only=yes","metadata_only=no"},{"no_product_permission=yes","no_product_permission=no"},{"edge_version=157.0.4341.60","edge_version=secret"},{"schema=1","schema=2"},{"ime_profile=microsoft-pinyin-declared","ime_profile=other"}};
    for(auto pair:changes){auto bad=good;auto p=bad.bytes.find(pair.first);check(p!=bad.bytes.npos,"grant mutation location");bad.bytes.replace(p,pair.first.size(),pair.second);check(!authorize(c,bad,std::string(64,'d')),"grant mismatch refuses");}
    auto bad=good;bad.bytes+="schema=1\n";check(!authorize(c,bad,std::string(64,'d')),"duplicate grant key");bad=good;bad.bytes.pop_back();check(!authorize(c,bad,std::string(64,'d')),"truncated grant");bad=good;bad.bytes[0]=0;check(!authorize(c,bad,std::string(64,'d')),"NUL grant");bad=good;bad.bytes.append(8193,'x');check(!authorize(c,bad,std::string(64,'d')),"oversize grant");
}
void pinned_artifacts(){auto c=config();{Fake f(c);f.manifest_sha=std::string(64,'0');auto r=run(c,f);check(r.code==Code::Manifest&&f.attaches==0&&f.consumes==1,"manifest pin after consume");}{Fake f(c);f.dll_sha=std::string(64,'0');auto r=run(c,f);check(r.code==Code::Dll&&f.attaches==0&&f.consumes==1,"DLL pin after consume");}{Fake f(c);f.own=std::string(64,'0');auto r=run(c,f);check(r.code==Code::Authorization&&f.consumes==0&&f.attaches==0,"self hash scope");}}
void peer_identity(){
    auto c=config();for(unsigned case_id=0;case_id<3;++case_id){Fake f(c);f.bad_hello=case_id==0;f.bad_bound=case_id==1;f.bad_route=case_id==2;auto r=run(c,f);check(r.code==Code::Protocol&&r.samples==0&&f.observations.empty()&&f.retires==1,"peer identity/nonce/binding mismatch");}
}
void sequence_and_old_scope(){auto c=config();{Fake f(c);f.gap=true;auto r=run(c,f);check(r.code==Code::Protocol&&r.samples==0&&f.observations.empty(),"publication gap refuses");}{Fake f(c);f.foreign=true;auto r=run(c,f);check(r.code==Code::Complete&&r.samples==3&&f.observations.size()==3,"old binding cannot poison current sequence/context");}}
void unknown_and_stale(){auto c=config();{Fake f(c);f.unknown=true;auto r=run(c,f);check(r.code==Code::Unknown&&r.samples==0&&f.observations.size()==1&&f.observations[0].state==0,"Unknown is not a successful sample");}{Fake f(c);f.stale=true;auto r=run(c,f);check(r.code==Code::Changed&&r.samples==0&&f.observations.empty(),"changed mapped version is not logged as candidate");}}
void partial_failure(){auto c=config();{Fake f(c);f.attach_good=false;auto r=run(c,f);check(r.code==Code::Attach&&f.consumes==1&&f.attaches==1&&f.retires==1,"failed attach remains consumed and retired");}{Fake f(c);f.target_good=false;auto r=run(c,f);check(r.code==Code::Target&&f.consumes==1&&f.attaches==0,"wrong initial target never attaches");}{Fake f(c);f.output_good=false;auto r=run(c,f);check(r.code==Code::Output&&r.samples==0&&f.retires==1,"output failure stops the run");}}
void cancel_and_overflow(){auto c=config();{Fake f(c);f.stop=true;auto r=run(c,f);check(r.code==Code::Cancelled&&f.consumes==0&&f.attaches==0,"cancel before authorization");}{Fake f(c);f.clock=UINT64_MAX-100;auto r=run(c,f);check(r.code==Code::Expired&&f.consumes==0&&f.attaches==0,"deadline overflow");}}
void log_whitelist(){auto c=config();auto line=observation_json(c,{1,1,1,1,100,6,2,0});check(std::count(line.begin(),line.end(),':')==13,"only thirteen fixed log fields");check(line.find(c.authorization_sha)==line.npos&&line.find("nonce")==line.npos&&line.find("payload")==line.npos&&line.find("AUTH_SECRET_DO_NOT_LOG")==line.npos,"no authorization/nonce/raw payload in log");check(line.find("\"product_permission\":false")!=line.npos,"candidate never grants product permission");}
void field_order_and_crlf(){check(field_value("edge_version=157.0.4341.60\r\nother=x\n","edge_version")=="157.0.4341.60","first field with CRLF");check(field_value("other=x\nedge_version=157.0.4341.60\n","edge_version")=="157.0.4341.60","last field");}
void unconfirmed_stop_is_not_complete(){auto c=config();Fake f(c);f.stop_ack=false;auto r=run(c,f);check(r.code!=Code::Complete&&r.samples==3&&!r.lease_stopped&&f.retires==1,"unconfirmed registration removal cannot report completion");}
void target_recheck_dirty_revokes_before_log(){auto c=config();Fake f(c);f.target_dirty_at=3;auto r=run(c,f);check(r.code==Code::Changed&&r.samples==0&&f.observations.empty()&&f.retires==1,"version changed by target recheck cannot emit a stale candidate");}
void refusal_stages(){auto c=config();TargetStage stages[]={TargetStage::PreAttach,TargetStage::PreSnapshot,TargetStage::PostSnapshot};for(unsigned i=0;i<3;++i){Fake f(c);f.target_fail_at=i+1;auto r=run(c,f);check(r.code==Code::Target&&r.target_failure_stage==stages[i]&&r.target_failure_reason==cap_target::Failure::Focus&&r.attach_attempted==(i!=0)&&r.samples==0&&f.observations.empty(),"target refusal stage and attempted attach must survive");}}
void attempted_attach_outcomes(){auto c=config();{Fake f(c);auto r=run(c,f);check(r.code==Code::Complete&&r.attach_attempted,"successful run attempted attach");}{Fake f(c);f.attach_good=false;auto r=run(c,f);check(r.code==Code::Attach&&r.attach_attempted,"failed open_parent is still attempted");}{Fake f(c);f.bad_hello=true;auto r=run(c,f);check(r.code==Code::Protocol&&r.attach_attempted,"early return cannot erase attempted attach");}{Fake f(c);f.auth.sha=std::string(64,'0');check(!run(c,f).attach_attempted,"authorization refusal never attempted attach");}}
void exception_trace(){auto c=config();for(unsigned at:{1u,3u}){Fake f(c);f.throw_target_at=at;auto r=run(c,f);check(r.code==Code::Unknown&&r.attach_attempted==(at==3)&&r.target_failure_stage==TargetStage::None,"exception cannot erase attach or invent a target refusal");}Fake f(c);f.throw_attach=true;auto r=run(c,f);check(r.code==Code::Unknown&&r.attach_attempted&&f.retires==1,"exception during attach retains attempt and retires");}
void result_contract(){Result r{Code::Target};r.target_failure_stage=TargetStage::PostSnapshot;r.target_failure_reason=cap_target::Failure::Focus;r.attach_attempted=true;auto line=result_json(r);check(std::count(line.begin(),line.end(),':')==13&&line.find("\"schema\":3")!=line.npos&&line.find("\"target_failure_stage\":\"post_snapshot\"")!=line.npos&&line.find("\"attach_attempted\":true")!=line.npos&&line.find("\"product_permission\":false")!=line.npos&&line.find("\"control_type_hresult\":null")!=line.npos&&line.find("\"control_type_value\":null")!=line.npos,"schema three exact thirteen fields with absent type detail");check(line.find("nonce")==line.npos&&line.find("payload")==line.npos,"no secret fields");std::printf("C1_RESULT_SCHEMA3_FIXTURE %s",line.c_str());}
class Metadata:public cap_target::Ops {
public:
    Config c;unsigned starts=0,finishes=0,reject_focus_at=0,type_fail_at=0;bool readonly=false;
    std::int32_t type_hresult=std::int32_t(0x80004005u),type_value=cap_target::EditType;
    explicit Metadata(Config value):c(value){}
    bool native(cap_target::Observation& o)override{o={};o.window=c.window;o.focus=c.focus;o.created=c.process_created;o.pid=c.pid;o.tid=c.tid;o.normal=o.desktop=1;return true;}
    cap_target::Failure begin()override{++starts;return cap_target::Failure::None;}
    cap_target::PropertyRead property(cap_target::Property p)override{using P=cap_target::Property;if(p==P::Type&&starts==type_fail_at)return {type_hresult,type_value};std::int32_t value=0;switch(p){case P::Pid:value=c.pid;break;case P::Type:value=cap_target::EditType;break;case P::Focus:case P::Enabled:value=1;break;case P::ReadOnly:value=readonly;break;default:value=0;}return {0,value};}
    bool runtime_id(cap_target::RuntimeId& id)override{id.dimensions=1;id.element_bytes=4;id.type=3;id.lower=0;id.upper=1;id.values={10,20};return true;}
    bool same_focused_element()override{return starts!=reject_focus_at;}
    void finish()noexcept override{++finishes;}
};
void actual_metadata_consumption(){auto c=config();{Fake f(c);Metadata metadata(c);f.metadata=&metadata;auto r=run(c,f);check(r.code==Code::Complete&&r.samples==3&&metadata.starts==7&&metadata.finishes==7,"probe uses actual metadata policy with fake system reads");}{Fake f(c);Metadata metadata(c);metadata.readonly=true;f.metadata=&metadata;auto r=run(c,f);check(r.code==Code::Target&&r.target_failure_stage==TargetStage::PreAttach&&r.target_failure_reason==cap_target::Failure::ReadOnly&&!r.attach_attempted&&f.attaches==0,"metadata read-only rejection propagates before attach");}{Fake f(c);Metadata metadata(c);metadata.reject_focus_at=3;f.metadata=&metadata;auto r=run(c,f);check(r.code==Code::Target&&r.target_failure_stage==TargetStage::PostSnapshot&&r.target_failure_reason==cap_target::Failure::ElementChanged&&r.attach_attempted&&f.observations.empty(),"metadata post-snapshot revocation propagates without a candidate");}}
void type_detail_stages(){auto c=config();TargetStage stages[]={TargetStage::PreAttach,TargetStage::PreSnapshot,TargetStage::PostSnapshot};for(unsigned i=0;i<3;++i)for(bool getter_error:{true,false}){Fake f(c);Metadata metadata(c);f.metadata=&metadata;metadata.type_fail_at=i+1;metadata.type_hresult=getter_error?std::int32_t(0x80004005u):0;metadata.type_value=getter_error?cap_target::EditType:50030;auto r=run(c,f);check(r.code==Code::Target&&r.target_failure_stage==stages[i]&&r.target_failure_reason==cap_target::Failure::Type&&r.attach_attempted==(i!=0)&&r.samples==0&&f.observations.empty(),"Type refusal retains stage and never emits a candidate");check(r.control_type.hresult==std::uint32_t(metadata.type_hresult)&&r.control_type.value==(getter_error?std::optional<std::int32_t>{}:std::optional<std::int32_t>{50030}),"same getter HRESULT and only valid value propagate to final Result");check(metadata.starts==i+1&&metadata.finishes==i+1,"no added target reads or missing metadata cleanup");auto line=result_json(r);check(line.find(getter_error?"\"control_type_hresult\":2147500037,\"control_type_value\":null":"\"control_type_hresult\":0,\"control_type_value\":50030")!=line.npos,"serializer retains HRESULT bits and signed type");std::printf("C1_RESULT_SCHEMA3_TYPE_FIXTURE %s",line.c_str());}}
void type_detail_clears(){auto c=config();Fake f(c);Metadata metadata(c);f.metadata=&metadata;metadata.type_fail_at=1;metadata.type_value=50030;metadata.type_hresult=0;auto first=run(c,f);check(first.control_type.value==50030,"seed consumed result");auto second=run(c,f);check(second.code==Code::Consumed&&!second.control_type.hresult&&!second.control_type.value,"new result cannot inherit consumed-run detail");{Fake other(c);Metadata clean(c);other.metadata=&clean;auto r=run(c,other);check(r.code==Code::Complete&&!r.control_type.hresult&&!r.control_type.value,"success carries no diagnostic Type read");}{Fake other(c);Metadata ro(c);ro.readonly=true;other.metadata=&ro;auto r=run(c,other);check(r.target_failure_reason==cap_target::Failure::ReadOnly&&!r.control_type.hresult&&!r.control_type.value,"later unrelated failure carries no Type detail");}{Fake other(c);Metadata clean(c);other.metadata=&clean;other.throw_target_at=3;auto r=run(c,other);check(r.code==Code::Unknown&&r.attach_attempted&&!r.control_type.hresult&&!r.control_type.value,"exception after successful Type reads has no stale detail");}}
}
#if defined(PF_C3A_REVOCATION) && PF_C3A_REVOCATION
namespace {
class Changing:public Fake {
public:
    u64 context_value=1,next_version=2,next_context=1;unsigned armed_calls=0,revoked_calls=0,stops=0,snapshots=0,waits=0;
    bool no_change=false,armed_good=true,revoked_good=true,changed=false,old_invalidations=false,zero_on_wait=false,expire_on_wait=false;
    bool inv_gap=false,inv_duplicate=false,foreign_inv=false,stale_second=false,wrong_second=false,unknown_second=false,empty_second=false;
    bool throw_second=false,throw_stop=false,armed_dirty=false,stop_invalidate=false,stop_zero=false,stop_context=false,unstable_wait=false,unstable_done=false;unsigned flood=0,second_variant=0;
    std::vector<std::string> order;
    explicit Changing(const Config& c):Fake(c){}
    u64 version()override{auto value=version_value;if(unstable_wait&&changed&&!unstable_done){unstable_done=true;version_value=1;}return value;}
    u64 context()override{return context_value;}
    bool armed(const Config&,const Observation&)override{++armed_calls;order.push_back("armed");if(armed_dirty)++version_value;return armed_good;}
    bool revoked(const Config&,u64 reference,u64,u64 observed,u64,u64)override{
        ++revoked_calls;check(reference==1||reference==5,"reference never re-pinned");order.push_back("revoked");check(observed!=reference,"revocation from a real value difference");return revoked_good;
    }
    void push_invalidate(u64 value,u64 ctx=1){auto f=Fake::base(Kind::Invalidate);f.binding=foreign_inv?99:2;f.publication=++sequence+(inv_gap?1:0);if(inv_duplicate)--f.publication;f.version=value;f.context=ctx;f.reason=value?3:4;queue.push_back(f);}
    void wait_until(u64 until)override{
        ++waits;Fake::wait_until(until);
        if(expire_on_wait)clock=100+cfg.duration;
        if(!changed&&!no_change){changed=true;version_value=zero_on_wait?0:next_version;context_value=next_context;
            if(flood){for(unsigned i=0;i<flood;++i)push_invalidate(2+i);}
            else{if(old_invalidations)push_invalidate(2);push_invalidate(version_value,context_value);}}
    }
    bool send(const Frame& f,u64 until)override{
        if(f.kind==Kind::StopLease){++stops;if(throw_stop)throw std::runtime_error("stop failure");if(stop||clock>=until)return false;if(stop_invalidate){version_value=stop_zero?0:version_value+1;if(stop_context)++context_value;push_invalidate(version_value,context_value);}}
        if(f.kind==Kind::Snapshot){++snapshots;if(f.request==2&&throw_second)throw std::runtime_error("second failure");}
        auto ok=Fake::send(f,until);
        if(ok&&f.kind==Kind::Snapshot){auto& value=queue.back();value.context=context_value;
            if(f.request==2){value.state=unknown_second?0:empty_second?2:1;value.reason=unknown_second?15:empty_second?0:1;if(wrong_second)++value.request;
                switch(second_variant){case 1:value.helper[0]^=1;break;case 2:value.build[0]^=1;break;case 3:++value.binding;break;case 4:++value.request;break;case 5:++value.stage;break;case 6:value.subject[0]^=1;break;case 7:++value.context;break;case 8:--value.version;break;case 9:--value.publication;break;case 10:value.remaining_ms=0;break;default:break;}}}
        return ok;
    }
    bool receive(std::vector<std::uint8_t>& bytes,u64 until)override{
        bool second=!queue.empty()&&queue.front().kind==Kind::Result&&queue.front().request==2;
        auto ok=Fake::receive(bytes,until);if(ok&&second&&stale_second)++version_value;return ok;
    }
    bool log(const Config& c,const Observation& o)override{order.push_back(o.kind==7?"invalidate":o.request==1?"baseline":"new");return Fake::log(c,o);}
};
void profile_parameters(){auto c=config();check(valid(c)&&c.requests==2&&c.interval==0&&c.duration==45000,"C3 profile config");for(auto bad:{10000ull,44999ull,45001ull}){auto copy=c;copy.duration=bad;check(!valid(copy),"C3 budget fixed");}c.requests=3;check(!valid(c),"C3 max two");}
void profile_authorization(){auto c=config();auto a=authorization(c);check(authorize(c,a,std::string(64,'d')),"C3 grant");auto pos=a.bytes.find(GrantKind);check(pos!=a.bytes.npos,"C3 kind exists");a.bytes.replace(pos,std::strlen(GrantKind),"native-ime-c1");check(!authorize(c,a,std::string(64,'d')),"snapshot grant cannot authorize C3");}
void transition(){auto c=config();Changing f(c);auto r=run(c,f);check(r.code==Code::Complete&&r.samples==2&&r.lease_stopped&&r.phase=="complete"&&r.transition_observed&&r.old_reference_revoked,"two stable points and stopped");check(r.reference_version==1&&r.observed_version==2&&r.reference_context==1&&r.observed_context==1,"immutable reference and observed change");check(f.armed_calls==1&&f.revoked_calls==1&&f.snapshots==2&&f.stops==1&&f.retires==1&&f.probes==5,"bounded calls");auto a=std::find(f.order.begin(),f.order.end(),"revoked"),b=std::find(f.order.begin(),f.order.end(),"invalidate");check(a<b,"mapping revocation before queued invalidate");}
void queued_old_invalidations(){auto c=config();Changing f(c);f.next_version=3;f.old_invalidations=true;auto r=run(c,f);check(r.code==Code::Complete&&r.reference_version==1&&r.observed_version==3&&f.observations.size()==4,"retain both old invalidations without rearming");check(f.observations[1].kind==7&&f.observations[1].version==2&&f.observations[2].version==3,"all invalidations persisted");}
void no_change_timeout(){auto c=config();Changing f(c);f.no_change=true;auto r=run(c,f);check(r.code==Code::Expired&&r.samples==1&&!r.old_reference_revoked&&!r.transition_observed&&f.snapshots==1&&f.probes==3&&f.retires==1,"bounded no-change wait has no new target queries");}
void zero_and_context_change(){auto c=config();for(bool zero:{true,false}){Changing f(c);f.zero_on_wait=zero;f.next_context=zero?1:2;auto r=run(c,f);check(r.code==Code::Changed&&r.old_reference_revoked&&!r.transition_observed&&f.snapshots==1&&f.stops==1,"zero/structure change withdraws old proof without refresh");}}
void version_reversal(){auto c=config();Changing f(c);f.version_value=5;f.next_version=4;auto r=run(c,f);check(r.code==Code::Changed&&r.reference_version==5&&r.observed_version==4&&!r.transition_observed,"backwards version not fresh");}
void baseline_unknown(){auto c=config();Changing f(c);f.unknown=true;auto r=run(c,f);check(r.code!=Code::Complete&&!r.reference_version&&!r.old_reference_revoked&&f.armed_calls==0&&f.stops==1,"bad initial point never arms");}
void output_failures(){auto c=config();for(unsigned point=0;point<3;++point){Changing f(c);if(point==0)f.output_good=false;if(point==1)f.armed_good=false;if(point==2)f.revoked_good=false;auto r=run(c,f);check(r.code==Code::Output&&!r.transition_observed&&f.stops==1&&f.retires==1,"output failure stops one lease and preserves primary cause");}}
void wrong_new_result(){auto c=config();for(unsigned point=0;point<4;++point){Changing f(c);if(point==0)f.wrong_second=true;if(point==1)f.unknown_second=true;if(point==2)f.stale_second=true;if(point==3)f.empty_second=true;auto r=run(c,f);check(r.code!=Code::Complete&&r.old_reference_revoked&&!r.transition_observed&&f.stops==1&&f.snapshots==2,"bad new result cannot renew old proof or retry");}}
void invalidation_protocol(){auto c=config();for(unsigned point=0;point<3;++point){Changing f(c);f.inv_gap=point==0;f.inv_duplicate=point==1;f.foreign_inv=point==2;auto r=run(c,f);check(r.code==Code::Protocol&&r.old_reference_revoked&&!r.transition_observed&&f.retires==1,"stream scope/sequence violations reject");}}
void frame_budget(){auto c=config();Changing f(c);f.next_version=100;f.flood=65;auto r=run(c,f);check(r.code==Code::Protocol&&!r.transition_observed&&f.receives<=64&&f.stops==1,"finite frame budget and one stop attempt");}
void stop_unconfirmed(){auto c=config();Changing f(c);f.stop_ack=false;auto r=run(c,f);check(r.code==Code::Retirement&&r.transition_observed&&!r.lease_stopped&&r.phase=="stopping"&&f.stops==1,"observed transition does not hide missing stop");}
void exceptions_and_primary(){auto c=config();{Changing f(c);f.throw_second=true;auto r=run(c,f);check(r.code==Code::Unknown&&r.reference_version==1&&r.old_reference_revoked&&r.lease_stopped&&f.stops==1&&f.retires==1,"exception retains reference and finishes lease");}{Changing f(c);f.unknown_second=true;f.throw_stop=true;auto r=run(c,f);check(r.code==Code::Unknown&&!r.lease_stopped&&f.stops==1&&f.retires==1,"stop exception cannot mask first failure");}}
void late_change(){auto c=config();Changing f(c);f.expire_on_wait=true;auto r=run(c,f);check(r.code==Code::Expired&&!r.old_reference_revoked&&f.snapshots==1,"change seen only after deadline cannot qualify");}
void queued_before_stop(){auto c=config();Changing f(c);f.stop_invalidate=true;auto r=run(c,f);check(r.code==Code::Changed&&r.phase=="stopping"&&r.transition_observed&&r.lease_stopped&&f.stops==1&&f.observations.back().kind==7,"late invalidation rejects completion but drains stop acknowledgment");}
void stop_terminal_invalidations(){auto c=config();for(unsigned point=0;point<3;++point){Changing f(c);f.stop_invalidate=true;f.stop_zero=point==0;f.stop_context=point==1;f.unknown_second=point==2;auto r=run(c,f);check(r.code==(point==2?Code::Unknown:Code::Changed)&&r.lease_stopped&&r.old_reference_revoked&&f.stops==1&&f.retires==1,"late zero/context withdraws completion without masking earlier error");}}
void armed_race(){auto c=config();Changing f(c);f.armed_dirty=true;auto r=run(c,f);check(r.code==Code::Complete&&r.reference_version==1&&r.observed_version==2&&f.waits==0&&f.revoked_calls==1,"change during armed output is observed without waiting for a frame");}
void c3_metadata_consumption(){auto c=config();{Changing f(c);Metadata m(c);f.metadata=&m;auto r=run(c,f);check(r.code==Code::Complete&&m.starts==5&&m.finishes==5,"actual policy has five bounded fake metadata calls");}{Changing f(c);Metadata m(c);m.reject_focus_at=5;f.metadata=&m;auto r=run(c,f);check(r.code==Code::Target&&r.target_failure_stage==TargetStage::PostSnapshot&&!r.transition_observed&&r.samples==1&&r.old_reference_revoked&&r.lease_stopped&&m.starts==5&&m.finishes==5,"second post-target failure cannot accept transition");}}
void bind_and_cancel(){auto c=config();{Changing f(c);f.bad_bound=true;auto r=run(c,f);check(r.code==Code::Protocol&&f.stops==1&&f.retires==1&&f.snapshots==0,"bad Bound still stops attempted binding once");}{Changing f(c);f.cancel_receive_at=4;auto r=run(c,f);check(r.code==Code::Cancelled&&!r.transition_observed&&r.old_reference_revoked&&f.stops==1&&f.retires==1,"cancelled second read never qualifies");}}
void new_result_scope_matrix(){auto c=config();for(unsigned variant=1;variant<=10;++variant){Changing f(c);f.second_variant=variant;auto r=run(c,f);check(r.code!=Code::Complete&&!r.transition_observed&&r.old_reference_revoked&&r.samples==(variant==10?2u:1u)&&r.lease_stopped&&f.snapshots==2&&f.stops==1&&f.retires==1,"new Result scope/request/stage/subject/version/sequence/deadline mismatch rejects without retry");}}
void second_target_dirty(){auto c=config();Changing f(c);f.target_dirty_at=5;auto r=run(c,f);check(r.code==Code::Changed&&!r.transition_observed&&r.samples==1&&r.reference_version==1&&r.old_reference_revoked&&f.probes==5&&f.stops==1,"post-target shared change rejects new proof without rearming old reference");}
void unstable_shared_read(){auto c=config();Changing f(c);f.unstable_wait=true;auto r=run(c,f);check(r.code==Code::Changed&&r.reference_version==1&&r.observed_version==2&&r.old_reference_revoked&&!r.transition_observed&&f.revoked_calls==1&&f.snapshots==1&&f.stops==1,"unstable comparison retains the value that actually differed and cannot restore old proof");}
void metadata_contract(){auto c=config();Changing f(c);auto r=run(c,f);auto text=result_json(r);check(std::count(text.begin(),text.end(),':')==20&&text.find("\"schema\":4")!=text.npos&&text.find("\"profile\":\"revoke_on_compose\"")!=text.npos,"exact twenty-field schema4");auto armed=armed_json(c,{1,1,1,1,10,6,2,0});auto revoked=revocation_json(c,1,1,3,1,20);check(std::count(armed.begin(),armed.end(),':')==9&&std::count(revoked.begin(),revoked.end(),':')==10,"exact metadata row fields");for(auto line:{text,armed,revoked})check(line.find(c.authorization_sha)==line.npos&&line.find("nonce")==line.npos&&line.find("payload")==line.npos&&line.find("\"product_permission\":false")!=line.npos,"metadata cannot grant or contain secret bytes");std::printf("C3A_RESULT_FIXTURE %s",text.c_str());std::printf("C3A_ARMED_FIXTURE %s",armed.c_str());std::printf("C3A_REVOKED_FIXTURE %s",revoked.c_str());}
}
int main(){
    struct Test{const char* name;void(*run)();};Test tests[]={{"profile_parameters",profile_parameters},{"profile_authorization",profile_authorization},{"transition",transition},{"queued_old_invalidations",queued_old_invalidations},{"no_change_timeout",no_change_timeout},{"zero_and_context_change",zero_and_context_change},{"version_reversal",version_reversal},{"baseline_unknown",baseline_unknown},{"output_failures",output_failures},{"wrong_new_result",wrong_new_result},{"invalidation_protocol",invalidation_protocol},{"frame_budget",frame_budget},{"stop_unconfirmed",stop_unconfirmed},{"exceptions_and_primary",exceptions_and_primary},{"late_change",late_change},{"queued_before_stop",queued_before_stop},{"stop_terminal_invalidations",stop_terminal_invalidations},{"armed_race",armed_race},{"c3_metadata_consumption",c3_metadata_consumption},{"bind_and_cancel",bind_and_cancel},{"new_result_scope_matrix",new_result_scope_matrix},{"second_target_dirty",second_target_dirty},{"unstable_shared_read",unstable_shared_read},{"metadata_contract",metadata_contract}};
    unsigned failed=0;for(auto test:tests){try{test.run();std::printf("PASS %s\n",test.name);}catch(const std::exception& e){++failed;std::printf("FAIL %s: %s\n",test.name,e.what());}}
    std::printf("C3A_TEST_RESULT passed=%u failed=%u live_adapters_compiled=0\n",unsigned(std::size(tests))-failed,failed);return failed?1:0;
}
#else
int main(){
    struct Test{const char* name;void(*run)();};Test tests[]={{"valid_arguments",valid_arguments},{"invalid_arguments",invalid_arguments},{"grant_scope",grant_scope},{"actual_engine",actual_engine},{"refusal_before_attach",refusal_before_attach},{"once_only",once_only},{"unmatched_result_is_not_logged",unmatched_result_is_not_logged},{"target_change_is_not_logged_as_candidate",target_change_is_not_logged_as_candidate},{"cancellation_during_receive",cancellation_during_receive},{"original_deadline",original_deadline},{"bounded_parameters",bounded_parameters},{"grant_mutations",grant_mutations},{"pinned_artifacts",pinned_artifacts},{"peer_identity",peer_identity},{"sequence_and_old_scope",sequence_and_old_scope},{"unknown_and_stale",unknown_and_stale},{"partial_failure",partial_failure},{"cancel_and_overflow",cancel_and_overflow},{"log_whitelist",log_whitelist},{"field_order_and_crlf",field_order_and_crlf},{"unconfirmed_stop_is_not_complete",unconfirmed_stop_is_not_complete},{"target_recheck_dirty_revokes_before_log",target_recheck_dirty_revokes_before_log}};
    Test extra[]={{"refusal_stages",refusal_stages},{"attempted_attach_outcomes",attempted_attach_outcomes},{"exception_trace",exception_trace},{"result_contract",result_contract},{"actual_metadata_consumption",actual_metadata_consumption},{"type_detail_stages",type_detail_stages},{"type_detail_clears",type_detail_clears}};
    unsigned failed=0;for(const auto& group:{std::pair<Test*,unsigned>{tests,unsigned(std::size(tests))},{extra,unsigned(std::size(extra))}})for(unsigned i=0;i<group.second;++i){auto t=group.first[i];try{t.run();std::printf("PASS %s\n",t.name);}catch(const std::exception& e){++failed;std::printf("FAIL %s: %s\n",t.name,e.what());}}
    std::printf("C1_TEST_RESULT passed=%u failed=%u live_adapters_compiled=0\n",unsigned(std::size(tests)+std::size(extra))-failed,failed);return failed?1:0;
}

#endif
