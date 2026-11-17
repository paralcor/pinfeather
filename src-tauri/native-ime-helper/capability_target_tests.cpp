#define PF_CAPABILITY_TARGET_TESTS
#include "capability_target.cpp"
#include <cstdio>
#include <stdexcept>
#include <string>

namespace {
using namespace cap_target;
void check(bool value,const char* reason){if(!value)throw std::runtime_error(reason);}
Observation expected(){Observation o;o.window=10;o.focus=11;o.created=12;o.pid=13;o.tid=14;return o;}
class Fake:public Ops {
public:
    Observation first=expected(),last=expected();
    bool native_ok=true,property_ok=true,id_ok=true,same=true,throws=false,change_on_finish=false;
    bool multiline=false,old_textedit_available=false;
    Failure start=Failure::None;
    unsigned natives=0,begins=0,finishes=0,ids=0,compares=0;
    std::array<std::int32_t,6> values{13,EditType,1,0,1,0};
    std::array<std::int32_t,6> hresults{};
    std::vector<Property> queries;
    RuntimeId id;
    Fake(){first.normal=last.normal=1;first.desktop=last.desktop=1;first.ime=last.ime=2;id.dimensions=1;id.element_bytes=4;id.type=3;id.lower=4;id.upper=5;id.values={100,200};}
    bool native(Observation& out)override{out=++natives==1?first:last;return native_ok;}
    Failure begin()override{++begins;return start;}
    PropertyRead property(Property p)override{queries.push_back(p);if(throws)throw std::runtime_error("fake property error");return {property_ok?hresults[unsigned(p)]:std::int32_t(0x80004005u),values[unsigned(p)]};}
    bool runtime_id(RuntimeId& out)override{++ids;out=id;return id_ok;}
    bool same_focused_element()override{++compares;return same;}
    void finish()noexcept override{++finishes;if(change_on_finish)++last.focus;}
};
void single_line(){Fake f;Observation out;FailureDetail why;check(read(f,expected(),out,why),"single-line Edit requires neither multiline nor TextEdit ranges");check(out.editable==1&&out.ime==0&&out.count==2&&out.control[0]==100&&out.control[1]==200&&why.reason==Failure::None,"metadata cannot produce an IME candidate");}
void multi_line(){Fake f;f.multiline=true;Observation out;FailureDetail why;check(read(f,expected(),out,why),"valid multiline Edit also accepted");}
void security(){for(bool desktop:{false,true}){Fake f;if(desktop)f.first.desktop=0;else f.first.normal=0;Observation out;FailureDetail why;check(!read(f,expected(),out,why)&&why.reason==(desktop?Failure::Desktop:Failure::Permission)&&f.begins==0&&out.count==0,"native security before COM");}}
void identity(){for(unsigned field=0;field<5;++field){Fake f;if(field==0)++f.first.window;if(field==1)++f.first.focus;if(field==2)++f.first.pid;if(field==3)++f.first.tid;if(field==4)++f.first.created;Observation out;FailureDetail why;check(!read(f,expected(),out,why)&&why.reason==Failure::NativeIdentity&&!f.begins,"expected identity is mandatory");}}
void changed(){for(unsigned field=0;field<5;++field){Fake f;if(field==0)++f.last.window;if(field==1)++f.last.focus;if(field==2)++f.last.pid;if(field==3)++f.last.tid;if(field==4)++f.last.created;Observation out;FailureDetail why;check(!read(f,expected(),out,why)&&why.reason==Failure::NativeChanged&&out.count==0&&f.finishes==1,"post-read native identity revokes");}}
void bad_properties(){Failure reasons[]={Failure::Pid,Failure::Type,Failure::Focus,Failure::Password,Failure::Enabled,Failure::ReadOnly};for(unsigned i=0;i<6;++i){Fake f;f.values[i]=i==3||i==5?1:0;Observation out;FailureDetail why;check(!read(f,expected(),out,why)&&why.reason==reasons[i]&&out.editable==0&&f.finishes==1,"invalid focused control is refused");}}
void failed_properties(){Fake f;f.property_ok=false;Observation out;FailureDetail why;check(!read(f,expected(),out,why)&&why.reason==Failure::Pid&&f.finishes==1,"property HRESULT failure is not a default value");}
void property_boolean(){for(unsigned i=2;i<6;++i){Fake f;f.values[i]=2;Observation out;FailureDetail why;check(!read(f,expected(),out,why),"unknown BOOL rejected");}}
void bad_id_shape(){for(unsigned i=0;i<7;++i){Fake f;if(i==0)f.id.dimensions=2;if(i==1)f.id.element_bytes=8;if(i==2)f.id.type=8;if(i==3)f.id.upper=f.id.lower-1;if(i==4)f.id.upper=f.id.lower+64;if(i==5)f.id.values.pop_back();if(i==6)f.id.lower=INT64_MIN;Observation out;FailureDetail why;check(!read(f,expected(),out,why)&&why.reason==Failure::RuntimeId&&f.finishes==1,"invalid SAFEARRAY cannot become an identity");}}
void id_read_failure(){Fake f;f.id_ok=false;Observation out;FailureDetail why;check(!read(f,expected(),out,why)&&why.reason==Failure::RuntimeId,"runtime id read error");}
void id_limit(){Fake f;f.id.lower=-5;f.id.upper=58;f.id.values.assign(64,1);Observation out;FailureDetail why;check(read(f,expected(),out,why)&&out.count==64,"bounded 64 values and nonzero lower bound");}
void focused_changed(){Fake f;f.same=false;Observation out;FailureDetail why;check(!read(f,expected(),out,why)&&why.reason==Failure::ElementChanged&&f.finishes==1,"second focused element must compare equal");}
void begin_failures(){for(auto reason:{Failure::ComInitialize,Failure::Automation,Failure::FocusedElement}){Fake f;f.start=reason;Observation out;FailureDetail why;check(!read(f,expected(),out,why)&&why.reason==reason&&f.finishes==1&&f.queries.empty(),"partial COM start releases owned resources");}}
void exception_cleanup(){Fake f;f.throws=true;Observation out;FailureDetail why;check(!read(f,expected(),out,why)&&why.reason==Failure::Exception&&f.finishes==1&&out.count==0,"exception fails closed with cleanup");}
void narrow_queries(){Fake f;Observation out;FailureDetail why;check(read(f,expected(),out,why)&&f.queries==std::vector<Property>{Property::Pid,Property::Type,Property::Focus,Property::Password,Property::Enabled,Property::ReadOnly}&&f.natives==2&&f.ids==1&&f.compares==1&&f.finishes==1,"only approved metadata queries, no legacy policy calls");}
void native_failure(){Fake f;f.native_ok=false;Observation out;FailureDetail why;check(!read(f,expected(),out,why)&&why.reason==Failure::NativeRead&&f.begins==0,"native failure precedes COM");}
void after_security(){Fake f;f.last.desktop=0;Observation out;FailureDetail why;check(!read(f,expected(),out,why)&&why.reason==Failure::NativeChanged,"post-read safety flags matter");}
void invalid_expected(){Fake f;auto e=expected();e.pid=0;Observation out;FailureDetail why;check(!read(f,e,out,why)&&why.reason==Failure::NativeIdentity&&f.natives==0,"no default target");}
void release_reentry(){Fake f;f.change_on_finish=true;Observation out;FailureDetail why;check(!read(f,expected(),out,why)&&why.reason==Failure::NativeChanged&&out.count==0,"COM release may change the native target before final recheck");}
void hresult_contract(){check(metadata_succeeded(0)&&!metadata_succeeded(1)&&!metadata_succeeded(-1),"metadata needs S_OK, never a default-valued S_FALSE");check(apartment_succeeded(0)&&apartment_succeeded(1)&&!apartment_succeeded(2)&&!apartment_succeeded(-1),"COM initialization accepts only S_OK or documented S_FALSE");}
void type_getter_failure(){for(auto hr:{std::int32_t(0x80004005u),1,INT32_MIN,INT32_MAX}){Fake f;f.hresults[unsigned(Property::Type)]=hr;f.values[unsigned(Property::Type)]=EditType;Observation out;FailureDetail why;check(!read(f,expected(),out,why)&&why.reason==Failure::Type&&why.control_type.hresult==std::uint32_t(hr)&&!why.control_type.value,"failed getter preserves HRESULT bits and never trusts its out value");check(f.queries==std::vector<Property>{Property::Pid,Property::Type}&&f.finishes==1&&f.natives==1&&!f.ids&&!out.editable,"Type-only read error stops before later properties and releases COM");}}
void type_value_failure(){for(auto value:{0,50030,50033,INT32_MIN,INT32_MAX}){Fake f;f.values[unsigned(Property::Type)]=value;Observation out;FailureDetail why;check(!read(f,expected(),out,why)&&why.reason==Failure::Type&&why.control_type.hresult==0&&why.control_type.value==value,"successful non-Edit read preserves the exact signed value while refusing");}}
void individual_property_failure(){Failure reasons[]={Failure::Pid,Failure::Type,Failure::Focus,Failure::Password,Failure::Enabled,Failure::ReadOnly};for(unsigned i=0;i<6;++i){Fake f;f.hresults[i]=std::int32_t(0x80040201u);Observation out;FailureDetail why;check(!read(f,expected(),out,why)&&why.reason==reasons[i]&&f.queries.size()==i+1&&f.finishes==1,"each individual getter failure is reached after valid predecessors");check(bool(why.control_type.hresult)==(i==1)&&!why.control_type.value,"unrelated read failure must not carry type details");}}
void detail_reuse_clears(){Fake f;Observation out;FailureDetail why;f.values[unsigned(Property::Type)]=50030;check(!read(f,expected(),out,why)&&why.control_type.value==50030,"seed a valid refusal detail");f.values[unsigned(Property::Type)]=EditType;check(read(f,expected(),out,why)&&why.reason==Failure::None&&!why.control_type.hresult&&!why.control_type.value,"success clears the prior detail");f.values[unsigned(Property::Password)]=1;check(!read(f,expected(),out,why)&&why.reason==Failure::Password&&!why.control_type.hresult&&!why.control_type.value,"later property failure does not retain a successful Type read");f.values[unsigned(Property::Type)]=50030;check(!read(f,expected(),out,why)&&why.control_type.value==50030,"reseed detail");f.throws=true;check(!read(f,expected(),out,why)&&why.reason==Failure::Exception&&!why.control_type.hresult&&!why.control_type.value,"exception clears prior detail");f.native_ok=false;check(!read(f,expected(),out,why)&&why.reason==Failure::NativeRead&&!why.control_type.hresult&&!why.control_type.value,"earlier failure clears prior detail");}
}
int main(){
    struct Test{const char* name;void(*run)();};Test tests[]={{"single_line",single_line},{"multi_line",multi_line},{"security",security},{"identity",identity},{"changed",changed},{"bad_properties",bad_properties},{"failed_properties",failed_properties},{"property_boolean",property_boolean},{"bad_id_shape",bad_id_shape},{"id_read_failure",id_read_failure},{"id_limit",id_limit},{"focused_changed",focused_changed},{"begin_failures",begin_failures},{"exception_cleanup",exception_cleanup},{"narrow_queries",narrow_queries},{"native_failure",native_failure},{"after_security",after_security},{"invalid_expected",invalid_expected}};
    unsigned failed=0;for(auto t:tests){try{t.run();std::printf("PASS %s\n",t.name);}catch(const std::exception& e){++failed;std::printf("FAIL %s: %s\n",t.name,e.what());}}
    try{release_reentry();std::printf("PASS release_reentry\n");}catch(const std::exception& e){++failed;std::printf("FAIL release_reentry: %s\n",e.what());}
    try{hresult_contract();std::printf("PASS hresult_contract\n");}catch(const std::exception& e){++failed;std::printf("FAIL hresult_contract: %s\n",e.what());}
    Test details[]={{"type_getter_failure",type_getter_failure},{"type_value_failure",type_value_failure},{"individual_property_failure",individual_property_failure},{"detail_reuse_clears",detail_reuse_clears}};
    for(auto t:details){try{t.run();std::printf("PASS %s\n",t.name);}catch(const std::exception& e){++failed;std::printf("FAIL %s: %s\n",t.name,e.what());}}
    std::printf("TARGET_TEST_RESULT passed=%u failed=%u live_adapters_compiled=0\n",unsigned(std::size(tests)+std::size(details))+2-failed,failed);return failed?1:0;
}
