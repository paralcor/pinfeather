#include "native_ime_runtime.h"
#include <algorithm>
#include <cstring>
#include <limits>
#include <new>
#include <vector>
#include <utility>
#include <sddl.h>
#include <bcrypt.h>

namespace pf_ime {
namespace {
std::uint16_t u16(const std::uint8_t* b){return std::uint16_t(b[0])|(std::uint16_t(b[1])<<8);}
std::uint32_t u32(const std::uint8_t* b){return std::uint32_t(u16(b))|(std::uint32_t(u16(b+2))<<16);}
std::uint64_t u64(const std::uint8_t* b){return std::uint64_t(u32(b))|(std::uint64_t(u32(b+4))<<32);}
void put16(std::uint8_t* b,std::uint16_t v){b[0]=std::uint8_t(v);b[1]=std::uint8_t(v>>8);}
void put32(std::uint8_t* b,std::uint32_t v){put16(b,std::uint16_t(v));put16(b+2,std::uint16_t(v>>16));}
void put64(std::uint8_t* b,std::uint64_t v){put32(b,std::uint32_t(v));put32(b+4,std::uint32_t(v>>32));}
template<class T>bool nonzero(const T& v){for(auto b:v)if(b)return true;return false;}
bool valid_frame(const Frame& f){
    unsigned kind=unsigned(f.kind);if(kind<1||kind>11||!nonzero(f.helper)||!nonzero(f.build)||f.stage>4||f.state>2||f.reason>15||f.remaining_ms>3000||f.size>MaxFrame-HeaderSize)return false;
    bool request=f.kind==Kind::Snapshot||f.kind==Kind::Result;
    if(request!=(f.request!=0)||request!=nonzero(f.subject)||request!=(f.stage!=0))return false;
    bool sequence=f.kind==Kind::Result||f.kind==Kind::Invalidate;if(sequence!=(f.publication!=0))return false;
    bool service=f.kind==Kind::Hello||f.kind==Kind::HelloAck||f.kind==Kind::StopService||f.kind==Kind::ServiceRetired;
    if(service!=(f.binding==0))return false;
    unsigned size=(f.kind==Kind::Hello||f.kind==Kind::HelloAck)?104:(f.kind==Kind::LeaseStopped||f.kind==Kind::ServiceRetired)?8:0;
    if(f.size!=size||size==8&&(u32(f.payload.data())&~7u||u32(f.payload.data()+4)))return false;
    if((f.kind==Kind::Hello||f.kind==Kind::HelloAck||f.kind==Kind::Bind)&&f.reason)return false;
    switch(f.kind){
    case Kind::Result:return f.state==2?f.reason==0&&f.version&&f.context&&f.remaining_ms:f.state==1?f.reason==1&&f.version&&f.context:f.reason>=2;
    case Kind::Invalidate:return f.state==0&&f.reason!=0;
    case Kind::Bound:return f.state==0&&f.reason==0&&f.version&&f.context;
    case Kind::Snapshot:return f.state==0&&f.reason==0&&!f.version&&!f.context&&f.remaining_ms;
    default:return f.state==0&&!f.version&&!f.context&&!f.remaining_ms;
    }
}
std::uint64_t atomic_read(volatile LONG64& value){return static_cast<std::uint64_t>(InterlockedCompareExchange64(&value,0,0));}
void advance(volatile LONG64& value){
    auto current=atomic_read(value);while(current){auto next=current==UINT64_MAX?0:current+1;
        auto seen=static_cast<std::uint64_t>(InterlockedCompareExchange64(&value,static_cast<LONG64>(next),static_cast<LONG64>(current)));
        if(seen==current)return;current=seen;}
}
std::wstring hex(std::uint64_t value){const wchar_t* digits=L"0123456789abcdef";std::wstring result(16,L'0');for(unsigned i=0;i<16;++i){result[15-i]=digits[value&15];value>>=4;}return result;}
std::wstring hex_id(const Id& id){const wchar_t* digits=L"0123456789abcdef";std::wstring s;for(auto b:id){s+=digits[b>>4];s+=digits[b&15];}return s;}
bool valid_name(const std::wstring& name,const wchar_t* prefix){
    if(name.empty()||name.size()>240||name.rfind(prefix,0)!=0)return false;
    for(auto ch:name)if(!(ch>=L'a'&&ch<=L'z'||ch>=L'A'&&ch<=L'Z'||ch>=L'0'&&ch<=L'9'||ch==L'.'||ch==L'_'||ch==L'-'||ch==L'\\'))return false;
    return true;
}
}
bool encode_frame(const Frame& f,std::uint8_t* bytes,unsigned& size)noexcept{
    if(!bytes||!valid_frame(f)||size<HeaderSize+f.size)return false;size=HeaderSize+f.size;std::memset(bytes,0,size);
    put32(bytes,WireMagic);put16(bytes+4,1);put16(bytes+6,std::uint16_t(f.kind));put32(bytes+8,size);
    std::memcpy(bytes+16,f.helper.data(),16);put64(bytes+32,f.binding);put64(bytes+40,f.publication);put64(bytes+48,f.request);
    std::memcpy(bytes+56,f.subject.data(),16);put64(bytes+72,f.version);put64(bytes+80,f.context);
    put32(bytes+88,f.stage);put32(bytes+92,f.state);put32(bytes+96,f.reason);put32(bytes+100,f.size);put32(bytes+104,f.remaining_ms);
    std::memcpy(bytes+112,f.build.data(),16);std::memcpy(bytes+128,f.payload.data(),f.size);return true;
}
bool decode_frame(const std::uint8_t* bytes,unsigned size,Frame& out)noexcept{
    if(!bytes||size<HeaderSize||size>MaxFrame||u32(bytes)!=WireMagic||u16(bytes+4)!=1||u32(bytes+8)!=size||u32(bytes+12)||u32(bytes+108)||u32(bytes+100)!=size-HeaderSize)return false;
    Frame f;f.kind=Kind(u16(bytes+6));std::memcpy(f.helper.data(),bytes+16,16);f.binding=u64(bytes+32);f.publication=u64(bytes+40);f.request=u64(bytes+48);
    std::memcpy(f.subject.data(),bytes+56,16);f.version=u64(bytes+72);f.context=u64(bytes+80);f.stage=u32(bytes+88);f.state=u32(bytes+92);f.reason=u32(bytes+96);f.size=u32(bytes+100);f.remaining_ms=u32(bytes+104);
    std::memcpy(f.build.data(),bytes+112,16);std::memcpy(f.payload.data(),bytes+128,f.size);if(!valid_frame(f))return false;out=f;return true;
}
void encode_identity(const Identity& i,std::uint8_t* bytes)noexcept{
    put32(bytes,i.parent);put32(bytes+4,i.target);put32(bytes+8,i.tid);put32(bytes+12,i.session);
    put64(bytes+16,i.parent_created);put64(bytes+24,i.target_created);put64(bytes+32,i.thread_created);
    std::memcpy(bytes+40,i.nonce.data(),32);std::memcpy(bytes+72,i.dll_hash.data(),32);
}
bool same_identity(const Identity& i,const std::uint8_t* bytes,unsigned size)noexcept{
    if(!bytes||size!=104)return false;std::uint8_t expected[104];encode_identity(i,expected);unsigned difference=0;
    for(unsigned j=0;j<104;++j)difference|=expected[j]^bytes[j];return difference==0;
}
bool encode_claim(const Claim& c,std::uint8_t* bytes,unsigned& size)noexcept{
    if(!bytes||!nonzero(c.build)||!nonzero(c.helper)||!nonzero(c.tag)||!nonzero(c.identity.nonce)||!nonzero(c.identity.dll_hash)||
       !c.identity.parent||!c.identity.target||c.identity.parent==c.identity.target||!c.identity.tid||!c.identity.parent_created||!c.identity.target_created||!c.identity.thread_created||
       !valid_name(c.pipe,L"\\\\.\\pipe\\Pinfeather.IME.")||!valid_name(c.map_namespace,L"Local\\Pinfeather.IME.Revoke."))return false;
    unsigned length=176+unsigned(c.pipe.size()+c.map_namespace.size())*2;if(length>ClaimLimit||size<length)return false;
    std::memset(bytes,0,length);put64(bytes,1);put32(bytes+8,ClaimMagic);put16(bytes+12,1);put16(bytes+14,std::uint16_t(length));
    std::memcpy(bytes+16,c.build.data(),16);std::memcpy(bytes+32,c.helper.data(),16);std::memcpy(bytes+48,c.tag.data(),16);
    std::memcpy(bytes+64,c.identity.nonce.data(),32);std::memcpy(bytes+96,c.identity.dll_hash.data(),32);
    put32(bytes+128,c.identity.parent);put32(bytes+132,c.identity.target);put32(bytes+136,c.identity.tid);put32(bytes+140,c.identity.session);
    put64(bytes+144,c.identity.parent_created);put64(bytes+152,c.identity.target_created);put64(bytes+160,c.identity.thread_created);
    put16(bytes+168,std::uint16_t(c.pipe.size()*2));put16(bytes+170,std::uint16_t(c.map_namespace.size()*2));
    unsigned p=176;for(const auto* name:{&c.pipe,&c.map_namespace})for(auto ch:*name){put16(bytes+p,std::uint16_t(ch));p+=2;}size=length;return true;
}
bool decode_claim(const std::uint8_t* bytes,unsigned size,Claim& out)noexcept{
    if(!bytes||size<176||size>ClaimLimit||u64(bytes)!=1||u32(bytes+8)!=ClaimMagic||u16(bytes+12)!=1||u16(bytes+14)!=size||u32(bytes+172))return false;
    auto pipe=u16(bytes+168),map=u16(bytes+170);if(pipe%2||map%2||pipe>480||map>480||176u+pipe+map!=size)return false;
    try{
        Claim c;std::memcpy(c.build.data(),bytes+16,16);std::memcpy(c.helper.data(),bytes+32,16);std::memcpy(c.tag.data(),bytes+48,16);
        std::memcpy(c.identity.nonce.data(),bytes+64,32);std::memcpy(c.identity.dll_hash.data(),bytes+96,32);
        c.identity.parent=u32(bytes+128);c.identity.target=u32(bytes+132);c.identity.tid=u32(bytes+136);c.identity.session=u32(bytes+140);
        c.identity.parent_created=u64(bytes+144);c.identity.target_created=u64(bytes+152);c.identity.thread_created=u64(bytes+160);
        unsigned p=176;for(unsigned n=0;n<pipe;n+=2)c.pipe+=wchar_t(u16(bytes+p+n));p+=pipe;
        for(unsigned n=0;n<map;n+=2)c.map_namespace+=wchar_t(u16(bytes+p+n));
        std::uint8_t check[ClaimLimit];unsigned check_size=ClaimLimit;if(!encode_claim(c,check,check_size)||check_size!=size||std::memcmp(bytes,check,size))return false;
        out=std::move(c);return true;
    }catch(...){return false;}
}
std::wstring claim_name(std::uint32_t pid,std::uint64_t created,std::uint32_t tid,std::uint64_t thread_created){return L"Local\\Pinfeather.IME.Claim."+hex(pid)+L"."+hex(created)+L"."+hex(tid)+L"."+hex(thread_created);}
std::wstring cell_name(const Claim& c,std::uint64_t binding){return c.map_namespace+hex_id(c.helper)+L"."+hex(binding);}
void initialize_cell(Cell& c,const Claim& claim,std::uint64_t binding)noexcept{
    std::memset(&c,0,sizeof(c));c.magic=CellMagic;c.schema=1;c.length=sizeof(c);c.build=claim.build;c.helper=claim.helper;c.binding=binding;
    c.pid=claim.identity.target;c.tid=claim.identity.tid;c.created=claim.identity.target_created;c.thread_created=claim.identity.thread_created;
    c.version=1;c.context=1;
}
bool match_cell(const Cell& c,const Claim& claim,std::uint64_t binding)noexcept{
    unsigned reserved=0;for(auto b:c.reserved)reserved|=b;
    return c.magic==CellMagic&&c.schema==1&&c.length==sizeof(c)&&c.build==claim.build&&c.helper==claim.helper&&c.binding==binding&&
        c.pid==claim.identity.target&&c.tid==claim.identity.tid&&c.created==claim.identity.target_created&&c.thread_created==claim.identity.thread_created&&!reserved;
}
CellOwner::~CellOwner(){if(dispose_)dispose_(resource_,cell_);}
void CellOwner::retain()noexcept{InterlockedIncrement(&refs_);}
void CellOwner::release()noexcept{if(!InterlockedDecrement(&refs_))delete this;}
std::uint64_t CellOwner::version()const noexcept{
    if(atomic_read(cell_->cancel))return 0;auto value=atomic_read(cell_->version);return atomic_read(cell_->cancel)?0:value;
}
std::uint64_t CellOwner::context()const noexcept{return atomic_read(cell_->context);}
void CellOwner::dirty(bool structure)noexcept{if(atomic_read(cell_->cancel)){stop();return;}advance(cell_->version);if(structure){advance(cell_->context);if(!context())stop();}}
void CellOwner::stop()noexcept{InterlockedExchange64(&cell_->version,0);}
void CellOwner::cancel()noexcept{InterlockedExchange64(&cell_->cancel,1);stop();}
#ifdef PF_TEST_FIXTURES
void CellOwner::test_version(std::uint64_t value)noexcept{InterlockedExchange64(&cell_->version,static_cast<LONG64>(value));}
#endif
bool Queue::push(const Frame& f)noexcept{auto head=InterlockedCompareExchange(&head_,0,0),next=(head+1)%9;if(next==InterlockedCompareExchange(&tail_,0,0))return false;slots_[head]=f;InterlockedExchange(&head_,next);return true;}
bool Queue::pop(Frame& f)noexcept{auto tail=InterlockedCompareExchange(&tail_,0,0);if(tail==InterlockedCompareExchange(&head_,0,0))return false;f=slots_[tail];InterlockedExchange(&tail_,(tail+1)%9);return true;}

Runtime::~Runtime(){if(core_){core_->stop();core_->release();}if(cell_)cell_->release();if(shared_cell_)shared_cell_->release();}
bool Runtime::bootstrap(const Id& tag)noexcept{
    if(phase_!=Phase::Cold)return false;phase_=Phase::Starting;
    try{
        if(!kernel_.open_claim(claim_,tag)){phase_=Phase::Cold;return false;}
        phase_=Phase::ClaimHeld;
        if(claim_.tag!=tag||!nonzero(claim_.build)||!nonzero(claim_.helper)||!kernel_.root_hold()){phase_=Phase::RetainedBlocked;return false;}
        phase_=Phase::RootHeld;
        if(!kernel_.dispatcher_start(this)){phase_=Phase::RetainedBlocked;return false;}
        phase_=Phase::DispatcherReady;
        if(!kernel_.worker_start(this)){kernel_.dispatcher_stop();phase_=Phase::RetainedBlocked;return false;}
        return true;
    }catch(...){phase_=Phase::RetainedBlocked;return false;}
}
Frame Runtime::base(Kind kind)const noexcept{Frame f;f.kind=kind;f.build=claim_.build;f.helper=claim_.helper;f.binding=binding_;return f;}
bool Runtime::publish(Frame& f)noexcept{
    if(f.kind==Kind::Result||f.kind==Kind::Invalidate){if(sequence_==UINT64_MAX){fault();return false;}f.publication=++sequence_;}
    if(!valid_frame(f)||!output_.push(f)){fault();return false;}kernel_.wake_worker();return true;
}
bool Runtime::stop_lease()noexcept{
    if(cell_)cell_->stop();
    if(core_&&!core_->stop()){phase_=Phase::RetainedBlocked;return false;}
    if(core_){core_->release();core_=nullptr;}
    AcquireSRWLockExclusive(&cell_lock_);auto shared=shared_cell_;shared_cell_=nullptr;ReleaseSRWLockExclusive(&cell_lock_);
    if(shared)shared->release();if(cell_){cell_->release();cell_=nullptr;}
    if(binding_)InterlockedExchange64(&stopped_binding_,static_cast<LONG64>(binding_));
    InterlockedExchange64(&active_binding_,0);binding_=0;published_version_=0;phase_=Phase::Idle;return true;
}
void Runtime::fault()noexcept{
    InterlockedExchange(&failed_,1);
    AcquireSRWLockExclusive(&cell_lock_);auto cell=shared_cell_;if(cell)cell->retain();ReleaseSRWLockExclusive(&cell_lock_);
    if(cell){cell->stop();cell->release();}
}
bool Runtime::receive(const Frame& input)noexcept{
    if(!valid_frame(input)){fault();kernel_.wake_actor();return false;}
    if(input.helper!=claim_.helper||input.build!=claim_.build)return true;
    if(input.kind!=Kind::Hello&&input.kind!=Kind::Bind&&input.kind!=Kind::Snapshot&&input.kind!=Kind::StopLease&&input.kind!=Kind::StopService){fault();kernel_.wake_actor();return false;}
    if(input.kind==Kind::Snapshot&&input.binding!=atomic_read(active_binding_))return true;
    if(input.kind==Kind::StopLease&&input.binding!=atomic_read(active_binding_)&&input.binding!=atomic_read(stopped_binding_))return true;
    if(InterlockedCompareExchange(&failed_,0,0)&&input.kind!=Kind::StopLease&&input.kind!=Kind::StopService)return false;
    Frame f=input;
    if(f.kind==Kind::Hello){if(!kernel_.peer_parent(claim_.identity)){fault();kernel_.wake_actor();return false;}InterlockedExchange(&peer_,1);}
    if(f.kind==Kind::Snapshot){
        if(InterlockedCompareExchange(&snapshot_pending_,1,0)!=0){fault();kernel_.wake_actor();return false;}
        auto now=kernel_.now_ms();if(now>UINT64_MAX-f.remaining_ms){fault();return false;}f.local_deadline=now+f.remaining_ms;
    }
    if(!input_.push(f)){fault();kernel_.wake_actor();return false;}
    if(!kernel_.wake_actor()){fault();return false;}return true;
}
void Runtime::handle(const Frame& f)noexcept{
    if(f.kind==Kind::Hello){
        if(phase_!=Phase::DispatcherReady||!InterlockedCompareExchange(&peer_,0,0)||!same_identity(claim_.identity,f.payload.data(),f.size)){fault();return;}
        phase_=Phase::Authenticated;auto ack=base(Kind::HelloAck);ack.binding=0;ack.size=104;encode_identity(claim_.identity,ack.payload.data());publish(ack);return;
    }
    if(f.kind==Kind::StopService){
        auto ack=base(Kind::ServiceRetired);ack.binding=0;ack.size=8;
        if(stop_lease()&&kernel_.dispatcher_stop()){phase_=Phase::Retired;put32(ack.payload.data(),7);}
        else{phase_=Phase::RetainedBlocked;ack.reason=Retained;put32(ack.payload.data(),4);}
        publish(ack);if(phase_==Phase::Retired)kernel_.worker_stop();return;
    }
    if(f.kind==Kind::StopLease){
        auto old=f.binding;auto ack=base(Kind::LeaseStopped);ack.binding=old;ack.size=8;
        if(binding_==0&&old==atomic_read(stopped_binding_)){put32(ack.payload.data(),3);publish(ack);return;}
        if(old!=binding_)return;
        if(stop_lease()){put32(ack.payload.data(),3);publish(ack);}return;
    }
    if(InterlockedCompareExchange(&failed_,0,0))return;
    if(f.kind==Kind::Bind){
        if((phase_!=Phase::Authenticated&&phase_!=Phase::Idle)||f.binding<=last_binding_||!f.binding||core_||cell_){fault();return;}
        binding_=last_binding_=f.binding;sequence_=0;
        cell_=kernel_.open_cell(claim_,binding_);
        if(cell_){
            cell_->notify_with(&kernel_,[](void* context){static_cast<Kernel*>(context)->wake_actor();});
            cell_->retain();AcquireSRWLockExclusive(&cell_lock_);shared_cell_=cell_;ReleaseSRWLockExclusive(&cell_lock_);
            InterlockedExchange64(&active_binding_,static_cast<LONG64>(binding_));
            if(!match_cell(*cell_->storage(),claim_,binding_)||!cell_->version())fault();
            else{core_=kernel_.make_reader(cell_);if(!core_||!core_->start())fault();}
        }else fault();
        if(InterlockedCompareExchange(&failed_,0,0)){
            auto bad=base(Kind::Invalidate);bad.reason=ReadFailure;bad.context=cell_?cell_->context():0;publish(bad);phase_=Phase::RetainedBlocked;return;
        }
        phase_=Phase::Observing;published_version_=cell_->version();auto bound=base(Kind::Bound);bound.version=published_version_;bound.context=cell_->context();publish(bound);return;
    }
    if(f.kind==Kind::Snapshot){
        if(phase_!=Phase::Observing||f.binding!=binding_||!core_||!cell_){InterlockedExchange(&snapshot_pending_,0);return;}
        auto reply=base(Kind::Result);reply.request=f.request;reply.subject=f.subject;reply.stage=f.stage;reply.reason=Deadline;
        auto now=kernel_.now_ms();
        if(now<f.local_deadline&&cell_->version()){
            auto sample=core_->read();reply.version=sample.version_after;reply.context=core_->context();
            now=kernel_.now_ms();
            if(now<f.local_deadline&&sample.version_before!=0&&sample.version_before==sample.version_after&&cell_->version()==sample.version_after){
                reply.state=sample.candidate;reply.reason=reply.state==2?None:reply.state==1?Composing:Unknown;
                reply.remaining_ms=static_cast<unsigned>(std::min<std::uint64_t>(3000,f.local_deadline-now));
            }else reply.reason=Changed;
        }
        // No COM after the read returns. Flush a preceding change before this result.
        flush_dirty();
        if(reply.version!=0&&reply.version!=cell_->version()){reply.state=0;reply.reason=Changed;}
        publish(reply);InterlockedExchange(&snapshot_pending_,0);return;
    }
    fault();
}
void Runtime::flush_dirty()noexcept{
    if(!cell_||!binding_||phase_!=Phase::Observing)return;
    auto current=cell_->version();if(current==published_version_)return;
    published_version_=current;auto f=base(Kind::Invalidate);f.version=current;f.context=cell_->context();f.reason=current?Changed:Cancelled;publish(f);
}
void Runtime::actor_step()noexcept{
    if(in_actor_)return;in_actor_=true;
    if(!kernel_.parent_alive())fault();
    flush_dirty();Frame f;
    while(input_.pop(f))handle(f);
    if(InterlockedCompareExchange(&failed_,0,0)&&phase_!=Phase::Retired){
        if(stop_lease()&&kernel_.dispatcher_stop()){kernel_.worker_stop();phase_=Phase::Retired;}else phase_=Phase::RetainedBlocked;
    }
    in_actor_=false;
}
void Runtime::disconnect()noexcept{fault();kernel_.wake_actor();}

namespace {
struct Handle {
    HANDLE value=nullptr;
    Handle()=default;explicit Handle(HANDLE h):value(h){}
    Handle(const Handle&)=delete;Handle& operator=(const Handle&)=delete;
    ~Handle(){if(value&&value!=INVALID_HANDLE_VALUE)CloseHandle(value);}
    HANDLE take(){auto h=value;value=nullptr;return h;}
    bool good()const{return value&&value!=INVALID_HANDLE_VALUE;}
};
std::uint64_t file_time(FILETIME t){return(std::uint64_t(t.dwHighDateTime)<<32)|t.dwLowDateTime;}
bool process_created(HANDLE process,std::uint64_t& created){FILETIME c,e,k,u;if(!GetProcessTimes(process,&c,&e,&k,&u))return false;created=file_time(c);return created!=0;}
bool thread_created(HANDLE thread,std::uint64_t& created){FILETIME c,e,k,u;if(!GetThreadTimes(thread,&c,&e,&k,&u))return false;created=file_time(c);return created!=0;}
bool x64(HANDLE process){USHORT machine=0,native=0;return IsWow64Process2(process,&machine,&native)&&machine==IMAGE_FILE_MACHINE_UNKNOWN&&native==IMAGE_FILE_MACHINE_AMD64;}
bool token_data(HANDLE process,std::wstring& logon,DWORD& integrity){
    Handle token;if(!OpenProcessToken(process,TOKEN_QUERY,&token.value))return false;
    DWORD size=0;GetTokenInformation(token.value,TokenGroups,nullptr,0,&size);if(!size||size>65536)return false;
    std::vector<std::uint8_t> bytes(size);if(!GetTokenInformation(token.value,TokenGroups,bytes.data(),size,&size))return false;
    auto groups=reinterpret_cast<TOKEN_GROUPS*>(bytes.data());
    for(DWORD i=0;i<groups->GroupCount;++i)if((groups->Groups[i].Attributes&SE_GROUP_LOGON_ID)==SE_GROUP_LOGON_ID){
        LPWSTR text=nullptr;if(!ConvertSidToStringSidW(groups->Groups[i].Sid,&text))return false;logon=text;LocalFree(text);break;
    }
    if(logon.empty())return false;
    size=0;GetTokenInformation(token.value,TokenIntegrityLevel,nullptr,0,&size);if(!size||size>65536)return false;
    bytes.resize(size);if(!GetTokenInformation(token.value,TokenIntegrityLevel,bytes.data(),size,&size))return false;
    auto sid=reinterpret_cast<TOKEN_MANDATORY_LABEL*>(bytes.data())->Label.Sid;
    if(!IsValidSid(sid)||!*GetSidSubAuthorityCount(sid))return false;
    integrity=*GetSidSubAuthority(sid,*GetSidSubAuthorityCount(sid)-1);return true;
}
bool peer_process(DWORD pid,std::uint64_t created,DWORD session){
    Handle process(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION|SYNCHRONIZE,FALSE,pid));std::uint64_t birth=0;DWORD actual=0;
    if(!process.good()||!process_created(process.value,birth)||birth!=created||!ProcessIdToSessionId(pid,&actual)||actual!=session||WaitForSingleObject(process.value,0)!=WAIT_TIMEOUT||!x64(process.value))return false;
    std::wstring mine,theirs;DWORD a=0,b=0;
    return token_data(GetCurrentProcess(),mine,a)&&token_data(process.value,theirs,b)&&mine==theirs&&a==SECURITY_MANDATORY_MEDIUM_RID&&b==a;
}
struct Security {
    PSECURITY_DESCRIPTOR descriptor=nullptr;SECURITY_ATTRIBUTES attributes{};
    bool create(bool pipe){
        std::wstring sid;DWORD integrity=0;if(!token_data(GetCurrentProcess(),sid,integrity)||integrity!=SECURITY_MANDATORY_MEDIUM_RID)return false;
        auto sddl=std::wstring(L"D:P(A;;")+(pipe?L"0x00120183":L"0x00020007")+L";;;"+sid+L")";
        if(!ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl.c_str(),SDDL_REVISION_1,&descriptor,nullptr))return false;
        attributes={sizeof(SECURITY_ATTRIBUTES),descriptor,FALSE};return true;
    }
    ~Security(){if(descriptor)LocalFree(descriptor);}
};
struct Mapping {
    HANDLE handle=nullptr;void* view=nullptr;unsigned size=0;
    ~Mapping(){if(view)UnmapViewOfFile(view);if(handle)CloseHandle(handle);}
    bool create(const std::wstring& name,unsigned length){
        Security security;if(!security.create(false))return false;
        Handle full(CreateFileMappingW(INVALID_HANDLE_VALUE,&security.attributes,PAGE_READWRITE,0,length,name.c_str()));
        auto error=GetLastError();if(!full.good()||error==ERROR_ALREADY_EXISTS)return false;
        if(!DuplicateHandle(GetCurrentProcess(),full.value,GetCurrentProcess(),&handle,FILE_MAP_READ|FILE_MAP_WRITE,FALSE,0))return false;
        view=MapViewOfFile(handle,FILE_MAP_READ|FILE_MAP_WRITE,0,0,length);size=length;return view!=nullptr;
    }
    bool open(const std::wstring& name,unsigned length){
        handle=OpenFileMappingW(FILE_MAP_READ|FILE_MAP_WRITE,FALSE,name.c_str());if(!handle)return false;
        view=MapViewOfFile(handle,FILE_MAP_READ|FILE_MAP_WRITE,0,0,length);size=length;return view!=nullptr;
    }
};
CellOwner* mapping_owner(Mapping* map){
    if(!map||!map->view){delete map;return nullptr;}
    auto owner=new(std::nothrow) CellOwner(static_cast<Cell*>(map->view),map,[](void* context,Cell*){delete static_cast<Mapping*>(context);});
    if(!owner)delete map;return owner;
}
class WinIo final:public Io {
public:
    HANDLE event()override{return CreateEventW(nullptr,TRUE,FALSE,nullptr);}
    void close(HANDLE h)override{CloseHandle(h);}
    DWORD error()override{return GetLastError();}
    BOOL read(HANDLE h,void* p,DWORD n,DWORD* done,OVERLAPPED* ov)override{return ReadFile(h,p,n,done,ov);}
    BOOL write(HANDLE h,const void* p,DWORD n,DWORD* done,OVERLAPPED* ov)override{return WriteFile(h,p,n,done,ov);}
    DWORD wait(DWORD count,const HANDLE* handles,DWORD timeout)override{return WaitForMultipleObjects(count,handles,FALSE,timeout);}
    BOOL result(HANDLE h,OVERLAPPED* ov,DWORD* done)override{return GetOverlappedResult(h,ov,done,FALSE);}
    void cancel(HANDLE h,OVERLAPPED* ov)override{CancelIoEx(h,ov);}
    std::uint64_t now()override{return GetTickCount64();}
};
Io& win_io(){static WinIo io;return io;}
struct Flight {
    Io& io;OVERLAPPED ov{};HANDLE event;std::array<std::uint8_t,MaxFrame> bytes{};Flight* next=nullptr;
    explicit Flight(Io& i):io(i),event(i.event()){}
    ~Flight(){if(event)io.close(event);}
};
struct Channel {
    HANDLE pipe=INVALID_HANDLE_VALUE,parent=nullptr,stop=nullptr,output=nullptr;
    Flight* retained=nullptr;bool(*pump)(void*)=nullptr;void* context=nullptr;
    Io* io=nullptr;
};
bool finish_cancel(Channel& channel,Flight* flight){
    auto& io=flight->io;io.cancel(channel.pipe,&flight->ov);DWORD count=0;
    if(io.result(channel.pipe,&flight->ov,&count)||io.error()!=ERROR_IO_INCOMPLETE){delete flight;return false;}
    flight->next=channel.retained;channel.retained=flight;return false;
}
bool transfer(Channel& channel,std::uint8_t* data,unsigned size,bool write,std::uint64_t deadline,bool stop_sensitive=true){
    unsigned offset=0;auto& io=channel.io?*channel.io:win_io();
    while(offset<size){
        if(deadline&&io.now()>=deadline)return false;
        auto flight=new(std::nothrow) Flight(io);if(!flight||!flight->event){delete flight;return false;}
        flight->ov.hEvent=flight->event;DWORD done=0;unsigned wanted=size-offset;
        if(write)std::memcpy(flight->bytes.data(),data+offset,wanted);
        BOOL success=write?io.write(channel.pipe,flight->bytes.data(),wanted,&done,&flight->ov):io.read(channel.pipe,flight->bytes.data(),wanted,&done,&flight->ov);
        if(!success&&io.error()!=ERROR_IO_PENDING){delete flight;return false;}
        if(!success){
            for(;;){
                HANDLE handles[4]={flight->event};unsigned n=1,parent_index=0,stop_index=0,output_index=0;
                if(channel.parent){parent_index=n;handles[n++]=channel.parent;}
                if(stop_sensitive&&channel.stop){stop_index=n;handles[n++]=channel.stop;}
                if(!write&&channel.output){output_index=n;handles[n++]=channel.output;}
                auto now=io.now();if(deadline&&now>=deadline)return finish_cancel(channel,flight);
                DWORD wait=deadline?static_cast<DWORD>(std::min<std::uint64_t>(deadline-now,3000)):INFINITE;
                auto result=io.wait(n,handles,wait);
                if(result==WAIT_OBJECT_0){if(!io.result(channel.pipe,&flight->ov,&done)){if(io.error()==ERROR_IO_INCOMPLETE)return finish_cancel(channel,flight);delete flight;return false;}break;}
                if(output_index&&result==WAIT_OBJECT_0+output_index){if(channel.pump&&channel.pump(channel.context))continue;return finish_cancel(channel,flight);}
                if(parent_index&&result==WAIT_OBJECT_0+parent_index||stop_index&&result==WAIT_OBJECT_0+stop_index||result==WAIT_TIMEOUT||result==WAIT_FAILED)return finish_cancel(channel,flight);
                return finish_cancel(channel,flight);
            }
        }
        if(!done||done>wanted){delete flight;return false;}
        if(!write)std::memcpy(data+offset,flight->bytes.data(),done);offset+=done;delete flight;
    }return true;
}
bool send_frame(Channel& channel,const Frame& f,std::uint64_t deadline,bool stop_sensitive=true){std::uint8_t bytes[MaxFrame];unsigned size=MaxFrame;return encode_frame(f,bytes,size)&&transfer(channel,bytes,size,true,deadline,stop_sensitive);}
bool receive_frame(Channel& channel,Frame& frame,std::uint64_t deadline){
    std::uint8_t bytes[MaxFrame];if(!transfer(channel,bytes,HeaderSize,false,deadline))return false;
    auto size=u32(bytes+8);if(size<HeaderSize||size>MaxFrame)return false;
    return transfer(channel,bytes+HeaderSize,size-HeaderSize,false,deadline)&&decode_frame(bytes,size,frame);
}
Id module_build(){
    Id id{};
#ifdef PF_IME_BUILD_HEX
    const char* text=PF_IME_BUILD_HEX;
    auto digit=[](char c)->unsigned{return c>='0'&&c<='9'?unsigned(c-'0'):c>='a'&&c<='f'?unsigned(c-'a'+10):255;};
    if(std::strlen(text)!=32)return id;
    for(unsigned i=0;i<16;++i){auto a=digit(text[i*2]),b=digit(text[i*2+1]);if(a>15||b>15)return Id{};id[i]=std::uint8_t(a*16+b);}
#endif
    return id;
}
HINSTANCE module_instance=nullptr;
constexpr UINT ActorMessage=WM_APP+0x457;
class NativeKernel final:public Kernel {
    Mapping* claim_view_=nullptr;HMODULE root_=nullptr,msctf_=nullptr;Claim claim_;
    HWND window_=nullptr;Handle stop_,output_,worker_,parent_;Runtime* runtime_=nullptr;
    volatile LONG stopping_=0,wake_pending_=0,status_fault_=0;Channel channel_;std::wstring window_class_;
    static LRESULT CALLBACK window_proc(HWND window,UINT message,WPARAM w,LPARAM l){
        auto self=reinterpret_cast<NativeKernel*>(GetWindowLongPtrW(window,GWLP_USERDATA));
        if(message==WM_NCCREATE){self=static_cast<NativeKernel*>(reinterpret_cast<CREATESTRUCTW*>(l)->lpCreateParams);SetWindowLongPtrW(window,GWLP_USERDATA,reinterpret_cast<LONG_PTR>(self));}
        if(self&&message==ActorMessage){InterlockedExchange(&self->wake_pending_,0);self->runtime_->actor_step();self->status(self->runtime_->phase());return 0;}
        return DefWindowProcW(window,message,w,l);
    }
    bool drain(){Frame f;while(runtime_->outgoing(f))if(!send_frame(channel_,f,GetTickCount64()+2000,false))return false;return true;}
    static DWORD WINAPI worker_proc(void* pointer){
        auto self=static_cast<NativeKernel*>(pointer);auto& channel=self->channel_;
        channel.parent=self->parent_.value;channel.stop=self->stop_.value;channel.output=self->output_.value;channel.context=self;channel.pump=[](void* p){auto k=static_cast<NativeKernel*>(p);return k->drain()&&!InterlockedCompareExchange(&k->stopping_,0,0);};
        channel.pipe=CreateFileW(self->claim_.pipe.c_str(),FILE_READ_DATA|FILE_WRITE_DATA|FILE_READ_ATTRIBUTES|FILE_WRITE_ATTRIBUTES|SYNCHRONIZE|READ_CONTROL,0,nullptr,OPEN_EXISTING,FILE_FLAG_OVERLAPPED,nullptr);
        if(channel.pipe==INVALID_HANDLE_VALUE){self->status(Phase::RetainedBlocked);self->runtime_->disconnect();return 1;}
        ULONG server=0;
        if(!GetNamedPipeServerProcessId(channel.pipe,&server)||server!=self->claim_.identity.parent||!self->peer_parent(self->claim_.identity)){CloseHandle(channel.pipe);channel.pipe=INVALID_HANDLE_VALUE;self->status(Phase::RetainedBlocked);self->runtime_->disconnect();return 1;}
        while(!InterlockedCompareExchange(&self->stopping_,0,0)){
            if(!self->drain())break;Frame frame;if(!receive_frame(channel,frame,0))break;
            if(!self->runtime_->receive(frame))break;
        }
        bool drained=self->drain();self->runtime_->disconnect();if(!drained)self->status(Phase::RetainedBlocked);
        if(channel.retained){self->status(Phase::RetainedBlocked);return 2;}
        if(channel.pipe!=INVALID_HANDLE_VALUE){CloseHandle(channel.pipe);channel.pipe=INVALID_HANDLE_VALUE;}return drained?0:1;
    }
public:
    bool open_claim(Claim& out,const Id& tag)override{
        std::uint64_t pc=0,tc=0;if(!process_created(GetCurrentProcess(),pc)||!thread_created(GetCurrentThread(),tc))return false;
        auto map=new(std::nothrow) Mapping;if(!map)return false;
        if(!map->open(claim_name(GetCurrentProcessId(),pc,GetCurrentThreadId(),tc),ClaimLimit)){delete map;return false;}
        auto bytes=static_cast<std::uint8_t*>(map->view);Claim c;auto length=u16(bytes+14);
        if(atomic_read(*reinterpret_cast<volatile LONG64*>(bytes))!=1||!decode_claim(bytes,length,c)||c.tag!=tag||c.build!=module_build()||
           c.identity.target!=GetCurrentProcessId()||c.identity.tid!=GetCurrentThreadId()||c.identity.target_created!=pc||c.identity.thread_created!=tc||
           !peer_process(c.identity.parent,c.identity.parent_created,c.identity.session)){delete map;return false;}
        parent_.value=OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION|SYNCHRONIZE,FALSE,c.identity.parent);if(!parent_.good()){delete map;return false;}
        claim_=c;out=std::move(c);claim_view_=map;status(Phase::ClaimHeld);return true;
    }
    bool root_hold()override{bool good=GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,reinterpret_cast<LPCWSTR>(&module_attached),&root_)!=FALSE;status(good?Phase::RootHeld:Phase::RetainedBlocked);return good;}
    bool dispatcher_start(Runtime* runtime)override{
        runtime_=runtime;stop_.value=CreateEventW(nullptr,TRUE,FALSE,nullptr);output_.value=CreateEventW(nullptr,FALSE,FALSE,nullptr);if(!stop_.good()||!output_.good())return false;
        window_class_=L"Pinfeather.IME.Dispatcher."+hex_id(claim_.helper);
        WNDCLASSEXW cls{};cls.cbSize=sizeof(cls);cls.lpfnWndProc=window_proc;cls.hInstance=module_instance;cls.lpszClassName=window_class_.c_str();
        if(!RegisterClassExW(&cls))return false;
        window_=CreateWindowExW(0,window_class_.c_str(),L"",0,0,0,0,0,HWND_MESSAGE,nullptr,module_instance,this);
        status(window_?Phase::DispatcherReady:Phase::RetainedBlocked);return window_!=nullptr;
    }
    bool worker_start(Runtime*)override{worker_.value=CreateThread(nullptr,0,worker_proc,this,0,nullptr);return worker_.good();}
    bool peer_parent(const Identity& i)override{return peer_process(i.parent,i.parent_created,i.session);}
    bool parent_alive()override{return parent_.good()&&WaitForSingleObject(parent_.value,0)==WAIT_TIMEOUT;}
    std::uint64_t now_ms()override{return GetTickCount64();}
    CellOwner* open_cell(const Claim& c,std::uint64_t binding)override{
        auto map=new(std::nothrow) Mapping;if(!map)return nullptr;
        if(!map->open(cell_name(c,binding),sizeof(Cell))||!match_cell(*static_cast<Cell*>(map->view),c,binding)){delete map;return nullptr;}return mapping_owner(map);
    }
    pf_tsf::Reader* make_reader(CellOwner* cell)override{
        wchar_t system[MAX_PATH],path[MAX_PATH];auto n=GetSystemDirectoryW(system,MAX_PATH);if(!n||n>=MAX_PATH)return nullptr;
        auto expected=std::wstring(system)+L"\\msctf.dll";
        if(!msctf_&&!GetModuleHandleExW(0,expected.c_str(),&msctf_))return nullptr;
        auto length=GetModuleFileNameW(msctf_,path,MAX_PATH);if(!length||length>=MAX_PATH||_wcsicmp(path,expected.c_str()))return nullptr;
        auto getter=reinterpret_cast<pf_tsf::GetThreadMgr>(GetProcAddress(msctf_,"TF_GetThreadMgr"));return getter?pf_tsf::Reader::create(getter,cell):nullptr;
    }
    bool wake_actor()override{
        if(InterlockedCompareExchange(&wake_pending_,1,0)!=0)return true;
        if(window_&&PostMessageW(window_,ActorMessage,0,0))return true;InterlockedExchange(&wake_pending_,0);return false;
    }
    void wake_worker()override{if(output_.good())SetEvent(output_.value);}
    void worker_stop()override{InterlockedExchange(&stopping_,1);if(stop_.good())SetEvent(stop_.value);}
    bool dispatcher_stop()override{
        if(window_){SetWindowLongPtrW(window_,GWLP_USERDATA,0);if(!DestroyWindow(window_))return false;window_=nullptr;}
        if(!window_class_.empty()){if(!UnregisterClassW(window_class_.c_str(),module_instance))return false;window_class_.clear();}return true;
    }
    void status(Phase phase)noexcept override{
        if(phase==Phase::RetainedBlocked)InterlockedExchange(&status_fault_,1);
        if(InterlockedCompareExchange(&status_fault_,0,0))phase=Phase::RetainedBlocked;
        if(claim_view_&&claim_view_->view)InterlockedExchange64(reinterpret_cast<volatile LONG64*>(static_cast<std::uint8_t*>(claim_view_->view)+4032),static_cast<LONG64>(phase));
    }
};
volatile LONG bootstrap_latch=0,bootstrap_message_id=0;NativeKernel* target_kernel=nullptr;Runtime* target_runtime=nullptr;
LRESULT next_hook(void*,int code,WPARAM w,LPARAM l){return CallNextHookEx(nullptr,code,w,l);}
void start_target(void*,const Id& tag){
    if(InterlockedCompareExchange(&bootstrap_latch,1,0)!=0)return;
    auto kernel=new(std::nothrow) NativeKernel;if(!kernel){InterlockedExchange(&bootstrap_latch,0);return;}
    auto runtime=new(std::nothrow) Runtime(*kernel);if(!runtime){delete kernel;InterlockedExchange(&bootstrap_latch,0);return;}
    bool ready=runtime->bootstrap(tag);
    kernel->status(runtime->phase());
    if(!ready&&runtime->phase()==Phase::Cold){delete runtime;delete kernel;InterlockedExchange(&bootstrap_latch,0);return;}
    target_kernel=kernel;target_runtime=runtime;InterlockedExchange(&bootstrap_latch,2);
}
#ifdef PF_TEST_FIXTURES
thread_local HookOps* hook_test_ops=nullptr;
#endif
}
void module_attached(HINSTANCE instance)noexcept{module_instance=instance;}
LRESULT hook_message(int code,WPARAM w,LPARAM l)noexcept{
    try{
        HookOps ops{nullptr,0,next_hook,start_target};
#ifdef PF_TEST_FIXTURES
        if(hook_test_ops)ops=*hook_test_ops;
#endif
        if(code<0)return ops.next(ops.context,code,w,l);
        if(code==HC_ACTION&&w==PM_REMOVE&&l){
            if(!ops.message){
                ops.message=UINT(InterlockedCompareExchange(&bootstrap_message_id,0,0));
                if(!ops.message){auto registered=RegisterWindowMessageW(L"Pinfeather.IME.Bootstrap.1");if(registered)InterlockedCompareExchange(&bootstrap_message_id,LONG(registered),0);ops.message=registered;}
            }
            auto message=reinterpret_cast<const MSG*>(l);
            if(ops.message&&message->message==ops.message&&!message->hwnd){Id tag;put64(tag.data(),static_cast<std::uint64_t>(message->wParam));put64(tag.data()+8,static_cast<std::uint64_t>(message->lParam));if(nonzero(tag))ops.start(ops.context,tag);}
        }
        return ops.next(ops.context,code,w,l);
    }catch(...){return CallNextHookEx(nullptr,code,w,l);}
}
#ifdef PF_TEST_FIXTURES
void test_hook_route(HookOps* ops)noexcept{hook_test_ops=ops;}
bool test_receive(Io& io,std::uint8_t* bytes,unsigned& size,void*& retained)noexcept{
    Channel channel;channel.io=&io;channel.pipe=reinterpret_cast<HANDLE>(1);Frame frame;
    bool good=receive_frame(channel,frame,io.now()+20)&&encode_frame(frame,bytes,size);
    retained=channel.retained;return good;
}
void test_release_completed(void* pointer)noexcept{
    auto flight=static_cast<Flight*>(pointer);while(flight){auto next=flight->next;delete flight;flight=next;}
}
bool test_send(Io& io,const std::uint8_t* bytes,unsigned size,void*& retained)noexcept{
    Channel channel;channel.io=&io;channel.pipe=reinterpret_cast<HANDLE>(1);Frame frame;
    bool good=decode_frame(bytes,size,frame)&&send_frame(channel,frame,io.now()+20);
    retained=channel.retained;return good;
}
#endif

namespace {
bool hash_file(HANDLE file,std::array<std::uint8_t,32>& hash){
    struct Hash {BCRYPT_ALG_HANDLE algorithm=nullptr;BCRYPT_HASH_HANDLE state=nullptr;std::vector<std::uint8_t> object;
        ~Hash(){if(state)BCryptDestroyHash(state);if(algorithm)BCryptCloseAlgorithmProvider(algorithm,0);}} context;
    DWORD object_size=0,result=0;
    if(BCryptOpenAlgorithmProvider(&context.algorithm,BCRYPT_SHA256_ALGORITHM,nullptr,0)<0)return false;
    bool good=false;
    if(BCryptGetProperty(context.algorithm,BCRYPT_OBJECT_LENGTH,reinterpret_cast<PUCHAR>(&object_size),sizeof(object_size),&result,0)>=0&&object_size<65536){
        context.object.resize(object_size);std::array<std::uint8_t,16384> data{};
        if(BCryptCreateHash(context.algorithm,&context.state,context.object.data(),object_size,nullptr,0,0)>=0){
            std::uint64_t total=0;DWORD count=0;good=true;
            for(;;){if(!ReadFile(file,data.data(),DWORD(data.size()),&count,nullptr)){good=false;break;}if(!count)break;
                total+=count;if(total>16*1024*1024||BCryptHashData(context.state,data.data(),count,0)<0){good=false;break;}}
            good=good&&total>0&&BCryptFinishHash(context.state,hash.data(),DWORD(hash.size()),0)>=0;
        }
    }return good;
}
}
class Parent {
public:
    ParentOptions options;ParentOps& ops;Parent* next=nullptr;Mapping claim;Handle file,target,thread,stop;Channel channel;
    HMODULE module=nullptr;HHOOK hook=nullptr;CellOwner* cell=nullptr;std::uint64_t binding=0,last_binding=0;
    SRWLOCK io=SRWLOCK_INIT,cell_lock=SRWLOCK_INIT;volatile LONG stopping=0,retiring_lease=0;
    Parent(const ParentOptions& o,ParentOps& operations):options(o),ops(operations){}
    bool initialize(std::uint32_t timeout){
        auto end=GetTickCount64()+std::min<std::uint32_t>(timeout,2000);auto& c=options.claim;auto& i=c.identity;std::uint64_t birth=0,tc=0;DWORD session=0;
        if(!timeout||i.parent!=GetCurrentProcessId()||!process_created(GetCurrentProcess(),birth)||birth!=i.parent_created||
           !ProcessIdToSessionId(i.parent,&session)||session!=i.session||!peer_process(i.target,i.target_created,i.session))return false;
        target.value=OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION|SYNCHRONIZE,FALSE,i.target);thread.value=OpenThread(THREAD_QUERY_LIMITED_INFORMATION,FALSE,i.tid);
        if(!target.good()||!thread.good()||GetProcessIdOfThread(thread.value)!=i.target||!thread_created(thread.value,tc)||tc!=i.thread_created)return false;
        wchar_t full[32768];auto n=GetFullPathNameW(options.dll_path.c_str(),32768,full,nullptr);
        if(!n||n>=32768||_wcsicmp(full,options.dll_path.c_str())||options.dll_path.rfind(L"\\\\",0)==0)return false;
        auto attributes=GetFileAttributesW(full);if(attributes==INVALID_FILE_ATTRIBUTES||attributes&(FILE_ATTRIBUTE_DIRECTORY|FILE_ATTRIBUTE_REPARSE_POINT))return false;
        file.value=CreateFileW(full,GENERIC_READ,FILE_SHARE_READ,nullptr,OPEN_EXISTING,FILE_FLAG_SEQUENTIAL_SCAN,nullptr);std::array<std::uint8_t,32> actual{};
        if(!file.good()||!hash_file(file.value,actual)||actual!=i.dll_hash)return false;
        if(!claim.create(claim_name(i.target,i.target_created,i.tid,i.thread_created),ClaimLimit))return false;
        Security security;if(!security.create(true))return false;
        channel.pipe=CreateNamedPipeW(c.pipe.c_str(),PIPE_ACCESS_DUPLEX|FILE_FLAG_FIRST_PIPE_INSTANCE|FILE_FLAG_OVERLAPPED,PIPE_TYPE_BYTE|PIPE_READMODE_BYTE|PIPE_WAIT|PIPE_REJECT_REMOTE_CLIENTS,1,MaxFrame,MaxFrame,2000,&security.attributes);
        stop.value=CreateEventW(nullptr,TRUE,FALSE,nullptr);if(channel.pipe==INVALID_HANDLE_VALUE||!stop.good())return false;
        channel.parent=target.value;channel.stop=stop.value;
        alignas(8) std::uint8_t bytes[ClaimLimit];unsigned size=ClaimLimit;if(!encode_claim(c,bytes,size))return false;
        std::memcpy(static_cast<std::uint8_t*>(claim.view)+8,bytes+8,size-8);InterlockedExchange64(static_cast<volatile LONG64*>(claim.view),1);
        module=LoadLibraryExW(full,nullptr,LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR|LOAD_LIBRARY_SEARCH_SYSTEM32);if(!module)return false;
        auto callback=reinterpret_cast<HOOKPROC>(GetProcAddress(module,"PinfeatherImeGetMsgProc"));if(!callback)return false;
        auto connect=new(std::nothrow) Flight(win_io());if(!connect||!connect->event){delete connect;return false;}connect->ov.hEvent=connect->event;
        bool pending=false;
        if(!ConnectNamedPipe(channel.pipe,&connect->ov)){auto error=GetLastError();if(error==ERROR_IO_PENDING)pending=true;else if(error!=ERROR_PIPE_CONNECTED){delete connect;return false;}}
        hook=SetWindowsHookExW(WH_GETMESSAGE,callback,module,i.tid);
        UINT message=RegisterWindowMessageW(L"Pinfeather.IME.Bootstrap.1");
        if(!hook||!message||!PostThreadMessageW(i.tid,message,WPARAM(u64(c.tag.data())),LPARAM(u64(c.tag.data()+8)))){if(pending)finish_cancel(channel,connect);else delete connect;return false;}
        if(pending){auto now=GetTickCount64();HANDLE handles[]={connect->event,target.value,stop.value};auto result=now<end?WaitForMultipleObjects(3,handles,FALSE,DWORD(end-now)):WAIT_TIMEOUT;
            DWORD count=0;if(result!=WAIT_OBJECT_0||!GetOverlappedResult(channel.pipe,&connect->ov,&count,FALSE))return finish_cancel(channel,connect);}
        delete connect;ULONG client=0;
        return GetNamedPipeClientProcessId(channel.pipe,&client)&&client==i.target&&peer_process(client,i.target_created,i.session)&&GetTickCount64()<end;
    }
};
namespace {
SRWLOCK parent_roots_lock=SRWLOCK_INIT;Parent* parent_roots=nullptr;
class WinParentOps final:public ParentOps {
public:
    void signal(HANDLE h)override{SetEvent(h);}
    void cancel(HANDLE h)override{CancelIoEx(h,nullptr);}
    void close(HANDLE h)override{CloseHandle(h);}
    bool unhook(HHOOK h)override{return UnhookWindowsHookEx(h)!=FALSE;}
};
ParentOps& win_parent_ops(){static WinParentOps ops;return ops;}
bool complete_parent_io(Parent* p,bool good)noexcept{
    ReleaseSRWLockExclusive(&p->io);
    if(!good||InterlockedCompareExchange(&p->stopping,0,0))parent_retire(p);
    return good&&!InterlockedCompareExchange(&p->stopping,0,0);
}
}
Parent* open_parent(const ParentOptions& options,std::uint32_t timeout)noexcept{
    Parent* parent=nullptr;
    try{
        parent=new(std::nothrow) Parent(options,win_parent_ops());if(!parent)return nullptr;
        // Roots are retained even after an unconfirmed bootstrap, never silently reused.
        AcquireSRWLockExclusive(&parent_roots_lock);parent->next=parent_roots;parent_roots=parent;ReleaseSRWLockExclusive(&parent_roots_lock);
        if(!parent->initialize(timeout)){parent_retire(parent);return nullptr;}return parent;
    }catch(...){if(parent)parent_retire(parent);return nullptr;}
}
CellOwner* parent_cell(Parent* p,std::uint64_t binding)noexcept{
    if(!p)return nullptr;AcquireSRWLockExclusive(&p->cell_lock);
    auto cell=p->binding==binding?p->cell:nullptr;if(cell)cell->retain();ReleaseSRWLockExclusive(&p->cell_lock);return cell;
}
bool parent_exchange(Parent* p,const std::uint8_t* input,unsigned in_size,std::uint8_t* output,unsigned& out_size,std::uint32_t timeout)noexcept{
    if(!p||!timeout||timeout>3000||InterlockedCompareExchange(&p->stopping,0,0)||!TryAcquireSRWLockExclusive(&p->io))return false;
    if(InterlockedCompareExchange(&p->stopping,0,0))return complete_parent_io(p,false);
    bool good=false;auto end=GetTickCount64()+timeout;
    try{
        Frame command;
        if(in_size){
            if(!decode_frame(input,in_size,command)||command.helper!=p->options.claim.helper||command.build!=p->options.claim.build)throw 0;
            if(command.kind==Kind::Bind){
                if(p->cell||command.binding<=p->last_binding)throw 0;
                auto map=new(std::nothrow) Mapping;if(!map)throw 0;
                if(!map->create(cell_name(p->options.claim,command.binding),sizeof(Cell))){delete map;throw 0;}
                initialize_cell(*static_cast<Cell*>(map->view),p->options.claim,command.binding);MemoryBarrier();
                auto owner=mapping_owner(map);if(!owner)throw 0;
                AcquireSRWLockExclusive(&p->cell_lock);if(InterlockedCompareExchange(&p->stopping,0,0))owner->cancel();p->cell=owner;p->binding=command.binding;ReleaseSRWLockExclusive(&p->cell_lock);p->last_binding=command.binding;
            }
            if(!send_frame(p->channel,command,end))throw 0;
        }
        if(output){
            Frame reply;if(!receive_frame(p->channel,reply,end)||!encode_frame(reply,output,out_size))throw 0;
            if(reply.helper==p->options.claim.helper&&reply.build==p->options.claim.build&&reply.kind==Kind::LeaseStopped&&reply.binding==p->binding&&reply.reason==0&&reply.size==8&&u32(reply.payload.data())==3){AcquireSRWLockExclusive(&p->cell_lock);auto old=p->cell;p->cell=nullptr;p->binding=0;ReleaseSRWLockExclusive(&p->cell_lock);if(old)old->release();}
        }good=true;
    }catch(...){if(p->cell)p->cell->stop();}
    return complete_parent_io(p,good);
}
void parent_retire(Parent* p)noexcept{
    if(!p)return;InterlockedExchange(&p->stopping,1);if(p->stop.good())p->ops.signal(p->stop.value);
    AcquireSRWLockExclusive(&p->cell_lock);auto current=p->cell;if(current)current->retain();ReleaseSRWLockExclusive(&p->cell_lock);
    if(current){current->cancel();current->release();}
    // An in-flight owner observes stop and hands retirement back on either result.
    // Only an idle IO lane may detach the handle; disposal stays outside the locks.
    HANDLE pipe=INVALID_HANDLE_VALUE;CellOwner* cell=nullptr;
    if(TryAcquireSRWLockExclusive(&p->io)){
        pipe=std::exchange(p->channel.pipe,INVALID_HANDLE_VALUE);
        AcquireSRWLockExclusive(&p->cell_lock);cell=p->cell;p->cell=nullptr;p->binding=0;ReleaseSRWLockExclusive(&p->cell_lock);
        ReleaseSRWLockExclusive(&p->io);
    }
    if(pipe!=INVALID_HANDLE_VALUE){p->ops.cancel(pipe);p->ops.close(pipe);}
    if(cell)cell->release();
    auto hook=static_cast<HHOOK>(InterlockedExchangePointer(reinterpret_cast<PVOID volatile*>(&p->hook),nullptr));
    if(hook&&!p->ops.unhook(hook))InterlockedCompareExchangePointer(reinterpret_cast<PVOID volatile*>(&p->hook),hook,nullptr);
    // No FreeLibrary, claim replacement, forced process exit or uncertain IO disposal.
}
namespace {
struct RetireLease {Parent* parent;std::uint64_t binding;};
DWORD WINAPI retire_lease_proc(void* opaque){
    auto job=static_cast<RetireLease*>(opaque);auto p=job->parent;auto binding=job->binding;delete job;
    Frame f;f.kind=Kind::StopLease;f.helper=p->options.claim.helper;f.build=p->options.claim.build;f.binding=binding;
    std::uint8_t input[MaxFrame],output[MaxFrame];unsigned size=MaxFrame;bool acknowledged=false;
    auto end=GetTickCount64()+2000;
    if(encode_frame(f,input,size))for(unsigned n=0;n<8;++n){
        auto now=GetTickCount64();if(now>=end)break;unsigned out_size=MaxFrame;
        if(!parent_exchange(p,n?nullptr:input,n?0:size,output,out_size,unsigned(end-now)))break;
        Frame ack;if(!decode_frame(output,out_size,ack))break;
        if(ack.helper==p->options.claim.helper&&ack.build==p->options.claim.build&&ack.kind==Kind::LeaseStopped&&ack.binding==binding&&ack.reason==0&&ack.size==8&&u32(ack.payload.data())==3){acknowledged=true;break;}
    }
    if(!acknowledged)parent_retire(p);InterlockedExchange(&p->retiring_lease,0);return acknowledged?0:1;
}
}
bool parent_ready(Parent* p)noexcept{
    if(!p||InterlockedCompareExchange(&p->stopping,0,0)||InterlockedCompareExchange(&p->retiring_lease,0,0)||!TryAcquireSRWLockExclusive(&p->cell_lock))return false;
    bool ready=!p->cell;ReleaseSRWLockExclusive(&p->cell_lock);return ready;
}
void parent_stop_lease(Parent* p,std::uint64_t binding)noexcept{
    if(!p)return;auto owner=parent_cell(p,binding);if(owner){owner->cancel();owner->release();}
    if(InterlockedCompareExchange(&p->retiring_lease,1,0)!=0)return;
    auto job=new(std::nothrow) RetireLease{p,binding};if(!job){InterlockedExchange(&p->retiring_lease,0);parent_retire(p);return;}
    Handle worker(CreateThread(nullptr,0,retire_lease_proc,job,0,nullptr));
    if(!worker.good()){delete job;InterlockedExchange(&p->retiring_lease,0);parent_retire(p);}
}
#ifdef PF_TEST_FIXTURES
Parent* test_parent(ParentOps& ops,CellOwner* cell){
    auto p=new Parent(ParentOptions{},ops);p->channel.pipe=reinterpret_cast<HANDLE>(1);
    p->stop.value=reinterpret_cast<HANDLE>(2);p->hook=reinterpret_cast<HHOOK>(3);
    p->cell=cell;cell->retain();p->binding=2;return p;
}
bool test_parent_hold_io(Parent* p)noexcept{return TryAcquireSRWLockExclusive(&p->io)!=FALSE;}
bool test_parent_handoff(Parent* p,bool good)noexcept{return complete_parent_io(p,good);}
bool test_parent_pipe_open(Parent* p)noexcept{return p->channel.pipe!=INVALID_HANDLE_VALUE;}
bool test_parent_locks_available(Parent* p)noexcept{
    if(!TryAcquireSRWLockExclusive(&p->io))return false;
    bool good=TryAcquireSRWLockExclusive(&p->cell_lock)!=FALSE;
    if(good)ReleaseSRWLockExclusive(&p->cell_lock);ReleaseSRWLockExclusive(&p->io);return good;
}
void test_parent_destroy(Parent* p)noexcept{
    if(p->cell)p->cell->release();p->cell=nullptr;p->channel.pipe=INVALID_HANDLE_VALUE;
    p->stop.value=nullptr;p->hook=nullptr;delete p;
}
#endif
}
extern "C" void pf_ime_cell_retain(void* p){if(p)static_cast<pf_ime::CellOwner*>(p)->retain();}
extern "C" void pf_ime_cell_release(void* p){if(p)static_cast<pf_ime::CellOwner*>(p)->release();}
extern "C" std::uint64_t pf_ime_cell_current(void* p){return p?static_cast<pf_ime::CellOwner*>(p)->version():0;}
extern "C" std::uint64_t pf_ime_cell_context(void* p){return p?static_cast<pf_ime::CellOwner*>(p)->context():0;}
extern "C" void pf_ime_cell_cancel(void* p){if(p)static_cast<pf_ime::CellOwner*>(p)->cancel();}
extern "C" bool pf_ime_parent_exchange(void* p,const std::uint8_t* in,unsigned size,std::uint8_t* out,unsigned* out_size,unsigned timeout){return out_size&&pf_ime::parent_exchange(static_cast<pf_ime::Parent*>(p),in,size,out,*out_size,timeout);}
extern "C" void* pf_ime_parent_cell(void* p,std::uint64_t binding){return pf_ime::parent_cell(static_cast<pf_ime::Parent*>(p),binding);}
extern "C" void pf_ime_parent_retire(void* p){pf_ime::parent_retire(static_cast<pf_ime::Parent*>(p));}
extern "C" bool pf_ime_parent_ready(void* p){return pf_ime::parent_ready(static_cast<pf_ime::Parent*>(p));}
extern "C" void pf_ime_parent_stop_lease(void* p,std::uint64_t binding){pf_ime::parent_stop_lease(static_cast<pf_ime::Parent*>(p),binding);}
