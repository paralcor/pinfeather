#pragma once
#include <array>
#include <cstddef>
#include <cstdint>
#include <optional>
#include <vector>

namespace cap_target {
// Existing pf_target ABI. ime is unused by this metadata reader.
struct Observation {
    std::uint64_t window=0,focus=0,created=0;
    std::uint32_t pid=0,tid=0,normal=0,desktop=0,editable=0,ime=0,count=0;
    std::int32_t control[64]{};
};
static_assert(sizeof(Observation)==312 && alignof(Observation)==8);
static_assert(offsetof(Observation,pid)==24 && offsetof(Observation,count)==48 && offsetof(Observation,control)==52);
enum class Failure:unsigned {None,NativeRead,NativeIdentity,Permission,Desktop,ComInitialize,Automation,FocusedElement,Pid,Type,Focus,Password,Enabled,ReadOnly,RuntimeId,ElementChanged,NativeChanged,Exception,Foreground,ThreadIdentity,ProcessIdentity,EdgeVersion};
inline const char* reason_name(Failure reason) {
    switch(reason) {
    case Failure::None:return "none";case Failure::NativeRead:return "native_read";case Failure::NativeIdentity:return "native_identity";
    case Failure::Permission:return "permission";case Failure::Desktop:return "desktop";case Failure::ComInitialize:return "com_initialize";
    case Failure::Automation:return "automation";case Failure::FocusedElement:return "focused_element";case Failure::Pid:return "element_pid";
    case Failure::Type:return "control_type";case Failure::Focus:return "has_focus";case Failure::Password:return "password";
    case Failure::Enabled:return "enabled";case Failure::ReadOnly:return "read_only";case Failure::RuntimeId:return "runtime_id";
    case Failure::ElementChanged:return "element_changed";case Failure::NativeChanged:return "native_changed";case Failure::Exception:return "exception";
    case Failure::Foreground:return "foreground";case Failure::ThreadIdentity:return "thread_identity";case Failure::ProcessIdentity:return "process_identity";
    case Failure::EdgeVersion:return "edge_version";default:return "unknown";
    }
}
enum class Property {Pid,Type,Focus,Password,Enabled,ReadOnly};
constexpr std::int32_t EditType=50004;
inline bool metadata_succeeded(std::int32_t hr)noexcept{return hr==0;}
inline bool apartment_succeeded(std::int32_t hr)noexcept{return hr==0||hr==1;}
struct PropertyRead {
    std::int32_t hresult=0,value=0;
};
struct ControlTypeFailure {
    std::optional<std::uint32_t> hresult;
    std::optional<std::int32_t> value;
};
struct FailureDetail {
    Failure reason=Failure::None;
    ControlTypeFailure control_type;
};
struct RuntimeId {
    unsigned dimensions=0,element_bytes=0,type=0;
    std::int64_t lower=0,upper=-1;
    std::vector<std::int32_t> values;
};
inline bool valid_shape(const RuntimeId& id) {
    return id.dimensions==1 && id.element_bytes==4 && id.type==3 && id.lower>=INT32_MIN && id.upper<=INT32_MAX && id.upper>=id.lower && id.upper-id.lower<64;
}
class Ops {
public:
    virtual bool native(Observation&)=0;
    virtual Failure begin()=0;
    virtual PropertyRead property(Property)=0;
    virtual bool runtime_id(RuntimeId&)=0;
    virtual bool same_focused_element()=0;
    virtual void finish() noexcept=0;
    virtual ~Ops()=default;
};
bool read(Ops&,const Observation& expected,Observation&,FailureDetail&) noexcept;
#ifndef PF_CAPABILITY_TARGET_TESTS
bool capture(const Observation& expected,Observation&,FailureDetail&) noexcept;
#endif
}
