// Private metadata tool. This entry never constructs a product IME Source.
#include "../src/platform/native_ime_runtime.h"
#include "capability_target.h"
#include <algorithm>
#include <cstdio>
#include <cstring>
#include <map>
#include <set>
#include <string>
#include <vector>
#ifndef PF_C1_DLL_PATH
#error Build with build-probe.ps1 and its pinned helper manifest.
#endif

#ifndef PF_C3A_REVOCATION
#define PF_C3A_REVOCATION 0
#endif
namespace c1 {
using pf_ime::Frame;using pf_ime::Kind;using pf_ime::Id;
using u64=std::uint64_t;using u32=std::uint32_t;
constexpr bool RevokeProfile=PF_C3A_REVOCATION!=0;
constexpr const char* GrantKind=RevokeProfile?"native-ime-c3a-revocation":"native-ime-c1";
constexpr const wchar_t* TaskRoot=L"D:\\Develop\\Misc Workspace\\archive\\pinfeather-native-ime-capability-c1";
struct Config {
    std::wstring dll,manifest,authorization,output;
    std::string trial,authorization_sha;
    u64 window=0,focus=0,process_created=0,thread_created=0,duration=0,interval=0;
    u32 pid=0,tid=0,requests=0;
};
struct File {std::string bytes,sha;};
enum class Code:unsigned {Complete,Arguments,Authorization,Consumed,Manifest,Dll,Target,Expired,Cancelled,Attach,Protocol,Changed,Unknown,Output,Retirement};
enum class TargetStage {None,PreAttach,PreSnapshot,PostSnapshot};
struct Result {Code code=Code::Unknown;unsigned samples=0;bool lease_stopped=false;TargetStage target_failure_stage=TargetStage::None;cap_target::Failure target_failure_reason=cap_target::Failure::None;bool attach_attempted=false;cap_target::ControlTypeFailure control_type;
    std::string phase="pre_attach";std::optional<u64> reference_version,reference_context,observed_version,observed_context;
    bool old_reference_revoked=false,transition_observed=false;
};
const char* stage_name(TargetStage stage){switch(stage){case TargetStage::None:return "none";case TargetStage::PreAttach:return "pre_attach";case TargetStage::PreSnapshot:return "pre_snapshot";case TargetStage::PostSnapshot:return "post_snapshot";default:return "unknown";}}
std::string result_json(const Result& r){
    auto optional=[](const std::optional<u64>& value){return value?std::to_string(*value):"null";};
    std::string result="{\"schema\":"+std::to_string(RevokeProfile?4:3)+",\"kind\":\"capability_result\",\"code\":"+std::to_string(unsigned(r.code))+",\"samples\":"+std::to_string(r.samples)+",\"lease_stop_acknowledged\":"+(r.lease_stopped?"true":"false")+",\"service_retirement\":\"unconfirmed\",\"profile\":\""+(RevokeProfile?"revoke_on_compose":"operator_declared")+"\",\"product_permission\":false,\"target_failure_stage\":\""+stage_name(r.target_failure_stage)+"\",\"target_failure_reason\":\""+cap_target::reason_name(r.target_failure_reason)+"\",\"attach_attempted\":"+(r.attach_attempted?"true":"false")+",\"control_type_hresult\":"+(r.control_type.hresult?std::to_string(*r.control_type.hresult):"null")+",\"control_type_value\":"+(r.control_type.value?std::to_string(*r.control_type.value):"null");
    if(RevokeProfile)result+=",\"phase\":\""+r.phase+"\",\"reference_version\":"+optional(r.reference_version)+",\"reference_context\":"+optional(r.reference_context)+",\"observed_version\":"+optional(r.observed_version)+",\"observed_context\":"+optional(r.observed_context)+",\"old_reference_revoked\":"+(r.old_reference_revoked?"true":"false")+",\"transition_observed\":"+(r.transition_observed?"true":"false");
    return result+"}\n";
}
struct Route {Id helper{},build{};std::array<std::uint8_t,104> identity{};};
struct Observation {u64 publication=0,request=0,version=0,context=0,elapsed=0;u32 kind=0,state=0,reason=0;};
class Ops {
public:
    virtual u64 now()=0;virtual bool cancelled()=0;virtual void wait_until(u64)=0;
    virtual bool read(const std::wstring&,unsigned,File&)=0;
    virtual std::string self_sha()=0;
    virtual bool consume(const Config&,const std::string&)=0;
    virtual bool target(const Config&)=0;
    virtual cap_target::FailureDetail target_failure()const noexcept=0;
    virtual bool attach(const Config&,u64,Route&)=0;
    virtual bool send(const Frame&,u64)=0;virtual bool receive(std::vector<std::uint8_t>&,u64)=0;
    virtual u64 version()=0;virtual bool log(const Config&,const Observation&)=0;
    virtual u64 context(){return 0;}
    virtual bool armed(const Config&,const Observation&){return false;}
    virtual bool revoked(const Config&,u64,u64,u64,u64,u64){return false;}
    virtual void retire()=0;virtual ~Ops()=default;
};
std::string ascii(const std::wstring& s){std::string out;for(auto ch:s){if(ch<32||ch>126)return {};out+=char(ch);}return out;}
bool hex(const std::string& s,unsigned n){return s.size()==n&&s.find_first_not_of("0123456789abcdef")==s.npos;}
bool nonzero(const std::string& s){return s.find_first_not_of('0')!=s.npos;}
bool number(const std::string& s,u64& out){
    if(s.empty()||s.size()>20)return false;out=0;
    for(auto ch:s){if(ch<'0'||ch>'9'||out>(UINT64_MAX-unsigned(ch-'0'))/10)return false;out=out*10+unsigned(ch-'0');}return true;
}
std::wstring widen(const std::string& s){return {s.begin(),s.end()};}
bool absolute(const std::wstring& s){
    if(s.size()<4||s.size()>32760||!((s[0]>=L'A'&&s[0]<=L'Z')||(s[0]>=L'a'&&s[0]<=L'z'))||s[1]!=L':'||s[2]!=L'\\')return false;
    for(unsigned i=3;i<s.size();++i)if(s[i]<32||std::wstring(L"/:\"<>|?*").find(s[i])!=s.npos)return false;
    for(unsigned p=3;p<s.size();){auto end=s.find(L'\\',p);if(end==s.npos)end=s.size();auto part=s.substr(p,end-p);if(part.empty()||part.back()==L'.'||part.back()==L' ')return false;p=unsigned(end)+1;}
    return s.back()!=L'\\';
}
bool equal_path(const std::wstring& a,const std::wstring& b){return absolute(a)&&absolute(b)&&_wcsicmp(a.c_str(),b.c_str())==0;}
bool valid(const Config& c){
    if(!hex(c.trial,32)||!nonzero(c.trial)||!hex(c.authorization_sha,64)||!nonzero(c.authorization_sha)||!c.pid||!c.tid||!c.window||!c.focus||!c.process_created||!c.thread_created||!c.duration||c.duration>90000||!c.requests||c.requests>24||c.interval>90000)return false;
    if(RevokeProfile){if(c.requests!=2||c.interval!=0||c.duration!=45000)return false;}
    else if(c.requests>1&&(c.interval<1000||c.interval*(c.requests-1)>=c.duration))return false;
    auto suffix=widen(c.trial);
    return equal_path(c.dll,PF_C1_DLL_PATH)&&equal_path(c.manifest,PF_C1_MANIFEST_PATH)&&
        equal_path(c.authorization,std::wstring(TaskRoot)+L"\\authorizations\\"+suffix+L".auth")&&equal_path(c.output,std::wstring(TaskRoot)+L"\\trials\\"+suffix);
}
bool parse(const std::vector<std::wstring>& args,Config& out){
    static const std::set<std::wstring> keys={L"--dll",L"--manifest",L"--authorization",L"--output",L"--trial",L"--authorization-sha256",L"--pid",L"--tid",L"--process-created",L"--thread-created",L"--window",L"--focus",L"--duration-ms",L"--requests",L"--interval-ms"};
    if(args.size()!=keys.size()*2)return false;std::map<std::wstring,std::wstring> values;
    for(unsigned i=0;i<args.size();i+=2)if(!keys.count(args[i])||!values.emplace(args[i],args[i+1]).second)return false;
    Config c;c.dll=values[L"--dll"];c.manifest=values[L"--manifest"];c.authorization=values[L"--authorization"];c.output=values[L"--output"];c.trial=ascii(values[L"--trial"]);c.authorization_sha=ascii(values[L"--authorization-sha256"]);
    for(auto pair:std::vector<std::pair<const wchar_t*,u64*>>{{L"--window",&c.window},{L"--focus",&c.focus},{L"--process-created",&c.process_created},{L"--thread-created",&c.thread_created},{L"--duration-ms",&c.duration},{L"--interval-ms",&c.interval}})if(!number(ascii(values[pair.first]),*pair.second))return false;
    for(auto pair:std::vector<std::pair<const wchar_t*,u32*>>{{L"--pid",&c.pid},{L"--tid",&c.tid},{L"--requests",&c.requests}}){u64 n=0;if(!number(ascii(values[pair.first]),n)||n>UINT32_MAX)return false;*pair.second=u32(n);}
    if(!valid(c))return false;out=std::move(c);return true;
}
bool version_label(const std::string& s){
    if(s.empty()||s.size()>32||s.front()=='.'||s.back()=='.'||std::count(s.begin(),s.end(),'.')!=3)return false;
    unsigned digits=0;for(auto ch:s){if(ch=='.'){if(!digits)return false;digits=0;}else if(ch<'0'||ch>'9'||++digits>8)return false;}return true;
}
std::string field_value(const std::string& bytes,const std::string& key){
    for(unsigned pos=0;pos<bytes.size();){auto end=bytes.find('\n',pos);if(end==bytes.npos)return {};auto line=bytes.substr(pos,end-pos);pos=unsigned(end)+1;
        if(!line.empty()&&line.back()=='\r')line.pop_back();if(line.rfind(key+"=",0)==0)return line.substr(key.size()+1);}
    return {};
}
bool authorize(const Config& c,const File& file,const std::string& own){
    if(!valid(c)||file.sha!=c.authorization_sha||file.bytes.empty()||file.bytes.size()>8192||!hex(own,64)||file.bytes.back()!='\n')return false;
    std::map<std::string,std::string> fields;unsigned pos=0;
    while(pos<file.bytes.size()){
        auto end=file.bytes.find('\n',pos);auto line=file.bytes.substr(pos,end-pos);pos=unsigned(end)+1;if(!line.empty()&&line.back()=='\r')line.pop_back();
        for(unsigned char ch:line)if(ch<32||ch>126)return false;
        auto sep=line.find('=');if(sep==line.npos||sep==0||sep+1==line.size()||!fields.emplace(line.substr(0,sep),line.substr(sep+1)).second)return false;
    }
    const std::map<std::string,std::string> fixed={{"kind",GrantKind},{"schema","1"},{"trial",c.trial},{"probe_sha256",own},{"dll_sha256",PF_C1_DLL_SHA},{"build_id",PF_C1_BUILD_ID},{"ime_profile","microsoft-pinyin-declared"},{"retain_until_target_exit","yes"},{"metadata_only","yes"},{"no_product_permission","yes"}};
    if(fields.size()!=fixed.size()+10)return false;
    for(auto pair:fixed)if(fields[pair.first]!=pair.second)return false;
    for(auto pair:std::vector<std::pair<std::string,u64>>{{"pid",c.pid},{"tid",c.tid},{"process_created",c.process_created},{"thread_created",c.thread_created},{"window",c.window},{"focus",c.focus},{"duration_ms",c.duration},{"requests",c.requests},{"interval_ms",c.interval}}){u64 n=0;if(!number(fields[pair.first],n)||n!=pair.second)return false;}
    return version_label(fields["edge_version"]);
}
bool decode_id(const std::string& s,Id& out){if(!hex(s,32))return false;auto digit=[](char c){return c<='9'?c-'0':c-'a'+10;};for(unsigned i=0;i<16;++i)out[i]=std::uint8_t(digit(s[i*2])*16+digit(s[i*2+1]));return true;}
u64 little(const std::uint8_t* p,unsigned size){u64 n=0;for(unsigned i=0;i<size;++i)n|=u64(p[i])<<(8*i);return n;}
Frame base(const Route& route,Kind kind,u64 binding=0){Frame f;f.kind=kind;f.helper=route.helper;f.build=route.build;f.binding=binding;return f;}
bool receive(Ops& ops,Frame& frame,u64 deadline){std::vector<std::uint8_t> bytes;return ops.now()<deadline&&!ops.cancelled()&&ops.receive(bytes,deadline)&&!ops.cancelled()&&ops.now()<deadline&&pf_ime::decode_frame(bytes.data(),unsigned(bytes.size()),frame);}
Code input_failure(Ops& ops,u64 deadline){return ops.cancelled()?Code::Cancelled:ops.now()>=deadline?Code::Expired:Code::Protocol;}
bool same(const Frame& f,const Route& r,u64 binding){return f.helper==r.helper&&f.build==r.build&&f.binding==binding;}
std::string observation_json(const Config& c,const Observation& o){
    return "{\"schema\":1,\"kind\":\"capability_observation\",\"trial\":\""+c.trial+"\",\"target\":\"A\",\"publication\":"+std::to_string(o.publication)+",\"request\":"+std::to_string(o.request)+",\"version\":"+std::to_string(o.version)+",\"context\":"+std::to_string(o.context)+",\"elapsed_ms\":"+std::to_string(o.elapsed)+",\"frame_kind\":"+std::to_string(o.kind)+",\"state\":"+std::to_string(o.state)+",\"reason\":"+std::to_string(o.reason)+",\"product_permission\":false}\n";
}
std::string armed_json(const Config& c,const Observation& o){return "{\"schema\":1,\"kind\":\"capability_armed\",\"trial\":\""+c.trial+"\",\"target\":\"A\",\"request\":1,\"version\":"+std::to_string(o.version)+",\"context\":"+std::to_string(o.context)+",\"elapsed_ms\":"+std::to_string(o.elapsed)+",\"product_permission\":false}\n";}
std::string revocation_json(const Config& c,u64 reference,u64 reference_context,u64 observed,u64 observed_context,u64 elapsed){return "{\"schema\":1,\"kind\":\"capability_revocation\",\"trial\":\""+c.trial+"\",\"target\":\"A\",\"reference_version\":"+std::to_string(reference)+",\"reference_context\":"+std::to_string(reference_context)+",\"observed_version\":"+std::to_string(observed)+",\"observed_context\":"+std::to_string(observed_context)+",\"elapsed_ms\":"+std::to_string(elapsed)+",\"product_permission\":false}\n";}
struct RunTrace {TargetStage failure_stage=TargetStage::None;cap_target::FailureDetail failure;bool attach_attempted=false;};
Result run_c3_bound(const Config& c,Ops& ops,RunTrace& trace,const Route& route,u64 start,u64 end){
    Result r;r.phase="baseline";bool bind_attempted=false;u64 sequence=0,stream_context=0,stream_version=0;unsigned frames=1;
    auto deadline=[&](){auto now=ops.now();return now>=end?end:now+std::min<u64>(3000,end-now);};
    auto stopped=[&](){auto now=ops.now();return ops.cancelled()||now<start||now>=end;};
    auto failure=[&](){return ops.cancelled()?Code::Cancelled:ops.now()<start||ops.now()>=end?Code::Expired:Code::Protocol;};
    auto take=[&](Frame& f,u64 until){if(frames>=64)return false;++frames;return receive(ops,f,until)&&same(f,route,2);};
    auto invalidation=[&](const Frame& f)->Code{
        if(f.kind!=Kind::Invalidate||sequence==UINT64_MAX||f.publication!=sequence+1||f.context<stream_context||f.version&&f.version<=stream_version)return Code::Protocol;
        sequence=f.publication;stream_context=f.context;stream_version=f.version;
        if(!ops.log(c,{f.publication,0,f.version,f.context,ops.now()-start,u32(f.kind),0,f.reason}))return Code::Output;
        return Code::Complete;
    };
    auto observe=[&](u64 version,u64 context)->Code{
        if(!r.old_reference_revoked){
            r.old_reference_revoked=true;r.observed_version=version;r.observed_context=context;
            if(!ops.revoked(c,*r.reference_version,*r.reference_context,version,context,ops.now()-start))return Code::Output;
        }
        return Code::Complete;
    };
    auto snapshot=[&](u64 request_id,u64 expected_context,u32 expected_state)->Code{
        if(stopped())return failure();
        if(!ops.target(c)){trace.failure_stage=TargetStage::PreSnapshot;trace.failure=ops.target_failure();return Code::Target;}
        if(stopped())return failure();
        const auto pinned=ops.version();const auto context=ops.context();
        if(!pinned||context!=expected_context||ops.version()!=pinned)return Code::Changed;
        if(request_id==2&&pinned<*r.observed_version)return Code::Changed;
        auto request=base(route,Kind::Snapshot,2);request.request=request_id;request.stage=1;request.subject=route.helper;
        for(unsigned i=0;i<8;++i)request.subject[15-i]=std::uint8_t(request_id>>(i*8));
        auto until=deadline();auto now=ops.now();if(now>=until)return failure();request.remaining_ms=u32(until-now);
        if(!ops.send(request,until))return failure();
        for(;;){
            Frame f;if(!take(f,until))return failure();
            if(f.kind==Kind::Invalidate){
                auto code=invalidation(f);if(code!=Code::Complete)return code;
                if(!f.version||f.context!=expected_context||f.version>pinned||request_id==1&&f.version!=pinned)return Code::Changed;
                continue;
            }
            if(f.kind!=Kind::Result||sequence==UINT64_MAX||f.publication!=sequence+1||f.context<stream_context||f.version<stream_version||
               f.request!=request_id||f.stage!=request.stage||f.subject!=request.subject)return Code::Protocol;
            sequence=f.publication;stream_context=f.context;stream_version=f.version;
            if(f.version!=pinned||f.version!=ops.version()||f.context!=context||ops.context()!=context)return Code::Changed;
            if(!ops.target(c)){trace.failure_stage=TargetStage::PostSnapshot;trace.failure=ops.target_failure();return Code::Target;}
            if(stopped())return failure();
            if(ops.version()!=pinned||ops.context()!=context||ops.version()!=pinned)return Code::Changed;
            if(!ops.log(c,{f.publication,f.request,f.version,f.context,ops.now()-start,u32(f.kind),f.state,f.reason}))return Code::Output;
            ++r.samples;
            if(f.state!=expected_state||f.reason!=(expected_state==2?0:1)||!f.remaining_ms)return Code::Unknown;
            if(request_id==1){r.reference_version=pinned;r.reference_context=context;}
            return Code::Complete;
        }
    };
    auto work=[&]()->Code{
        auto until=deadline();if(stopped())return failure();
        auto bind=base(route,Kind::Bind,2);bind_attempted=true;Frame f;
        if(!ops.send(bind,until)||!take(f,until)||f.kind!=Kind::Bound||f.version!=ops.version()||f.context!=ops.context())return failure();
        stream_context=f.context;stream_version=f.version;
        auto code=snapshot(1,f.context,2);if(code!=Code::Complete)return code;
        r.phase="armed";
        auto version=ops.version();auto context=ops.context();auto after=ops.version();
        if(version!=*r.reference_version||after!=version||context!=*r.reference_context){auto fact=observe(version!=*r.reference_version?version:after,context);return fact==Code::Complete?Code::Changed:fact;}
        if(stopped())return failure();
        if(!ops.armed(c,{sequence,1,version,context,ops.now()-start,6,2,0}))return Code::Output;
        r.phase="wait_change";
        for(;;){
            if(stopped())return failure();
            version=ops.version();context=ops.context();after=ops.version();
            if(version!=*r.reference_version||after!=version||context!=*r.reference_context){
                code=observe(version!=*r.reference_version?version:after,context);if(code!=Code::Complete)return code;
                if(!version||version<*r.reference_version||after!=version||context!=*r.reference_context)return Code::Changed;
                break;
            }
            auto now=ops.now();if(now<start||now>=end)return Code::Expired;ops.wait_until(now+std::min<u64>(25,end-now));
        }
        r.phase="new_snapshot";code=snapshot(2,*r.reference_context,1);
        if(code==Code::Complete)r.transition_observed=true;
        return code;
    };
    try{r.code=work();}catch(...){r.code=Code::Unknown;}
    if(bind_attempted){
        try{
            auto until=deadline();auto stop=base(route,Kind::StopLease,2);
            if(ops.now()<until&&ops.send(stop,until))for(;;){
                Frame f;if(!take(f,until))break;
                if(f.kind==Kind::Invalidate){
                    auto code=invalidation(f);
                    if(r.code==Code::Complete){r.code=code==Code::Complete?Code::Changed:code;r.phase="stopping";}
                    if(code!=Code::Complete)break;
                    continue;
                }
                if(f.kind==Kind::LeaseStopped&&f.reason==0&&f.size==8&&little(f.payload.data(),4)==3)r.lease_stopped=true;
                break;
            }
        }catch(...){r.lease_stopped=false;}
        if(!r.lease_stopped&&r.code==Code::Complete){r.code=Code::Retirement;r.phase="stopping";}
    }
    if(r.code==Code::Complete&&r.transition_observed&&r.lease_stopped)r.phase="complete";
    return r;
}
Result run_core(const Config& c,Ops& ops,RunTrace& trace){
    if(!valid(c))return {Code::Arguments};auto start=ops.now();if(start>UINT64_MAX-c.duration)return {Code::Expired};auto end=start+c.duration;
    auto stopped=[&](){auto now=ops.now();return ops.cancelled()||now<start||now>=end;};
    if(stopped())return {ops.cancelled()?Code::Cancelled:Code::Expired};
    File auth;if(!ops.read(c.authorization,8192,auth)||!authorize(c,auth,ops.self_sha()))return {Code::Authorization};
    if(stopped())return {ops.cancelled()?Code::Cancelled:Code::Expired};
    if(!ops.consume(c,c.authorization_sha))return {Code::Consumed};
    if(stopped())return {ops.cancelled()?Code::Cancelled:Code::Expired};
    File input;if(!ops.read(c.manifest,65536,input)||input.sha!=PF_C1_MANIFEST_SHA)return {Code::Manifest};
    if(!ops.read(c.dll,16*1024*1024,input)||input.sha!=PF_C1_DLL_SHA)return {Code::Dll};
    if(stopped())return {ops.cancelled()?Code::Cancelled:Code::Expired};
    if(!ops.target(c)){trace.failure_stage=TargetStage::PreAttach;trace.failure=ops.target_failure();return {Code::Target};}if(stopped())return {Code::Expired};
    struct Retire{Ops& ops;~Retire(){ops.retire();}} retire{ops};Route route;
    auto attach_now=ops.now();if(attach_now>=end)return {Code::Expired};
    trace.attach_attempted=true;
    if(!ops.attach(c,attach_now+std::min<u64>(2000,end-attach_now),route))return {Code::Attach};
    Id expected{};decode_id(PF_C1_BUILD_ID,expected);
    if(route.build!=expected||std::all_of(route.helper.begin(),route.helper.end(),[](auto b){return b==0;})||little(route.identity.data()+4,4)!=c.pid||little(route.identity.data()+8,4)!=c.tid||little(route.identity.data()+24,8)!=c.process_created||little(route.identity.data()+32,8)!=c.thread_created)return {Code::Protocol};
    auto deadline=[&](){auto now=ops.now();return now>=end?end:now+std::min<u64>(3000,end-now);};
    auto hello=base(route,Kind::Hello);hello.size=104;std::memcpy(hello.payload.data(),route.identity.data(),104);Frame f;
    auto until=deadline();if(stopped()||!ops.send(hello,until)||!receive(ops,f,until)||!same(f,route,0)||f.kind!=Kind::HelloAck||f.size!=104||std::memcmp(f.payload.data(),route.identity.data(),104))return {input_failure(ops,until)};
    if(RevokeProfile)return run_c3_bound(c,ops,trace,route,start,end);
    auto bind=base(route,Kind::Bind,2);until=deadline();if(stopped()||!ops.send(bind,until)||!receive(ops,f,until)||!same(f,route,2)||f.kind!=Kind::Bound||f.version!=ops.version())return {input_failure(ops,until)};
    u64 sequence=0,context=f.context;Result result{Code::Complete};
    for(unsigned index=0;index<c.requests;++index){
        if(index){auto current=ops.now();if(current>=end)return {Code::Expired,result.samples};ops.wait_until(current+std::min<u64>(c.interval,end-current));}
        if(stopped())return {ops.cancelled()?Code::Cancelled:Code::Expired,result.samples};
        if(!ops.target(c)){trace.failure_stage=TargetStage::PreSnapshot;trace.failure=ops.target_failure();return {Code::Target,result.samples};}if(stopped())return {Code::Expired,result.samples};
        const auto pinned=ops.version();if(!pinned)return {Code::Changed,result.samples};
        auto request=base(route,Kind::Snapshot,2);request.request=index+1;request.stage=1;request.subject=route.helper;
        for(unsigned i=0;i<8;++i)request.subject[15-i]=std::uint8_t(request.request>>(i*8));
        until=deadline();auto request_now=ops.now();if(request_now>=until)return {Code::Expired,result.samples};request.remaining_ms=u32(until-request_now);if(!ops.send(request,until))return {input_failure(ops,until),result.samples};
        for(;;){
            if(!receive(ops,f,until))return {input_failure(ops,until),result.samples};
            if(!same(f,route,2))continue;
            if((f.kind!=Kind::Result&&f.kind!=Kind::Invalidate)||sequence==UINT64_MAX||f.publication!=sequence+1||f.context<context)return {Code::Protocol,result.samples};
            sequence=f.publication;context=f.context;
            if(f.kind==Kind::Invalidate){
                if(!ops.log(c,{f.publication,0,f.version,f.context,ops.now()-start,u32(f.kind),0,f.reason}))return {Code::Output,result.samples};
                if(f.version!=pinned||f.version!=ops.version())return {Code::Changed,result.samples};continue;
            }
            if(f.request!=request.request||f.stage!=request.stage||f.subject!=request.subject)return {Code::Protocol,result.samples};
            if(f.version!=pinned||f.version!=ops.version())return {Code::Changed,result.samples};
            if(!ops.target(c)){trace.failure_stage=TargetStage::PostSnapshot;trace.failure=ops.target_failure();return {Code::Target,result.samples};}if(stopped())return {ops.cancelled()?Code::Cancelled:Code::Expired,result.samples};
            if(ops.version()!=pinned)return {Code::Changed,result.samples};
            if(!ops.log(c,{f.publication,f.request,f.version,f.context,ops.now()-start,u32(f.kind),f.state,f.reason}))return {Code::Output,result.samples};
            if(f.state==0)return {Code::Unknown,result.samples};++result.samples;break;
        }
    }
    auto stop=base(route,Kind::StopLease,2);until=deadline();
    if(!stopped()&&ops.send(stop,until)&&receive(ops,f,until)&&same(f,route,2)&&f.kind==Kind::LeaseStopped&&f.reason==0&&f.size==8&&little(f.payload.data(),4)==3)result.lease_stopped=true;
    if(!result.lease_stopped){auto cause=input_failure(ops,until);result.code=cause==Code::Protocol?Code::Retirement:cause;}
    return result;
}
Result run(const Config& c,Ops& ops){
    RunTrace trace;Result result;
    try{result=run_core(c,ops,trace);}catch(...){result={Code::Unknown};}
    if(RevokeProfile&&trace.attach_attempted&&result.phase=="pre_attach")result.phase="baseline";
    result.target_failure_stage=trace.failure_stage;result.target_failure_reason=trace.failure.reason;result.attach_attempted=trace.attach_attempted;
    if(result.code==Code::Target&&result.target_failure_reason==cap_target::Failure::Type)result.control_type=trace.failure.control_type;
    return result;
}
}

#ifndef PF_CAPABILITY_TESTS
#include <bcrypt.h>
#include <utility>
namespace c1 {
namespace {
struct Handle {
    HANDLE value=INVALID_HANDLE_VALUE;
    ~Handle(){if(value&&value!=INVALID_HANDLE_VALUE)CloseHandle(value);}
    bool good()const{return value&&value!=INVALID_HANDLE_VALUE;}
};
bool safe_existing_path(const std::wstring& path,bool directory){
    if(!absolute(path))return false;
    for(unsigned pos=3;pos<=path.size();){
        auto end=path.find(L'\\',pos);if(end==path.npos)end=path.size();
        auto attributes=GetFileAttributesW(path.substr(0,end).c_str());
        if(attributes==INVALID_FILE_ATTRIBUTES||attributes&FILE_ATTRIBUTE_REPARSE_POINT)return false;
        if(end<path.size()&&!(attributes&FILE_ATTRIBUTE_DIRECTORY))return false;
        if(end==path.size())return bool(attributes&FILE_ATTRIBUTE_DIRECTORY)==directory;
        pos=unsigned(end)+1;
    }return false;
}
std::string bytes_hex(const std::uint8_t* bytes,unsigned size){
    const char* digits="0123456789abcdef";std::string s;for(unsigned i=0;i<size;++i){s+=digits[bytes[i]>>4];s+=digits[bytes[i]&15];}return s;
}
bool file_data(const std::wstring& path,unsigned cap,File& out){
    if(!safe_existing_path(path,false))return false;
    Handle file;file.value=CreateFileW(path.c_str(),GENERIC_READ,FILE_SHARE_READ,nullptr,OPEN_EXISTING,FILE_FLAG_SEQUENTIAL_SCAN,nullptr);
    LARGE_INTEGER length{};if(!file.good()||GetFileType(file.value)!=FILE_TYPE_DISK||!GetFileSizeEx(file.value,&length)||length.QuadPart<=0||u64(length.QuadPart)>cap)return false;
    struct Hash {BCRYPT_ALG_HANDLE algorithm=nullptr;BCRYPT_HASH_HANDLE hash=nullptr;std::vector<std::uint8_t> object;
        ~Hash(){if(hash)BCryptDestroyHash(hash);if(algorithm)BCryptCloseAlgorithmProvider(algorithm,0);}} context;
    DWORD n=0,object_size=0;if(BCryptOpenAlgorithmProvider(&context.algorithm,BCRYPT_SHA256_ALGORITHM,nullptr,0)<0||BCryptGetProperty(context.algorithm,BCRYPT_OBJECT_LENGTH,reinterpret_cast<PUCHAR>(&object_size),sizeof(object_size),&n,0)<0||!object_size||object_size>65536)return false;
    context.object.resize(object_size);if(BCryptCreateHash(context.algorithm,&context.hash,context.object.data(),object_size,nullptr,0,0)<0)return false;
    File result;std::array<std::uint8_t,16384> buffer{};
    for(;;){DWORD done=0;if(!ReadFile(file.value,buffer.data(),DWORD(buffer.size()),&done,nullptr))return false;if(!done)break;
        if(result.bytes.size()+done>cap||BCryptHashData(context.hash,buffer.data(),done,0)<0)return false;result.bytes.append(reinterpret_cast<const char*>(buffer.data()),done);}
    std::array<std::uint8_t,32> digest{};
    if(result.bytes.size()!=u64(length.QuadPart)||BCryptFinishHash(context.hash,digest.data(),DWORD(digest.size()),0)<0)return false;
    result.sha=bytes_hex(digest.data(),unsigned(digest.size()));out=std::move(result);return true;
}
bool write_all(HANDLE handle,const std::string& text){
    unsigned offset=0;while(offset<text.size()){DWORD done=0;if(!WriteFile(handle,text.data()+offset,DWORD(text.size()-offset),&done,nullptr)||!done)return false;offset+=done;}return true;
}
bool process_created(HANDLE process,u64& out){FILETIME a{},b{},c{},d{};if(!GetProcessTimes(process,&a,&b,&c,&d))return false;out=u64(a.dwHighDateTime)<<32|a.dwLowDateTime;return true;}
bool binary_version(const std::wstring& path,const std::string& expected){
    if(!safe_existing_path(path,false))return false;
    DWORD unused=0;auto size=GetFileVersionInfoSizeW(path.c_str(),&unused);if(!size||size>1024*1024)return false;std::vector<std::uint8_t> bytes(size);
    if(!GetFileVersionInfoW(path.c_str(),0,size,bytes.data()))return false;VS_FIXEDFILEINFO* info=nullptr;UINT count=0;
    if(!VerQueryValueW(bytes.data(),L"\\",reinterpret_cast<void**>(&info),&count)||!info||count<sizeof(*info)||info->dwSignature!=0xfeef04bd)return false;
    auto actual=std::to_string(HIWORD(info->dwFileVersionMS))+"."+std::to_string(LOWORD(info->dwFileVersionMS))+"."+std::to_string(HIWORD(info->dwFileVersionLS))+"."+std::to_string(LOWORD(info->dwFileVersionLS));return actual==expected;
}
using RawTarget=cap_target::Observation;
}
class Native final:public Ops {
    Config config_;pf_ime::Parent* parent_=nullptr;pf_ime::Claim claim_;Handle output_;
    RawTarget bound_{};bool target_bound_=false;std::string declared_edge_;
    cap_target::FailureDetail target_failure_;
public:
    explicit Native(const Config& c):config_(c){}
    ~Native()override{retire();}
    u64 now()override{return GetTickCount64();}
    bool cancelled()override{return safe_existing_path(config_.output,true)&&GetFileAttributesW((config_.output+L"\\cancel").c_str())!=INVALID_FILE_ATTRIBUTES;}
    void wait_until(u64 end)override{for(;;){auto current=now();if(current>=end||cancelled())return;Sleep(DWORD(std::min<u64>(250,end-current)));}}
    bool read(const std::wstring& path,unsigned cap,File& out)override{
        if(!file_data(path,cap,out))return false;
        if(path==config_.authorization)declared_edge_=field_value(out.bytes,"edge_version");
        return true;
    }
    std::string self_sha()override{
        wchar_t path[32768];auto count=GetModuleFileNameW(nullptr,path,32768);if(!count||count>=32768||!equal_path(path,PF_C1_PROBE_PATH))return {};File file;return file_data(path,16*1024*1024,file)?file.sha:std::string{};
    }
    bool consume(const Config& c,const std::string& hash)override{
        if(!safe_existing_path(TaskRoot,true))return false;
        auto trials=std::wstring(TaskRoot)+L"\\trials";
        if(!CreateDirectoryW(trials.c_str(),nullptr)&&GetLastError()!=ERROR_ALREADY_EXISTS)return false;
        if(!safe_existing_path(trials,true)||!CreateDirectoryW(c.output.c_str(),nullptr)||!safe_existing_path(c.output,true))return false;
        Handle receipt;receipt.value=CreateFileW((c.output+L"\\consumed.json").c_str(),GENERIC_WRITE,FILE_SHARE_READ,nullptr,CREATE_NEW,FILE_ATTRIBUTE_NORMAL,nullptr);
        if(!receipt.good()||!write_all(receipt.value,"{\"schema\":1,\"kind\":\"c1_consumed\",\"trial\":\""+c.trial+"\",\"authorization_sha256\":\""+hash+"\"}\n")||!FlushFileBuffers(receipt.value))return false;
        output_.value=CreateFileW((c.output+L"\\observations.jsonl").c_str(),GENERIC_WRITE,FILE_SHARE_READ,nullptr,CREATE_NEW,FILE_ATTRIBUTE_NORMAL,nullptr);return output_.good();
    }
    bool target(const Config& c)override{
        target_failure_={};
        auto reject=[&](cap_target::Failure reason){target_failure_.reason=reason;return false;};
        if(GetForegroundWindow()!=reinterpret_cast<HWND>(c.window))return reject(cap_target::Failure::Foreground);
        DWORD pid=0;auto tid=GetWindowThreadProcessId(reinterpret_cast<HWND>(c.window),&pid);GUITHREADINFO gui{sizeof(gui)};
        if(pid!=c.pid||tid!=c.tid)return reject(cap_target::Failure::ThreadIdentity);
        if(!GetGUIThreadInfo(c.tid,&gui)||gui.hwndFocus!=reinterpret_cast<HWND>(c.focus))return reject(cap_target::Failure::Focus);
        Handle process;process.value=OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION,FALSE,c.pid);u64 birth=0;wchar_t path[32768];DWORD count=32768;
        if(!process.good()||!process_created(process.value,birth)||birth!=c.process_created||!QueryFullProcessImageNameW(process.value,0,path,&count)||!count||count>=32768)return reject(cap_target::Failure::ProcessIdentity);
        auto image=std::wstring(path,count);
        if(!equal_path(image,L"C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe")&&!equal_path(image,L"C:\\Program Files\\Microsoft\\Edge\\Application\\msedge.exe"))return reject(cap_target::Failure::ProcessIdentity);
        if(!binary_version(image,declared_edge_))return reject(cap_target::Failure::EdgeVersion);
        RawTarget expected{};expected.window=c.window;expected.focus=c.focus;expected.created=c.process_created;expected.pid=c.pid;expected.tid=c.tid;
        RawTarget current{};if(!cap_target::capture(expected,current,target_failure_))return false;
        if(!current.normal||!current.desktop||!current.editable||!current.count||current.count>64||current.pid!=c.pid||current.tid!=c.tid||current.window!=c.window||current.focus!=c.focus||current.created!=c.process_created)return reject(cap_target::Failure::NativeIdentity);
        // UIA identity is a snapshot guard. It does not establish TSF/control equivalence.
        if(target_bound_){if(bound_.count!=current.count||std::memcmp(bound_.control,current.control,current.count*sizeof(int)))return reject(cap_target::Failure::ElementChanged);}
        else{bound_=current;target_bound_=true;}return true;
    }
    cap_target::FailureDetail target_failure()const noexcept override{return target_failure_;}
    bool attach(const Config& c,u64 deadline,Route& route)override{
        if(parent_||now()>=deadline||cancelled())return false;
        claim_.identity.parent=GetCurrentProcessId();claim_.identity.target=c.pid;claim_.identity.tid=c.tid;
        DWORD session=0;if(!process_created(GetCurrentProcess(),claim_.identity.parent_created)||!ProcessIdToSessionId(GetCurrentProcessId(),&session))return false;claim_.identity.session=session;
        claim_.identity.target_created=c.process_created;claim_.identity.thread_created=c.thread_created;
        if(!decode_id(PF_C1_BUILD_ID,claim_.build))return false;
        const std::string hash=PF_C1_DLL_SHA;auto digit=[](char ch){return ch<='9'?ch-'0':ch-'a'+10;};
        for(unsigned i=0;i<32;++i)claim_.identity.dll_hash[i]=std::uint8_t(digit(hash[i*2])*16+digit(hash[i*2+1]));
        for(auto pair:{std::pair<PUCHAR,ULONG>{claim_.helper.data(),16},{claim_.tag.data(),16},{claim_.identity.nonce.data(),32}})if(BCryptGenRandom(nullptr,pair.first,pair.second,BCRYPT_USE_SYSTEM_PREFERRED_RNG)<0)return false;
        auto label=widen(c.trial)+L"."+widen(bytes_hex(claim_.helper.data(),16));claim_.pipe=L"\\\\.\\pipe\\Pinfeather.IME."+label;claim_.map_namespace=L"Local\\Pinfeather.IME.Revoke."+widen(c.trial)+L".";
        auto current=now();if(current>=deadline||cancelled())return false;
        parent_=pf_ime::open_parent({claim_,c.dll},u32(std::min<u64>(2000,deadline-current)));if(!parent_)return false;
        route.helper=claim_.helper;route.build=claim_.build;pf_ime::encode_identity(claim_.identity,route.identity.data());return true;
    }
    bool send(const Frame& frame,u64 deadline)override{
        if(!parent_||cancelled()||now()>=deadline)return false;std::uint8_t bytes[4096];unsigned size=4096,out=0;
        if(!pf_ime::encode_frame(frame,bytes,size))return false;auto current=now();if(current>=deadline)return false;
        return pf_ime::parent_exchange(parent_,bytes,size,nullptr,out,u32(std::min<u64>(3000,deadline-current)));
    }
    bool receive(std::vector<std::uint8_t>& bytes,u64 deadline)override{
        if(!parent_||cancelled()||now()>=deadline)return false;bytes.resize(4096);unsigned size=4096;auto current=now();if(current>=deadline)return false;
        if(!pf_ime::parent_exchange(parent_,nullptr,0,bytes.data(),size,u32(std::min<u64>(3000,deadline-current)))||size>4096)return false;bytes.resize(size);return true;
    }
    u64 version()override{if(!parent_)return 0;auto cell=pf_ime::parent_cell(parent_,2);if(!cell)return 0;auto value=cell->version();cell->release();return value;}
    u64 context()override{if(!parent_)return 0;auto cell=pf_ime::parent_cell(parent_,2);if(!cell)return 0;auto value=cell->context();cell->release();return value;}
    bool armed(const Config& c,const Observation& o)override{
        if(!safe_existing_path(c.output,true))return false;
        Handle file;file.value=CreateFileW((c.output+L"\\armed.json").c_str(),GENERIC_WRITE,0,nullptr,CREATE_NEW,FILE_ATTRIBUTE_NORMAL,nullptr);
        auto line=armed_json(c,o);
        return file.good()&&write_all(file.value,line)&&FlushFileBuffers(file.value);
    }
    bool revoked(const Config& c,u64 reference,u64 reference_context,u64 observed,u64 observed_context,u64 elapsed)override{
        auto line=revocation_json(c,reference,reference_context,observed,observed_context,elapsed);
        return output_.good()&&write_all(output_.value,line);
    }
    bool log(const Config& c,const Observation& o)override{return output_.good()&&write_all(output_.value,observation_json(c,o));}
    void retire()override{auto parent=std::exchange(parent_,nullptr);if(parent)pf_ime::parent_retire(parent);}
};
}
int wmain(int count,wchar_t** values){
    c1::Result result{c1::Code::Arguments};
    try{std::vector<std::wstring> args;for(int i=1;i<count;++i)args.emplace_back(values[i]);c1::Config config;if(c1::parse(args,config)){c1::Native native(config);result=c1::run(config,native);}}
    catch(...){result={c1::Code::Unknown};}
    auto text=c1::result_json(result);std::fwrite(text.data(),1,text.size(),stdout);
    return result.code==c1::Code::Complete?0:2;
}
#endif
