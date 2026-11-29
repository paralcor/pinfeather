#include "capability_target.h"
#include <algorithm>

namespace cap_target {
namespace {
bool identity(const Observation& a,const Observation& b) {
    return a.window==b.window && a.focus==b.focus && a.created==b.created && a.pid==b.pid && a.tid==b.tid;
}
}
bool read(Ops& ops,const Observation& expected,Observation& out,FailureDetail& failure) noexcept {
    out={};failure={};
    auto reject=[&](Failure reason){failure.reason=reason;return false;};
    try {
        if(!expected.window||!expected.focus||!expected.created||!expected.pid||!expected.tid)return reject(Failure::NativeIdentity);
        Observation before{},after{};
        if(!ops.native(before))return reject(Failure::NativeRead);
        if(!identity(before,expected))return reject(Failure::NativeIdentity);
        if(before.normal!=1)return reject(Failure::Permission);
        if(before.desktop!=1)return reject(Failure::Desktop);
        RuntimeId id;
        {
            struct Finish{Ops& ops;~Finish(){ops.finish();}} finish{ops};
            auto begin=ops.begin();if(begin!=Failure::None)return reject(begin);
            const Property properties[]={Property::Pid,Property::Type,Property::Focus,Property::Password,Property::Enabled,Property::ReadOnly};
            const Failure reasons[]={Failure::Pid,Failure::Type,Failure::Focus,Failure::Password,Failure::Enabled,Failure::ReadOnly};
            for(unsigned i=0;i<std::size(properties);++i){
                const auto property=ops.property(properties[i]);const auto value=property.value;
                if(!metadata_succeeded(property.hresult)){
                    if(i==1)failure.control_type.hresult=std::uint32_t(property.hresult);
                    return reject(reasons[i]);
                }
                if(i==0){if(value<=0||std::uint32_t(value)!=expected.pid)return reject(reasons[i]);}
                else if(i==1){if(value!=EditType){failure.control_type={0,value};return reject(reasons[i]);}}
                else if(value!=((i==2||i==4)?1:0))return reject(reasons[i]);
            }
            if(!ops.runtime_id(id)||!valid_shape(id)||id.values.size()!=std::uint64_t(id.upper-id.lower+1))return reject(Failure::RuntimeId);
            if(!ops.same_focused_element())return reject(Failure::ElementChanged);
        }
        // COM release/uninitialize may reenter; perform the native recheck after it.
        if(!ops.native(after)||!identity(after,expected)||after.normal!=1||after.desktop!=1)return reject(Failure::NativeChanged);
        out=before;out.editable=1;out.ime=0;out.count=unsigned(id.values.size());
        std::fill(std::begin(out.control),std::end(out.control),0);
        std::copy(id.values.begin(),id.values.end(),out.control);
        return true;
    } catch(...) {out={};failure={};return reject(Failure::Exception);}
}
}

#ifndef PF_CAPABILITY_TARGET_TESTS
#define NOMINMAX
#include <windows.h>
#include <uiautomation.h>
namespace cap_target {
extern "C" bool pf_target(Observation*);
namespace {
static_assert(UIA_EditControlTypeId==EditType && VT_I4==3 && sizeof(LONG)==4 && S_OK==0 && S_FALSE==1);
template<class T>class Com {
    T* value_=nullptr;
public:
    ~Com(){reset();}
    T* get()const{return value_;}
    T* operator->()const{return value_;}
    T** put(){reset();return &value_;}
    void reset()noexcept{if(value_)value_->Release();value_=nullptr;}
};
class Native final:public Ops {
    bool initialized_=false;
    Com<IUIAutomation> automation_;
    Com<IUIAutomationElement> focused_;
public:
    ~Native()override{finish();}
    bool native(Observation& out)override{return pf_target(&out);}
    Failure begin()override {
        auto hr=CoInitializeEx(nullptr,COINIT_MULTITHREADED);
        if(!apartment_succeeded(hr))return Failure::ComInitialize;
        initialized_=true;
        hr=CoCreateInstance(CLSID_CUIAutomation,nullptr,CLSCTX_INPROC_SERVER,IID_PPV_ARGS(automation_.put()));
        if(!metadata_succeeded(hr)||!automation_.get())return Failure::Automation;
        hr=automation_->GetFocusedElement(focused_.put());
        return metadata_succeeded(hr)&&focused_.get()?Failure::None:Failure::FocusedElement;
    }
    PropertyRead property(Property property)override {
        if(!focused_.get())return {std::int32_t(E_FAIL),0};
        std::int32_t value=0;
        int integer=0;BOOL boolean=FALSE;HRESULT hr=E_FAIL;
        switch(property){
        case Property::Pid:hr=focused_->get_CurrentProcessId(&integer);value=integer;break;
        case Property::Type:hr=focused_->get_CurrentControlType(&integer);value=integer;break;
        case Property::Focus:hr=focused_->get_CurrentHasKeyboardFocus(&boolean);value=boolean;break;
        case Property::Password:hr=focused_->get_CurrentIsPassword(&boolean);value=boolean;break;
        case Property::Enabled:hr=focused_->get_CurrentIsEnabled(&boolean);value=boolean;break;
        case Property::ReadOnly:{
            Com<IUIAutomationValuePattern> pattern;
            hr=focused_->GetCurrentPatternAs(UIA_ValuePatternId,IID_PPV_ARGS(pattern.put()));
            if(!metadata_succeeded(hr)||!pattern.get())return {std::int32_t(metadata_succeeded(hr)?E_NOINTERFACE:hr),0};
            hr=pattern->get_CurrentIsReadOnly(&boolean);value=boolean;break;
        }
        default:return {std::int32_t(E_FAIL),0};
        }
        return {std::int32_t(hr),value};
    }
    bool runtime_id(RuntimeId& out)override {
        struct Array{SAFEARRAY* value=nullptr;~Array(){if(value)SafeArrayDestroy(value);}} id;
        if(!focused_.get()||!metadata_succeeded(focused_->GetRuntimeId(&id.value))||!id.value)return false;
        RuntimeId value;value.dimensions=SafeArrayGetDim(id.value);value.element_bytes=SafeArrayGetElemsize(id.value);
        VARTYPE type=VT_EMPTY;LONG lower=0,upper=-1;
        if(!metadata_succeeded(SafeArrayGetVartype(id.value,&type))||!metadata_succeeded(SafeArrayGetLBound(id.value,1,&lower))||!metadata_succeeded(SafeArrayGetUBound(id.value,1,&upper)))return false;
        value.type=type;value.lower=lower;value.upper=upper;
        if(!valid_shape(value))return false;
        value.values.reserve(unsigned(value.upper-value.lower+1));
        for(std::int64_t index=value.lower;index<=value.upper;++index){
            LONG at=LONG(index),entry=0;if(!metadata_succeeded(SafeArrayGetElement(id.value,&at,&entry)))return false;
            value.values.push_back(entry);
        }
        out=std::move(value);return true;
    }
    bool same_focused_element()override {
        Com<IUIAutomationElement> after;BOOL same=FALSE,focus=FALSE;
        return automation_.get()&&focused_.get()&&metadata_succeeded(automation_->GetFocusedElement(after.put()))&&after.get()&&
            metadata_succeeded(automation_->CompareElements(focused_.get(),after.get(),&same))&&same==TRUE&&
            metadata_succeeded(after->get_CurrentHasKeyboardFocus(&focus))&&focus==TRUE;
    }
    void finish()noexcept override {
        focused_.reset();automation_.reset();
        if(initialized_){initialized_=false;CoUninitialize();}
    }
};
}
bool capture(const Observation& expected,Observation& out,FailureDetail& failure) noexcept {
    Native native;return read(native,expected,out,failure);
}
}
#endif
