#pragma once
#include "native_ime_tsf.h"
#include <cstddef>
#include <array>
#include <string>

namespace pf_ime {
constexpr std::uint32_t WireMagic=0x314d4950,ClaimMagic=0x31434650,CellMagic=0x31564650;
constexpr unsigned HeaderSize=128,MaxFrame=4096,ClaimLimit=4096;
enum class Kind:std::uint16_t{Hello=1,HelloAck,Bind,Bound,Snapshot,Result,Invalidate,StopLease,LeaseStopped,StopService,ServiceRetired};
enum Reason:std::uint32_t{None,Composing,Unknown,Changed,Cancelled,Deadline,Protocol,Retained,Overload,PeerLost,BindingGone,BootstrapUnconfirmed,Unsupported,Busy,Permission,ReadFailure};
using Id=std::array<std::uint8_t,16>;
struct Identity {
    std::uint32_t parent=0,target=0,tid=0,session=0;
    std::uint64_t parent_created=0,target_created=0,thread_created=0;
    std::array<std::uint8_t,32> nonce{},dll_hash{};
};
struct Claim {Id build{},helper{},tag{};Identity identity;std::wstring pipe,map_namespace;};
struct Frame {
    Kind kind=Kind::Invalidate;Id helper{},build{},subject{};
    std::uint64_t binding=0,publication=0,request=0,version=0,context=0;
    std::uint32_t stage=0,state=0,reason=0,remaining_ms=0,size=0;
    std::array<std::uint8_t,MaxFrame-HeaderSize> payload{};
    std::uint64_t local_deadline=0; // Never serialized; receiver's monotonic clock.
};
bool encode_frame(const Frame&,std::uint8_t*,unsigned&) noexcept;
bool decode_frame(const std::uint8_t*,unsigned,Frame&) noexcept;
bool encode_claim(const Claim&,std::uint8_t*,unsigned&) noexcept;
bool decode_claim(const std::uint8_t*,unsigned,Claim&) noexcept;
void encode_identity(const Identity&,std::uint8_t*) noexcept;
bool same_identity(const Identity&,const std::uint8_t*,unsigned) noexcept;
std::wstring claim_name(std::uint32_t pid,std::uint64_t created,std::uint32_t tid,std::uint64_t thread_created);
std::wstring cell_name(const Claim&,std::uint64_t binding);

struct alignas(8) Cell {
    std::uint32_t magic;std::uint16_t schema,length;Id build,helper;std::uint64_t binding;
    std::uint32_t pid,tid;std::uint64_t created,thread_created;
    volatile LONG64 version,cancel,context;std::uint8_t reserved[32];
};
static_assert(sizeof(void*)==8&&sizeof(Cell)==128&&alignof(Cell)==8);
static_assert(offsetof(Cell,version)==72&&offsetof(Cell,cancel)==80&&offsetof(Cell,context)==88);
void initialize_cell(Cell&,const Claim&,std::uint64_t) noexcept;
bool match_cell(const Cell&,const Claim&,std::uint64_t) noexcept;
class CellOwner final:public pf_tsf::Revocation {
    volatile LONG refs_=1;Cell* cell_;void* resource_;void(*dispose_)(void*,Cell*);
    void* notify_context_=nullptr;void(*notify_)(void*)=nullptr;
    ~CellOwner()override;
public:
    CellOwner(Cell* cell,void* resource,void(*dispose)(void*,Cell*)):cell_(cell),resource_(resource),dispose_(dispose){}
    void retain() noexcept override;void release() noexcept override;
    std::uint64_t version()const noexcept override;std::uint64_t context()const noexcept override;
    void dirty(bool structure)noexcept override;void stop()noexcept override;void cancel()noexcept;
    void notify()noexcept override{if(notify_)notify_(notify_context_);}
    Cell* storage()const noexcept{return cell_;}
    void notify_with(void* context,void(*notify)(void*))noexcept{notify_context_=context;notify_=notify;}
#ifdef PF_TEST_FIXTURES
    void test_version(std::uint64_t value)noexcept override;
#endif
};

// SPSC: producer publishes a fully copied slot before moving head. No COM or IO.
class Queue {
    std::array<Frame,9> slots_{};mutable volatile LONG head_=0,tail_=0;
public:
    bool push(const Frame&) noexcept;bool pop(Frame&) noexcept;
};
enum class Phase:unsigned{Cold,Starting,ClaimHeld,RootHeld,DispatcherReady,Authenticated,Observing,Idle,Stopping,RetainedBlocked,Retired};
class Runtime;
class Kernel {
public:
    virtual bool open_claim(Claim&,const Id& tag)=0;
    virtual bool root_hold()=0;
    virtual bool dispatcher_start(Runtime*)=0;
    virtual bool worker_start(Runtime*)=0;
    virtual bool peer_parent(const Identity&)=0;
    virtual bool parent_alive()=0;
    virtual std::uint64_t now_ms()=0;
    virtual CellOwner* open_cell(const Claim&,std::uint64_t)=0;
    virtual pf_tsf::Reader* make_reader(CellOwner*)=0;
    virtual bool wake_actor()=0;
    virtual void wake_worker()=0;
    virtual void status(Phase)noexcept{}
    virtual bool dispatcher_stop()=0;
    virtual void worker_stop()=0;
    virtual ~Kernel()=default;
};
class Runtime {
    Kernel& kernel_;Claim claim_;Phase phase_=Phase::Cold;Queue input_,output_;
    CellOwner* cell_=nullptr;pf_tsf::Reader* core_=nullptr;
    SRWLOCK cell_lock_=SRWLOCK_INIT;CellOwner* shared_cell_=nullptr;
    std::uint64_t binding_=0,last_binding_=0,sequence_=0,published_version_=0;
    volatile LONG64 active_binding_=0,stopped_binding_=0;
    volatile LONG peer_=0,snapshot_pending_=0,failed_=0;
    bool in_actor_=false;
    Frame base(Kind)const noexcept;bool publish(Frame&)noexcept;bool stop_lease()noexcept;
    void fault()noexcept;void handle(const Frame&)noexcept;void flush_dirty()noexcept;
public:
    explicit Runtime(Kernel& k):kernel_(k){}
    ~Runtime();
    bool bootstrap(const Id&)noexcept;
    bool receive(const Frame&)noexcept;
    void actor_step()noexcept;
    bool outgoing(Frame& out)noexcept{return output_.pop(out);}
    void disconnect()noexcept;
    Phase phase()const noexcept{return phase_;}
    const Claim& claim()const noexcept{return claim_;}
};

// Entry uses a POD route; test injection is absent from the production DLL.
LRESULT hook_message(int,WPARAM,LPARAM) noexcept;
void module_attached(HINSTANCE) noexcept;
struct HookOps {void* context;UINT message;LRESULT(*next)(void*,int,WPARAM,LPARAM);void(*start)(void*,const Id&);};
// The same bounded IO loop uses real Win32 in a live service and memory-only
// operations in tests. No state-machine decisions live in this adapter.
class Io {
public:
    virtual HANDLE event()=0;virtual void close(HANDLE)=0;virtual DWORD error()=0;
    virtual BOOL read(HANDLE,void*,DWORD,DWORD*,OVERLAPPED*)=0;
    virtual BOOL write(HANDLE,const void*,DWORD,DWORD*,OVERLAPPED*)=0;
    virtual DWORD wait(DWORD,const HANDLE*,DWORD)=0;
    virtual BOOL result(HANDLE,OVERLAPPED*,DWORD*)=0;
    virtual void cancel(HANDLE,OVERLAPPED*)=0;
    virtual std::uint64_t now()=0;virtual ~Io()=default;
};

struct ParentOptions {Claim claim;std::wstring dll_path;};
class ParentOps {
public:
    virtual void signal(HANDLE)=0;virtual void cancel(HANDLE)=0;
    virtual void close(HANDLE)=0;virtual bool unhook(HHOOK)=0;
    virtual ~ParentOps()=default;
};
class Parent;
Parent* open_parent(const ParentOptions&,std::uint32_t timeout_ms)noexcept;
bool parent_exchange(Parent*,const std::uint8_t*,unsigned,std::uint8_t*,unsigned&,std::uint32_t)noexcept;
CellOwner* parent_cell(Parent*,std::uint64_t)noexcept;
void parent_retire(Parent*)noexcept;

#ifdef PF_TEST_FIXTURES
extern "C" pf_tsf::Reader* pf_tsf_fixture_reader(void*,pf_tsf::Revocation*);
extern "C" void* pf_tsf_fixture_create(unsigned);
extern "C" bool pf_tsf_fixture_destroy(void*);
extern "C" void pf_tsf_fixture_event(void*,unsigned);
extern "C" void pf_tsf_fixture_fail_stop(void*,bool);
void test_hook_route(HookOps*)noexcept;
bool test_receive(Io&,std::uint8_t*,unsigned&,void*&)noexcept;
bool test_send(Io&,const std::uint8_t*,unsigned,void*&)noexcept;
void test_release_completed(void*)noexcept;
Parent* test_parent(ParentOps&,CellOwner*);
bool test_parent_hold_io(Parent*)noexcept;
bool test_parent_handoff(Parent*,bool)noexcept;
bool test_parent_pipe_open(Parent*)noexcept;
bool test_parent_locks_available(Parent*)noexcept;
void test_parent_destroy(Parent*)noexcept;
#endif
}

extern "C" {
void pf_ime_cell_retain(void*);void pf_ime_cell_release(void*);
std::uint64_t pf_ime_cell_current(void*);std::uint64_t pf_ime_cell_context(void*);void pf_ime_cell_cancel(void*);
}
