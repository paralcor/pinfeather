// Private selection reader contract; no product capability is issued here.
#include <algorithm>
#include <cstdint>
#include <cstdio>
#include <map>
#include <set>
#include <string>
#include <vector>
#ifndef PF_SELECTION_ROOT
#error Use the fixed selection build configuration.
#endif
namespace selection_entry {
using u64=std::uint64_t;using u32=std::uint32_t;
constexpr u64 Duration=45000,Poll=50;constexpr unsigned MaxRecords=24,MaxLine=4096;
enum class Mode {CaptureOnly,Roundtrip};
struct Config {std::string trial,sha;};
struct Grant {
    Config config;Mode mode=Mode::CaptureOnly;u32 pid=0,tid=0,away_pid=0;
    u64 created=0,thread_created=0,window=0,focus=0,away_created=0,away_window=0;
};
bool hex(const std::string& s,unsigned n){return s.size()==n&&s.find_first_not_of("0123456789abcdef")==s.npos&&s.find_first_not_of('0')!=s.npos;}
bool valid(const Config& c){return hex(c.trial,32)&&hex(c.sha,64);}
std::wstring wide(const std::string& s){return {s.begin(),s.end()};}
std::string ascii(const std::wstring& s){std::string r;for(auto c:s){if(c<32||c>126)return {};r+=char(c);}return r;}
std::wstring authorization_path(const Config& c){return std::wstring(PF_SELECTION_ROOT)+L"\\authorizations\\"+wide(c.trial)+L".auth";}
bool parse(const std::vector<std::wstring>& args,Config& out){
    if(args.size()!=4)return false;std::map<std::wstring,std::wstring> m;
    for(unsigned i=0;i<4;i+=2){if(args[i]!=L"--trial"&&args[i]!=L"--authorization-sha256")return false;if(!m.emplace(args[i],args[i+1]).second)return false;}
    Config c{ascii(m[L"--trial"]),ascii(m[L"--authorization-sha256"])};if(!valid(c))return false;out=c;return true;
}
bool number(const std::string& s,u64& n){
    if(s.empty()||s.size()>20)return false;n=0;for(char c:s){if(c<'0'||c>'9'||n>(UINT64_MAX-unsigned(c-'0'))/10)return false;n=n*10+unsigned(c-'0');}return true;
}
bool fields(const std::string& bytes,std::map<std::string,std::string>& out){
    if(bytes.empty()||bytes.size()>8192||bytes.back()!='\n')return false;std::map<std::string,std::string> m;
    for(std::size_t p=0;p<bytes.size();){auto end=bytes.find('\n',p);auto line=bytes.substr(p,end-p);p=end+1;if(!line.empty()&&line.back()=='\r')line.pop_back();
        for(unsigned char c:line)if(c<32||c>126)return false;auto eq=line.find('=');
        if(eq==line.npos||!eq||eq+1==line.size()||!m.emplace(line.substr(0,eq),line.substr(eq+1)).second)return false;}
    out=std::move(m);return true;
}
bool version(const std::string& s){
    if(s.empty()||s.size()>32||std::count(s.begin(),s.end(),'.')!=3)return false;unsigned n=0;
    for(char c:s){if(c=='.'){if(!n)return false;n=0;}else if(c<'0'||c>'9'||++n>8)return false;}return n>0;
}
bool authorize(const Config& c,const std::string& bytes,const std::string& file_sha,const std::string& own_sha,Grant& out){
    if(!valid(c)||file_sha!=c.sha||!hex(own_sha,64))return false;std::map<std::string,std::string> m;if(!fields(bytes,m)||m.size()!=21)return false;
    for(const auto& p:std::map<std::string,std::string>{{"schema","2"},{"kind","native-ime-selection-reader"},{"trial",c.trial},{"probe_sha256",own_sha},
        {"manifest_sha256",PF_SELECTION_MANIFEST_SHA},{"duration_ms","45000"},{"poll_ms","50"},{"max_records","24"},{"metadata_only","yes"},{"no_product_permission","yes"}})
        if(m[p.first]!=p.second)return false;
    Grant g;g.config=c;if(m["mode"]=="roundtrip")g.mode=Mode::Roundtrip;else if(m["mode"]!="capture-only")return false;
    if(!version(m["edge_version"]))return false;std::map<std::string,u64> n;
    for(const char* key:{"pid","tid","process_created","thread_created","window","focus","away_pid","away_process_created","away_window"})
        if(!number(m[key],n[key])||!n[key])return false;
    if(n["pid"]>UINT32_MAX||n["tid"]>UINT32_MAX||n["away_pid"]>UINT32_MAX||n["away_pid"]==n["pid"]||n["away_window"]==n["window"]||n["away_window"]==n["focus"])return false;
    // Native S2a initialization pins an away window even for capture-only.
    g.pid=u32(n["pid"]);g.tid=u32(n["tid"]);g.created=n["process_created"];g.thread_created=n["thread_created"];g.window=n["window"];g.focus=n["focus"];
    g.away_pid=u32(n["away_pid"]);g.away_created=n["away_process_created"];g.away_window=n["away_window"];out=g;return true;
}

// Closed JSON grammar for our metadata: ASCII enum strings, unsigned numbers,
// booleans and objects only. No escapes, arrays, nulls or extension fields.
struct Json {enum Type {Object,String,Number,Boolean} type=Object;std::string text;u64 n=0;bool b=false;std::map<std::string,Json> fields;};
class Parser {
    const std::string& s;std::size_t p=0;
    void space(){while(p<s.size()&&(s[p]==' '||s[p]=='\t'||s[p]=='\r'))++p;}
    bool string(std::string& out){if(p>=s.size()||s[p++]!='"')return false;out.clear();while(p<s.size()&&s[p]!='"'){unsigned char c=s[p++];if(c<32||c>126||c=='\\')return false;out+=char(c);}return p<s.size()&&s[p++]=='"';}
    bool value(Json& j,unsigned depth){
        space();if(p>=s.size()||depth>2)return false;
        if(s[p]=='{'){j.type=Json::Object;++p;space();if(p<s.size()&&s[p]=='}'){++p;return true;}
            for(;;){std::string k;Json child;space();if(!string(k))return false;space();if(p>=s.size()||s[p++]!=':'||!value(child,depth+1)||!j.fields.emplace(k,std::move(child)).second)return false;
                space();if(p>=s.size())return false;char c=s[p++];if(c=='}')return true;if(c!=',')return false;}}
        if(s[p]=='"'){j.type=Json::String;return string(j.text);}
        if(s.compare(p,4,"true")==0){j.type=Json::Boolean;j.b=true;p+=4;return true;}
        if(s.compare(p,5,"false")==0){j.type=Json::Boolean;j.b=false;p+=5;return true;}
        auto begin=p;while(p<s.size()&&s[p]>='0'&&s[p]<='9')++p;j.type=Json::Number;
        return p>begin&&!(p-begin>1&&s[begin]=='0')&&number(s.substr(begin,p-begin),j.n);
    }
public:
    explicit Parser(const std::string& text):s(text){}
    bool parse(Json& j){if(s.empty()||s.size()+1>MaxLine)return false;bool ok=value(j,0);space();return ok&&p==s.size()&&j.type==Json::Object;}
};
bool keys(const Json& j,std::initializer_list<const char*> names){if(j.type!=Json::Object||j.fields.size()!=names.size())return false;for(auto k:names)if(!j.fields.count(k))return false;return true;}
const Json* get(const Json& j,const char* key,Json::Type t){auto i=j.fields.find(key);return i!=j.fields.end()&&i->second.type==t?&i->second:nullptr;}
bool str(const Json& j,const char* k,const std::string& v){auto p=get(j,k,Json::String);return p&&p->text==v;}
bool num(const Json& j,const char* k,u64& v){auto p=get(j,k,Json::Number);if(!p)return false;v=p->n;return true;}
bool flag(const Json& j,const char* k,bool& v){auto p=get(j,k,Json::Boolean);if(!p)return false;v=p->b;return true;}
bool one_of(const std::string& s,std::initializer_list<const char*> names){for(auto n:names)if(s==n)return true;return false;}
bool core_valid(const Json& j){
    if(!keys(j,{"schema","kind","phase","reason","captured_version","current_version","event_count","range_count","degenerate","range_equal","candidate_consistent","cleanup_confirmed","product_permission"}))return false;
    u64 schema=0,old=0,cur=0,events=0,count=0;bool deg=false,equal=false,candidate=false,clean=false,permission=true;
    auto phase=get(j,"phase",Json::String),reason=get(j,"reason",Json::String);
    if(!num(j,"schema",schema)||schema!=1||!str(j,"kind","selection_candidate")||!phase||!reason||
        !one_of(phase->text,{"created","subscribing","captured","away","returned","compared","revoked","stopping","stopped","retained_unknown"})||
        !one_of(reason->text,{"none","changed","cancelled","deadline","thread","stage","busy","initialize","identity","subscribe","read","missing_range","multiple_ranges","container","different_range","exception"})||
        !num(j,"captured_version",old)||!num(j,"current_version",cur)||!num(j,"event_count",events)||!num(j,"range_count",count)||count>UINT32_MAX||
        !flag(j,"degenerate",deg)||!flag(j,"range_equal",equal)||!flag(j,"candidate_consistent",candidate)||!flag(j,"cleanup_confirmed",clean)||!flag(j,"product_permission",permission)||permission)return false;
    if(clean!=(phase->text=="stopped"))return false;
    if((phase->text=="stopped"||phase->text=="retained_unknown")&&(cur||candidate))return false;
    if(one_of(phase->text,{"captured","away","compared"})&&(!old||old!=cur||events||count!=1||reason->text!="none"))return false;
    if(phase->text=="compared"&&!candidate)return false;
    return !candidate||(phase->text=="compared"&&reason->text=="none"&&old&&old==cur&&!events&&count==1&&equal&&!clean);
}
bool validate_output(const std::string& bytes,const Config& c,Mode mode,u32 exit_code){
    if(!valid(c)||bytes.empty()||bytes.size()>MaxRecords*MaxLine||bytes.back()!='\n')return false;
    unsigned sequence=0;int progress=0;bool revoked=false,rejected=false,compared=false,clean=false,terminal=false;u64 last_time=0;
    for(std::size_t pos=0;pos<bytes.size();){auto end=bytes.find('\n',pos);auto line=bytes.substr(pos,end-pos);pos=end+1;Json j;
        if(terminal||++sequence>MaxRecords||!Parser(line).parse(j))return false;u64 schema=0,seq=0;bool permission=true;
        if(!num(j,"schema",schema)||schema!=2||!str(j,"trial",c.trial)||!num(j,"sequence",seq)||seq!=sequence||!flag(j,"product_permission",permission)||permission)return false;
        if(str(j,"kind","selection_trial_result")){
            if(!keys(j,{"schema","kind","trial","sequence","trial_outcome","cleanup_confirmed","product_permission"})||progress!=4||!flag(j,"cleanup_confirmed",permission)||permission!=clean)return false;
            auto outcome=get(j,"trial_outcome",Json::String);if(!outcome)return false;
            std::string expected=revoked?"revoked":(compared&&!rejected?"observed_consistent":"rejected");
            if(outcome->text!=expected||((exit_code==0||exit_code==1)&&!clean)||(exit_code==2&&clean)||exit_code>2)return false;
            terminal=true;continue;
        }
        if(!keys(j,{"schema","kind","trial","sequence","stage","elapsed_ms","identity","away_identity","core","product_permission"})||!str(j,"kind","selection_observation"))return false;
        u64 elapsed=0;if(!num(j,"elapsed_ms",elapsed)||elapsed<last_time)return false;last_time=elapsed;
        auto stage=get(j,"stage",Json::String),identity=get(j,"identity",Json::String),away=get(j,"away_identity",Json::String),core=get(j,"core",Json::Object);
        if(!stage||!identity||!away||!core||!core_valid(*core)||!one_of(identity->text,{"not_checked","matched","mismatch","error"})||!one_of(away->text,{"not_checked","matched","mismatch","error"})||progress==4)return false;
        bool candidate=false;flag(*core,"candidate_consistent",candidate);
        if(stage->text=="captured"){if(progress||!str(*core,"phase","captured")||identity->text!="matched"||candidate)return false;progress=1;}
        else if(stage->text=="away"){if(mode!=Mode::Roundtrip||progress!=1||revoked||rejected||!str(*core,"phase","away")||away->text!="matched"||candidate)return false;progress=2;}
        else if(stage->text=="compared"){if(mode!=Mode::Roundtrip||progress!=2||revoked||rejected||!candidate||identity->text!="matched"||away->text!="matched")return false;progress=3;compared=true;}
        else if(stage->text=="revoked"){if(revoked||rejected||candidate||!str(*core,"phase","revoked"))return false;revoked=true;}
        else if(stage->text=="rejected"){if(rejected||revoked||candidate)return false;rejected=true;}
        else if(stage->text=="stopped"||stage->text=="retained_unknown"){
            if(mode==Mode::Roundtrip&&progress!=3&&!rejected&&!revoked)return false;
            if(!str(*core,"phase",stage->text)||!flag(*core,"cleanup_confirmed",clean)||(!progress&&!rejected&&!revoked))return false;progress=4;
        }else return false;
    }
    return terminal;
}
}

#ifndef PF_SELECTION_CONTRACT_ONLY
#ifdef PF_SELECTION_ENTRY_TESTS
#define PF_SELECTION_TESTS
#endif
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include "selection_probe.cpp"
namespace selection_entry {
enum class Relation {Original,Away,Other,Error};
enum class Identity {NotChecked,Matched,Mismatch,Error};
const char* identity_name(Identity i){switch(i){case Identity::Matched:return "matched";case Identity::Mismatch:return "mismatch";case Identity::Error:return "error";default:return "not_checked";}}
class DriverOps {
public:
    virtual u64 now()const noexcept=0;
    virtual bool cancelled()const noexcept=0;
    virtual selection::Ops* prepare(const Grant&)=0;
    virtual Relation poll()=0;
    virtual void pause()=0;
    virtual bool emit(const std::string&)=0;
    virtual void release()noexcept=0;
    virtual ~DriverOps()=default;
};
int run(const Grant& g,DriverOps& ops){
    if(!valid(g.config))return 1;u64 start=ops.now(),last=start;unsigned seq=0;bool output_ok=true,rejected=false,revoked=false,compared=false,clean=false;
    Identity identity=Identity::NotChecked,away=Identity::NotChecked;std::unique_ptr<selection::Core> core;
    auto emit=[&](const std::string& s){if(!output_ok)return false;if(++seq>MaxRecords||s.size()+1>MaxLine){output_ok=false;return false;}
        try{output_ok=ops.emit(s+"\n");}catch(...){output_ok=false;}return output_ok;};
    auto record=[&](const char* stage,const selection::Record& r){return emit("{\"schema\":2,\"kind\":\"selection_observation\",\"trial\":\""+g.config.trial+"\",\"sequence\":"+std::to_string(seq+1)+
        ",\"stage\":\""+stage+"\",\"elapsed_ms\":"+std::to_string(last>=start?last-start:0)+",\"identity\":\""+identity_name(identity)+"\",\"away_identity\":\""+identity_name(away)+"\",\"core\":"+selection::to_json(r)+",\"product_permission\":false}");};
    auto boundary=[&](){auto now=ops.now();if(now<last||start>UINT64_MAX-Duration){if(core)core->cancel();return false;}last=now;
        if(now>=start+Duration){if(core)core->snapshot();return false;}if(ops.cancelled()){if(core)core->cancel();return false;}return true;};
    try{
        if(!boundary())rejected=true;
        else {
            auto original=ops.prepare(g);
            if(!original){identity=Identity::Error;rejected=true;}
            else {
                core=std::make_unique<selection::Core>(*original,start+Duration);identity=Identity::Matched;
                if(!boundary()||!core->capture())rejected=true;
                else {
                    auto initial=core->snapshot();if(initial.phase!=selection::Phase::Captured)revoked=true;else if(!record("captured",initial))rejected=true;
                    if(g.mode==Mode::Roundtrip&&!rejected&&!revoked){bool is_away=false;
                        for(;;){
                            if(!boundary()){revoked=true;break;}
                            auto state=core->snapshot();if(state.phase==selection::Phase::Revoked){revoked=true;break;}
                            auto relation=ops.poll();if(!boundary()){revoked=true;break;}
                            if(relation==Relation::Other||relation==Relation::Error){
                                identity=relation==Relation::Error?Identity::Error:Identity::Mismatch;
                                away=identity;
                                core->cancel();rejected=true;break;
                            }
                            if(!is_away&&relation==Relation::Away){
                                if(!core->away()){revoked=true;break;}away=Identity::Matched;auto r=core->snapshot();if(r.phase!=selection::Phase::Away){revoked=true;break;}
                                is_away=true;if(!record("away",r)){rejected=true;break;}
                            }else if(is_away&&relation==Relation::Original){
                                if(!core->returned()||!core->compare()){revoked=true;break;}
                                auto r=core->snapshot();if(!r.candidate_consistent){revoked=true;break;}compared=true;record("compared",r);break;
                            }
                            ops.pause();
                        }
                    }
                }
            }
        }
    }catch(...){rejected=true;if(core)core->cancel();}
    selection::Record r;
    if(core){
        if(!rejected&&!boundary())revoked=true;
        r=core->snapshot();if(r.phase==selection::Phase::Revoked&&!rejected)revoked=true;
        if(r.reason==selection::Reason::Identity)identity=Identity::Mismatch;
        if(rejected||revoked){core->cancel();r=core->snapshot();record(revoked?"revoked":"rejected",r);}
        clean=core->stop();r=core->snapshot();record(clean?"stopped":"retained_unknown",r);core.reset();
    }else{r.reason=selection::Reason::Initialize;record("rejected",r);r.phase=selection::Phase::Stopped;r.cleanup_confirmed=true;clean=true;record("stopped",r);}
    ops.release();
    std::string outcome=revoked?"revoked":(compared&&!rejected?"observed_consistent":"rejected");
    emit("{\"schema\":2,\"kind\":\"selection_trial_result\",\"trial\":\""+g.config.trial+"\",\"sequence\":"+std::to_string(seq+1)+",\"trial_outcome\":\""+outcome+"\",\"cleanup_confirmed\":"+(clean?"true":"false")+",\"product_permission\":false}");
    return !clean?2:(!output_ok||rejected?1:0);
}
}

#ifndef PF_SELECTION_ENTRY_TESTS
#include <bcrypt.h>
#include <cwchar>
namespace selection_entry {
class Handle {
    HANDLE h_=INVALID_HANDLE_VALUE;
public:
    ~Handle(){reset();}Handle()=default;Handle(const Handle&)=delete;Handle& operator=(const Handle&)=delete;
    HANDLE get()const{return h_;}bool good()const{return h_&&h_!=INVALID_HANDLE_VALUE;}
    void reset(HANDLE h=INVALID_HANDLE_VALUE)noexcept{if(good())CloseHandle(h_);h_=h;}
};
bool physical(const std::wstring& path,bool directory){
    if(path.size()<4||path.size()>32760||path[1]!=L':'||path[2]!=L'\\'||path.back()==L'\\'||!((path[0]>=L'A'&&path[0]<=L'Z')||(path[0]>=L'a'&&path[0]<=L'z')))return false;
    for(std::size_t p=3;p<path.size();){auto end=path.find(L'\\',p);if(end==path.npos)end=path.size();auto part=path.substr(p,end-p);
        if(part.empty()||part.back()==L'.'||part.back()==L' ')return false;for(wchar_t c:part)if(c<32||std::wstring(L"/:\"<>|?*").find(c)!=std::wstring::npos)return false;
        auto a=GetFileAttributesW(path.substr(0,end).c_str());if(a==INVALID_FILE_ATTRIBUTES||(a&FILE_ATTRIBUTE_REPARSE_POINT)||bool(a&FILE_ATTRIBUTE_DIRECTORY)!=(end<path.size()||directory))return false;p=end+1;}return true;
}
bool exact(HANDLE h,const std::wstring& path){std::array<wchar_t,32768> s{};auto n=GetFinalPathNameByHandleW(h,s.data(),DWORD(s.size()),FILE_NAME_NORMALIZED|VOLUME_NAME_DOS);if(!n||n>=s.size())return false;auto actual=s.data();if(std::wcsncmp(actual,L"\\\\?\\",4)==0)actual+=4;return _wcsicmp(actual,path.c_str())==0;}
bool digest(const std::string& bytes,std::string& out){
    BCRYPT_ALG_HANDLE a=nullptr;BCRYPT_HASH_HANDLE h=nullptr;if(BCryptOpenAlgorithmProvider(&a,BCRYPT_SHA256_ALGORITHM,nullptr,0)<0)return false;
    auto status=BCryptCreateHash(a,&h,nullptr,0,nullptr,0,0);std::array<unsigned char,32> hash{};
    bool ok=status>=0&&BCryptHashData(h,reinterpret_cast<PUCHAR>(const_cast<char*>(bytes.data())),ULONG(bytes.size()),0)>=0&&BCryptFinishHash(h,hash.data(),ULONG(hash.size()),0)>=0;
    if(h)BCryptDestroyHash(h);BCryptCloseAlgorithmProvider(a,0);if(!ok)return false;out.clear();for(auto v:hash){out+="0123456789abcdef"[v>>4];out+="0123456789abcdef"[v&15];}return true;
}
struct Locked {Handle h;std::string bytes,sha;
    bool read(const std::wstring& path,unsigned limit){
        if(!physical(path,false))return false;h.reset(CreateFileW(path.c_str(),GENERIC_READ,FILE_SHARE_READ,nullptr,OPEN_EXISTING,FILE_FLAG_OPEN_REPARSE_POINT,nullptr));
        LARGE_INTEGER size{};BY_HANDLE_FILE_INFORMATION info{};
        if(!h.good()||GetFileType(h.get())!=FILE_TYPE_DISK||!GetFileInformationByHandle(h.get(),&info)||(info.dwFileAttributes&(FILE_ATTRIBUTE_DIRECTORY|FILE_ATTRIBUTE_REPARSE_POINT))||!exact(h.get(),path)||!GetFileSizeEx(h.get(),&size)||size.QuadPart<0||u64(size.QuadPart)>limit)return false;
        bytes.resize(std::size_t(size.QuadPart));unsigned p=0;while(p<bytes.size()){DWORD count=0;if(!ReadFile(h.get(),&bytes[p],DWORD(bytes.size()-p),&count,nullptr)||!count)return false;p+=count;}return digest(bytes,sha);
    }
};
std::atomic<bool> cancelled{false};
BOOL WINAPI on_control(DWORD e){if(e!=CTRL_C_EVENT&&e!=CTRL_BREAK_EVENT)return FALSE;cancelled.store(true);return TRUE;}
bool birth(HANDLE h,bool thread,u64 expected){FILETIME c{},e{},k{},u{};return h&&h!=INVALID_HANDLE_VALUE&&WaitForSingleObject(h,0)==WAIT_TIMEOUT&&(thread?GetThreadTimes(h,&c,&e,&k,&u):GetProcessTimes(h,&c,&e,&k,&u))&&((u64(c.dwHighDateTime)<<32)|c.dwLowDateTime)==expected;}
class NativeDriver final:public DriverOps {
    Grant g_;Handle process_,thread_,away_;std::unique_ptr<selection::Ops> ops_;
    bool instances(){return birth(process_.get(),false,g_.created)&&birth(thread_.get(),true,g_.thread_created)&&GetThreadId(thread_.get())==g_.tid&&GetProcessIdOfThread(thread_.get())==g_.pid&&birth(away_.get(),false,g_.away_created);}
    bool away_window(){DWORD pid=0;return IsWindow(reinterpret_cast<HWND>(g_.away_window))&&GetWindowThreadProcessId(reinterpret_cast<HWND>(g_.away_window),&pid)&&pid==g_.away_pid;}
public:
    u64 now()const noexcept override{return GetTickCount64();}
    bool cancelled()const noexcept override{return selection_entry::cancelled.load();}
    selection::Ops* prepare(const Grant& g)override{
        g_=g;process_.reset(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION|SYNCHRONIZE,FALSE,g.pid));thread_.reset(OpenThread(THREAD_QUERY_LIMITED_INFORMATION|SYNCHRONIZE,FALSE,g.tid));away_.reset(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION|SYNCHRONIZE,FALSE,g.away_pid));
        if(!instances()||!away_window())return nullptr;cap_target::Observation expected;expected.window=g.window;expected.focus=g.focus;expected.created=g.created;expected.pid=g.pid;expected.tid=g.tid;
        cap_target::Observation original;cap_target::FailureDetail failure;if(!cap_target::capture(expected,original,failure)||!instances())return nullptr;
        ops_=selection::make_native(original,g.thread_created,{g.away_window,g.away_created,g.away_pid});return ops_.get();
    }
    Relation poll()override{
        if(!instances()||!away_window())return Relation::Error;auto w=GetForegroundWindow();if(w==reinterpret_cast<HWND>(g_.window))return Relation::Original;
        return w==reinterpret_cast<HWND>(g_.away_window)?Relation::Away:Relation::Other;
    }
    void pause()override{Sleep(DWORD(Poll));}
    bool emit(const std::string& s)override{auto h=GetStdHandle(STD_OUTPUT_HANDLE);DWORD type=GetFileType(h);if(type!=FILE_TYPE_DISK)return false;unsigned pos=0;while(pos<s.size()){DWORD n=0;if(!WriteFile(h,s.data()+pos,DWORD(s.size()-pos),&n,nullptr)||!n)return false;pos+=n;}return FlushFileBuffers(h)!=FALSE;}
    void release()noexcept override{ops_.reset();thread_.reset();process_.reset();away_.reset();}
    ~NativeDriver(){release();}
};
bool consume(const Config& c){
    std::wstring root=PF_SELECTION_ROOT;if(!physical(root,true))return false;auto parent=root+L"\\trials";
    if(!CreateDirectoryW(parent.c_str(),nullptr)&&GetLastError()!=ERROR_ALREADY_EXISTS)return false;if(!physical(parent,true))return false;
    auto dir=parent+L"\\"+wide(c.trial);if(!CreateDirectoryW(dir.c_str(),nullptr)||!physical(dir,true))return false;
    Handle h;h.reset(CreateFileW((dir+L"\\consumed.json").c_str(),GENERIC_WRITE,FILE_SHARE_READ,nullptr,CREATE_NEW,FILE_ATTRIBUTE_NORMAL,nullptr));
    std::string s="{\"schema\":2,\"kind\":\"selection_reader_consumed\",\"trial\":\""+c.trial+"\",\"authorization_sha256\":\""+c.sha+"\"}\n";DWORD n=0;
    return h.good()&&WriteFile(h.get(),s.data(),DWORD(s.size()),&n,nullptr)&&n==s.size()&&FlushFileBuffers(h.get());
}
}
int wmain(int argc,wchar_t** argv){
    using namespace selection_entry;
    try{
        std::vector<std::wstring> args;for(int i=1;i<argc;++i)args.emplace_back(argv[i]);Config c;if(!parse(args,c))return 1;
        BOOL in_job=FALSE;auto expected_output=std::wstring(PF_SELECTION_ROOT)+L"\\supervision\\"+wide(c.trial)+L"\\stdout.jsonl";
        if(!IsProcessInJob(GetCurrentProcess(),nullptr,&in_job)||!in_job||GetFileType(GetStdHandle(STD_OUTPUT_HANDLE))!=FILE_TYPE_DISK||!exact(GetStdHandle(STD_OUTPUT_HANDLE),expected_output))return 1;
        std::array<wchar_t,32768> image{};auto n=GetModuleFileNameW(nullptr,image.data(),DWORD(image.size()));
        if(!n||n>=image.size()||_wcsicmp(image.data(),PF_SELECTION_PROBE_PATH))return 1;
        Locked own,auth,manifest;Grant g;
        if(!own.read(PF_SELECTION_PROBE_PATH,16*1024*1024)||!auth.read(authorization_path(c),8192)||!manifest.read(PF_SELECTION_MANIFEST_PATH,65536)||manifest.sha!=PF_SELECTION_MANIFEST_SHA||!authorize(c,auth.bytes,auth.sha,own.sha,g)||!consume(c))return 1;
        if(!SetConsoleCtrlHandler(on_control,TRUE))return 1;NativeDriver driver;int code=run(g,driver);SetConsoleCtrlHandler(on_control,FALSE);return code;
    }catch(...){return 1;}
}
#endif
#endif
