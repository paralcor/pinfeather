#include <windows.h>
#include <uiautomation.h>
#include <oleacc.h>
#include <atomic>
#include <thread>
#include <chrono>
#include <new>
#include <cstring>
#include <mutex>
#ifdef PF_TEST_FIXTURES
#include <future>
#endif

// Fixed ABI: metadata only. No element/range text, clipboard or input calls here.
struct PfObservation {
    unsigned long long window, focus, created;
    unsigned long pid, tid, normal, desktop, editable, ime, count;
    int control[64];
};
static_assert(sizeof(PfObservation)==312,"metadata ABI size");
static_assert(alignof(PfObservation)==8,"metadata ABI alignment");
struct PfFocusEvent {unsigned long long window;LONG object,child;};
struct PfWinEventSample {unsigned long long qpc;DWORD generated_ms,sequence;};
struct PfWinEventTiming {PfWinEventSample accepted,rejected;};
static_assert(sizeof(PfWinEventSample)==16&&alignof(PfWinEventSample)==8&&
              sizeof(PfWinEventTiming)==32&&alignof(PfWinEventTiming)==8);
static_assert(sizeof(PfFocusEvent)==16&&alignof(PfFocusEvent)==8);
struct PfRejection {
    unsigned long phase;
    char reason[64];
    long hresult, value;
    unsigned long has_hresult, has_value;
};
static_assert(sizeof(PfRejection)==84,"rejection ABI size");
static_assert(alignof(PfRejection)==4,"rejection ABI alignment");
template<size_t N> static bool reject(PfRejection* out,const char (&reason)[N],HRESULT hr=0,bool has_hr=false,long value=0,bool has_value=false) {
    static_assert(N<=64,"fixed rejection reason exceeded bound");
    if(out&&!out->reason[0]) {
        std::memcpy(out->reason,reason,N);out->hresult=hr;out->has_hresult=has_hr;
        out->value=value;out->has_value=has_value;
    }
    return false;
}
template<size_t N> static bool reject_call(PfRejection* out,const char (&reason)[N],HRESULT hr) {return reject(out,reason,hr,true);}
template<size_t N> static bool reject_value(PfRejection* out,const char (&reason)[N],long value) {return reject(out,reason,0,false,value,true);}
template<class T> struct Com {
    T* p = nullptr;
    ~Com() { if (p) p->Release(); }
    T** out() { return &p; }
    T* operator->() { return p; }
};
struct Handle { HANDLE h=nullptr; ~Handle(){if(h) CloseHandle(h);} };
static bool token(HANDLE process, DWORD& integrity, DWORD& elevated, DWORD& ui) {
    Handle t; DWORD size=0;
    if(!OpenProcessToken(process,TOKEN_QUERY,&t.h)) return false;
    TOKEN_ELEVATION elevation{};
    if(!GetTokenInformation(t.h,TokenElevation,&elevation,sizeof(elevation),&size)) return false;
    elevated=elevation.TokenIsElevated;
    if(!GetTokenInformation(t.h,TokenUIAccess,&ui,sizeof(ui),&size)) return false;
    alignas(TOKEN_MANDATORY_LABEL) unsigned char bytes[1024]{};
    if(!GetTokenInformation(t.h,TokenIntegrityLevel,bytes,sizeof(bytes),&size)) return false;
    auto sid=reinterpret_cast<TOKEN_MANDATORY_LABEL*>(bytes)->Label.Sid;
    if(!IsValidSid(sid)||*GetSidSubAuthorityCount(sid)==0) return false;
    integrity=*GetSidSubAuthority(sid,*GetSidSubAuthorityCount(sid)-1);
    return true;
}
static unsigned long ime_from_ranges(bool active,bool conversion) {
    // Committed text can retain both cached ranges; presence does not prove composition.
    // Both absent preserves the existing provisional admission, not provider coverage.
    return (!active&&!conversion)?1:0;
}
#ifdef PF_TEST_FIXTURES
extern "C" unsigned long pf_test_ime_from_ranges(bool active,bool conversion) {return ime_from_ranges(active,conversion);}
#endif
static bool same_desktop(DWORD tid) {
    wchar_t a[256]{},b[256]{}; DWORD sa=0,sb=0;
    auto da=GetThreadDesktop(GetCurrentThreadId());auto db=GetThreadDesktop(tid);
    bool same=da&&db&&GetUserObjectInformationW(da,UOI_NAME,a,sizeof(a),&sa)
        &&GetUserObjectInformationW(db,UOI_NAME,b,sizeof(b),&sb)&&wcscmp(a,b)==0;
    auto input=OpenInputDesktop(0,FALSE,DESKTOP_READOBJECTS);
    wchar_t input_name[256]{};DWORD input_size=0;
    same=same&&input&&GetUserObjectInformationW(input,UOI_NAME,input_name,sizeof(input_name),&input_size)&&wcscmp(a,input_name)==0;
    if(input)CloseDesktop(input);
    return same;
}
static bool target_checked(PfObservation* out,PfRejection* failure,bool desktop=false,bool allow_editor=true) {
    *out={}; HWND top=GetForegroundWindow(); DWORD pid=0;
    DWORD tid=GetWindowThreadProcessId(top,&pid);
    GUITHREADINFO gui{sizeof(gui)};
    if(!top||!tid) return reject(failure,"foreground_identity");
    if(!GetGUIThreadInfo(tid,&gui)||!gui.hwndFocus) return reject(failure,"focus_identity");
    DWORD focus_pid=0; DWORD focus_tid=GetWindowThreadProcessId(gui.hwndFocus,&focus_pid);
    if(focus_pid!=pid||focus_tid!=tid||GetAncestor(gui.hwndFocus,GA_ROOT)!=top) return reject(failure,"focus_owner");
    Handle process; process.h=OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION|SYNCHRONIZE,FALSE,pid);
    if(!process.h) return reject(failure,"process_query");
    if(WaitForSingleObject(process.h,0)!=WAIT_TIMEOUT) return reject(failure,"process_not_live");
    FILETIME created{},exit{},kernel{},user{};
    if(!GetProcessTimes(process.h,&created,&exit,&kernel,&user)) return reject(failure,"process_creation");
    wchar_t path[32768]{}; DWORD size=32768;
    if(!QueryFullProcessImageNameW(process.h,0,path,&size)||size==0||size>=32768) return reject(failure,"process_image_query");
    const wchar_t* name=wcsrchr(path,L'\\'); name=name?name+1:path;
    if(!allow_editor && !_wcsicmp(name,L"pinfeather-editor.exe")) return reject(failure,"editor_ipc_only");
    if(!desktop && (_wcsicmp(name,L"msedge.exe")!=0 ||
        (_wcsicmp(path,L"C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe")!=0 &&
          _wcsicmp(path,L"C:\\Program Files\\Microsoft\\Edge\\Application\\msedge.exe")!=0))) return reject(failure,"unsupported_edge_path");
    DWORD own=0,target=0,elev=0,ui=0,own_elev=0,own_ui=0;
    out->normal=token(GetCurrentProcess(),own,own_elev,own_ui)&&token(process.h,target,elev,ui)
        &&own==SECURITY_MANDATORY_MEDIUM_RID&&target==own&&!elev&&!ui&&!own_elev&&!own_ui;
    out->desktop=same_desktop(tid);
    out->window=reinterpret_cast<unsigned long long>(top);out->focus=reinterpret_cast<unsigned long long>(gui.hwndFocus);
    out->pid=pid;out->tid=tid;out->created=(static_cast<unsigned long long>(created.dwHighDateTime)<<32)|created.dwLowDateTime;
    GUITHREADINFO after{sizeof(after)};DWORD after_pid=0;
    if(GetForegroundWindow()!=top||GetWindowThreadProcessId(top,&after_pid)!=tid||after_pid!=pid) return reject(failure,"target_changed");
    if(!GetGUIThreadInfo(tid,&after)||after.hwndFocus!=gui.hwndFocus) return reject(failure,"focus_changed");
    return true;
}
extern "C" bool pf_target(PfObservation* out) {return target_checked(out,nullptr);}
extern "C" bool pf_uia(PfObservation* out,PfRejection* failure) {
    *failure={};failure->phase=1;
    PfObservation before{},after{};
    if(!target_checked(&before,failure)) return false;
    if(!before.normal) return reject(failure,"permission");
    if(!before.desktop) return reject(failure,"desktop");
    failure->phase=2;
    HRESULT init=CoInitializeEx(nullptr,COINIT_MULTITHREADED);
    if(FAILED(init)) return reject_call(failure,"com_initialize",init);
    bool ok=[&]() {
        Com<IUIAutomation> automation;Com<IUIAutomationElement> element,second;
        Com<IUIAutomationTextEditPattern> edit;Com<IUIAutomationValuePattern> value;
        Com<IUIAutomationTextRange> active,conversion;
        HRESULT hr=CoCreateInstance(CLSID_CUIAutomation,nullptr,CLSCTX_INPROC_SERVER,IID_PPV_ARGS(automation.out()));
        if(FAILED(hr)||!automation.p) return reject_call(failure,"automation_create",hr);
        hr=automation->GetFocusedElement(element.out());
        if(FAILED(hr)||!element.p) return reject_call(failure,"focused_element",hr);
        int pid=0,type=0;BOOL focus=FALSE,password=TRUE,enabled=FALSE,readonly=TRUE;
        hr=element->get_CurrentProcessId(&pid);if(FAILED(hr)) return reject_call(failure,"element_pid_query",hr);
        if(pid!=static_cast<int>(before.pid)) return reject_value(failure,"element_pid",pid);
        hr=element->get_CurrentControlType(&type);if(FAILED(hr)) return reject_call(failure,"control_type_query",hr);
        if(type!=UIA_EditControlTypeId) return reject_value(failure,"control_type",type);
        hr=element->get_CurrentHasKeyboardFocus(&focus);if(FAILED(hr)) return reject_call(failure,"has_focus_query",hr);
        if(!focus) return reject_value(failure,"has_focus",focus);
        hr=element->get_CurrentIsPassword(&password);if(FAILED(hr)) return reject_call(failure,"password_query",hr);
        if(password) return reject_value(failure,"password",password);
        hr=element->get_CurrentIsEnabled(&enabled);if(FAILED(hr)) return reject_call(failure,"enabled_query",hr);
        if(!enabled) return reject_value(failure,"enabled",enabled);
        hr=element->GetCurrentPatternAs(UIA_ValuePatternId,IID_PPV_ARGS(value.out()));
        if(FAILED(hr)||!value.p) return reject_call(failure,"value_pattern",hr);
        hr=value->get_CurrentIsReadOnly(&readonly);if(FAILED(hr)) return reject_call(failure,"readonly_query",hr);
        if(readonly) return reject_value(failure,"readonly",readonly);
        struct Array {SAFEARRAY* p=nullptr;~Array(){if(p)SafeArrayDestroy(p);}} id;
        hr=element->GetRuntimeId(&id.p);if(FAILED(hr)||!id.p) return reject_call(failure,"runtime_id_query",hr);
        LONG lower=0,upper=-1;VARTYPE array_type=VT_EMPTY;
        if(SafeArrayGetDim(id.p)!=1||SafeArrayGetElemsize(id.p)!=sizeof(LONG)) return reject(failure,"runtime_id_shape");
        hr=SafeArrayGetVartype(id.p,&array_type);if(FAILED(hr)) return reject_call(failure,"runtime_id_type_query",hr);
        if(array_type!=VT_I4) return reject_value(failure,"runtime_id_type",array_type);
        hr=SafeArrayGetLBound(id.p,1,&lower);if(FAILED(hr)) return reject_call(failure,"runtime_id_lower_bound",hr);
        hr=SafeArrayGetUBound(id.p,1,&upper);if(FAILED(hr)) return reject_call(failure,"runtime_id_upper_bound",hr);
        if(upper<lower||upper-lower>=64) return reject(failure,"runtime_id_length");
        before.count=upper-lower+1;
        for(LONG i=lower;i<=upper;++i) {
            LONG entry=0;hr=SafeArrayGetElement(id.p,&i,&entry);
            if(FAILED(hr)) return reject_call(failure,"runtime_id_element",hr);
            before.control[i-lower]=entry;
        }
        SafeArrayDestroy(id.p);id.p=nullptr;
        VARIANT properties;VariantInit(&properties);
        hr=element->GetCurrentPropertyValue(UIA_AriaPropertiesPropertyId,&properties);
        if(FAILED(hr)){VariantClear(&properties);return reject_call(failure,"aria_properties_query",hr);}
        if(properties.vt!=VT_BSTR||!properties.bstrVal){auto type=properties.vt;VariantClear(&properties);return reject_value(failure,"aria_properties_type",type);}
        bool multiline=false;const wchar_t* cursor=properties.bstrVal;
        while(*cursor) {const wchar_t* end=wcschr(cursor,L';');if(!end)end=cursor+wcslen(cursor);
            if(end-cursor==14&&wcsncmp(cursor,L"multiline=true",14)==0)multiline=true;
            if(!*end)break;cursor=end+1;
        }
        VariantClear(&properties);
        if(!multiline) return reject_value(failure,"multiline",0);
        hr=element->GetCurrentPatternAs(UIA_TextEditPatternId,IID_PPV_ARGS(edit.out()));
        if(FAILED(hr)||!edit.p) return reject_call(failure,"textedit_pattern",hr);
        hr=edit->GetActiveComposition(active.out());if(FAILED(hr)) return reject_call(failure,"active_composition_query",hr);
        hr=edit->GetConversionTarget(conversion.out());if(FAILED(hr)) return reject_call(failure,"conversion_target_query",hr);
        // Range presence alone cannot distinguish active composition from a committed cache.
        before.ime=ime_from_ranges(active.p!=nullptr,conversion.p!=nullptr);
        failure->phase=3;
        BOOL same=FALSE,focused=FALSE;
        hr=automation->GetFocusedElement(second.out());if(FAILED(hr)||!second.p) return reject_call(failure,"focused_element",hr);
        hr=automation->CompareElements(element.p,second.p,&same);if(FAILED(hr)) return reject_call(failure,"compare_elements",hr);
        if(!same) return reject_value(failure,"element_changed",same);
        hr=element->get_CurrentHasKeyboardFocus(&focused);if(FAILED(hr)) return reject_call(failure,"has_focus_query",hr);
        if(!focused) return reject_value(failure,"has_focus",focused);
        if(!target_checked(&after,failure)) return false;
        if(before.window!=after.window||before.focus!=after.focus||before.pid!=after.pid||before.tid!=after.tid||before.created!=after.created) return reject(failure,"target_identity_changed");
        if(!after.normal) return reject(failure,"permission");
        if(!after.desktop) return reject(failure,"desktop");
        before.editable=1;*out=before;return true;
    }();
    CoUninitialize();return ok;
}

struct PfEventIdentity {DWORD status;LONG hresult;DWORD has_hresult,control_type,event_has_focus,event_matches_focus,focused_matches_bound,focus_stable,event_pid_matches_target;LONG detail_hresult;DWORD has_detail_hresult;};
static_assert(sizeof(PfEventIdentity)==44&&alignof(PfEventIdentity)==4);
static bool same_native(const PfObservation& a,const PfObservation& b){return a.window==b.window&&a.focus==b.focus&&a.pid==b.pid&&a.tid==b.tid&&a.created==b.created;}
static bool same_runtime(const PfObservation& bound,const LONG* values,DWORD count){
    if(!values||!count||count>64||bound.count!=count)return false;
    for(DWORD i=0;i<count;++i)if(bound.control[i]!=values[i])return false;
    return true;
}
struct PfRuntimeIdentity{DWORD count;LONG control[64];};
static HRESULT read_runtime_identity(IUIAutomationElement* element,PfRuntimeIdentity& out){
    struct Array{SAFEARRAY* p=nullptr;~Array(){if(p)SafeArrayDestroy(p);}} id;
    HRESULT hr=element->GetRuntimeId(&id.p);if(FAILED(hr))return hr;if(!id.p)return E_POINTER;
    VARTYPE type=VT_EMPTY;LONG lower=0,upper=-1;
    if(SafeArrayGetDim(id.p)!=1||SafeArrayGetElemsize(id.p)!=sizeof(LONG))return E_UNEXPECTED;
    hr=SafeArrayGetVartype(id.p,&type);if(FAILED(hr))return hr;if(type!=VT_I4)return E_UNEXPECTED;
    hr=SafeArrayGetLBound(id.p,1,&lower);if(FAILED(hr))return hr;
    hr=SafeArrayGetUBound(id.p,1,&upper);if(FAILED(hr))return hr;
    auto length=static_cast<long long>(upper)-lower+1;if(length<=0||length>64)return E_UNEXPECTED;
    out.count=static_cast<DWORD>(length);
    for(DWORD i=0;i<out.count;++i){LONG index=lower+static_cast<LONG>(i);hr=SafeArrayGetElement(id.p,&index,&out.control[i]);if(FAILED(hr))return hr;}
    return S_OK;
}
extern "C" bool pf_desktop_target(PfObservation* out) {
    return target_checked(out,nullptr,true);
}

// Copy-only presentation can retain a watched foreground even when a protected
// process denies the handle or GUI-thread query required for input dispatch.
extern "C" bool pf_desktop_origin(PfObservation* out) {
    HWND top=GetForegroundWindow();
    if(!top) return false;
    if(pf_desktop_target(out)) return reinterpret_cast<HWND>(out->window)==top;
    DWORD pid=0; DWORD tid=GetWindowThreadProcessId(top,&pid);
    if(!pid || !tid || !same_desktop(tid) || GetForegroundWindow()!=top) return false;
    *out={};
    out->window=reinterpret_cast<unsigned long long>(top);
    out->pid=pid;out->tid=tid;out->desktop=1;
    return true;
}

// A native Edit HWND represents a single editing control. Rendering surfaces
// shared by multiple logical controls must supply a UIA RuntimeId.
static bool native_edit(HWND focus) {
    wchar_t cls[80]{};
    return GetClassNameW(focus,cls,80) &&
        (!_wcsicmp(cls,L"Edit") || !_wcsicmp(cls,L"RichEdit20W") || !_wcsicmp(cls,L"RICHEDIT50W"));
}

static bool desktop_text_input(CONTROLTYPEID type, bool native, bool text, bool writable_value, bool text_edit) {
    switch(type) {
    case UIA_ButtonControlTypeId:
    case UIA_CheckBoxControlTypeId:
    case UIA_RadioButtonControlTypeId:
    case UIA_MenuItemControlTypeId:
    case UIA_HyperlinkControlTypeId:
    case UIA_TreeItemControlTypeId:
    case UIA_ListItemControlTypeId:
    case UIA_TabItemControlTypeId:
    case UIA_DataItemControlTypeId:
    case UIA_HeaderItemControlTypeId:
    case UIA_ImageControlTypeId:
    case UIA_ScrollBarControlTypeId:
    case UIA_SliderControlTypeId:
    case UIA_ToolBarControlTypeId:
    case UIA_MenuBarControlTypeId:
    case UIA_TitleBarControlTypeId:
    case UIA_StatusBarControlTypeId:
    case UIA_SplitButtonControlTypeId:
    case UIA_ThumbControlTypeId:
    case UIA_TreeControlTypeId:
    case UIA_ListControlTypeId:
    case UIA_TabControlTypeId:
    case UIA_DataGridControlTypeId:
    case UIA_TableControlTypeId:
    case UIA_MenuControlTypeId:
        return false;
    case UIA_TextControlTypeId:
        return text_edit || writable_value;
    case UIA_EditControlTypeId:
    case UIA_DocumentControlTypeId:
    case UIA_ComboBoxControlTypeId:
        return true;
    default:
        return native || text || writable_value || text_edit;
    }
}

enum EditEvidence { MissingPattern, Writable, ReadOnly, QueryFailed };
static EditEvidence value_evidence(IUIAutomationElement* element) {
    Com<IUIAutomationValuePattern> value;
    HRESULT hr=element->GetCurrentPatternAs(UIA_ValuePatternId,IID_PPV_ARGS(value.out()));
    if(hr==UIA_E_NOTSUPPORTED || hr==E_NOINTERFACE || (hr==S_OK && !value.p)) return MissingPattern;
    BOOL read_only=TRUE;
    if(hr!=S_OK || !value.p || value->get_CurrentIsReadOnly(&read_only)!=S_OK) return QueryFailed;
    return read_only ? ReadOnly : Writable;
}

static EditEvidence text_evidence(IUIAutomationElement* element) {
    Com<IUIAutomationTextPattern> text;
    HRESULT hr=element->GetCurrentPatternAs(UIA_TextPatternId,IID_PPV_ARGS(text.out()));
    if(hr==UIA_E_NOTSUPPORTED || hr==E_NOINTERFACE || (hr==S_OK && !text.p)) return MissingPattern;
    Com<IUIAutomationTextRange> document;
    if(hr!=S_OK || !text.p || text->get_DocumentRange(document.out())!=S_OK || !document.p)
        return QueryFailed;
    VARIANT attr; VariantInit(&attr);
    hr=document->GetAttributeValue(UIA_IsReadOnlyAttributeId,&attr);
    EditEvidence evidence=QueryFailed;
    if(hr==S_OK && attr.vt==VT_BOOL)
        evidence=attr.boolVal==VARIANT_FALSE ? Writable : ReadOnly;
    VariantClear(&attr);
    return evidence;
}

static bool desktop_writable(CONTROLTYPEID type,bool native,EditEvidence value,EditEvidence text,bool edit) {
    if(value==ReadOnly || text==ReadOnly || value==QueryFailed || text==QueryFailed) return false;
    return (value==Writable || text==Writable) &&
        desktop_text_input(type,native,text==Writable,value==Writable,edit);
}

static DWORD desktop_ime(HRESULT active_hr, bool active, HRESULT conversion_hr, bool conversion) {
    return active_hr==S_OK && conversion_hr==S_OK ? ime_from_ranges(active,conversion) : 0;
}

#ifdef PF_TEST_FIXTURES
extern "C" bool pf_test_desktop_writable(CONTROLTYPEID type, int value, int text) {
    return desktop_writable(type,false,static_cast<EditEvidence>(value),static_cast<EditEvidence>(text),true);
}
extern "C" bool pf_test_desktop_text_input(CONTROLTYPEID type, bool native, bool text, bool value, bool text_edit) {
    return desktop_text_input(type,native,text,value,text_edit);
}
extern "C" DWORD pf_test_desktop_ime(HRESULT active_hr, bool active, HRESULT conversion_hr, bool conversion) {
    return desktop_ime(active_hr,active,conversion_hr,conversion);
}
#endif

extern "C" bool pf_desktop_observe(PfObservation* out) {
    PfObservation before{},after{};
    if(!target_checked(&before,nullptr,true,false) || !before.normal || !before.desktop) return false;
    auto focus=reinterpret_cast<HWND>(before.focus);
    bool edit=native_edit(focus);
    if(!IsWindowEnabled(focus) || (edit && (GetWindowLongPtrW(focus,GWL_STYLE)&(ES_PASSWORD|ES_READONLY)))) return false;
    HRESULT init=CoInitializeEx(nullptr,COINIT_MULTITHREADED);
    bool allowed=[&]() {
        Com<IUIAutomation> automation; Com<IUIAutomationElement> element,second;
        if(FAILED(init) || FAILED(CoCreateInstance(CLSID_CUIAutomation,nullptr,CLSCTX_INPROC_SERVER,IID_PPV_ARGS(automation.out()))) ||
            !automation.p || automation->GetFocusedElement(element.out())!=S_OK || !element.p) return false;
        int pid=0; BOOL value=FALSE;
        if(element->get_CurrentProcessId(&pid)!=S_OK || static_cast<DWORD>(pid)!=before.pid) return false;
        if(element->get_CurrentHasKeyboardFocus(&value)!=S_OK || !value) return false;
        if(element->get_CurrentIsPassword(&value)!=S_OK || value) return false;
        if(element->get_CurrentIsEnabled(&value)!=S_OK || !value) return false;
        CONTROLTYPEID type=0;
        if(element->get_CurrentControlType(&type)!=S_OK) return false;

        Com<IUIAutomationTextEditPattern> text_edit;
        bool has_text_edit=element->GetCurrentPatternAs(UIA_TextEditPatternId,IID_PPV_ARGS(text_edit.out()))==S_OK && text_edit.p;
        if(!desktop_writable(type,edit,value_evidence(element.p),text_evidence(element.p),has_text_edit)) return false;
        if(has_text_edit) {
            Com<IUIAutomationTextRange> active,conversion;
            HRESULT active_hr=text_edit->GetActiveComposition(active.out());
            HRESULT conversion_hr=text_edit->GetConversionTarget(conversion.out());
            before.ime=desktop_ime(active_hr,active.p!=nullptr,conversion_hr,conversion.p!=nullptr);
        }
        PfRuntimeIdentity id{};
        if(SUCCEEDED(read_runtime_identity(element.p,id))) {
            before.count=id.count;
            for(DWORD i=0;i<id.count;++i) before.control[i]=id.control[i];
        } else {
            UIA_HWND element_hwnd{};
            if(!edit || FAILED(element->get_CurrentNativeWindowHandle(&element_hwnd)) ||
                reinterpret_cast<HWND>(element_hwnd)!=focus) return false;
        }
        return automation->GetFocusedElement(second.out())==S_OK && second.p &&
            automation->CompareElements(element.p,second.p,&value)==S_OK && value;
    }();
    if(SUCCEEDED(init)) CoUninitialize();
    if(!allowed || !pf_desktop_target(&after) || !after.normal || !after.desktop || !same_native(before,after)) return false;
    *out=before;
    return true;
}

static void detail_failure(PfEventIdentity* out,HRESULT hr){if(FAILED(hr)&&!out->has_detail_hresult){out->detail_hresult=hr;out->has_detail_hresult=1;}}
static DWORD control_class(int type){return type==UIA_EditControlTypeId?1:type==UIA_DocumentControlTypeId?2:type==UIA_PaneControlTypeId?3:type==UIA_GroupControlTypeId?4:type==UIA_WindowControlTypeId?5:6;}
template<class Focus,class Compare,class Runtime> static void collect_focus_snapshot(PfEventIdentity* out,Focus focus,Compare compare,Runtime runtime){
    HRESULT hr=focus(0);if(FAILED(hr)){detail_failure(out,hr);return;}
    BOOL equal=FALSE;hr=compare(0,&equal);if(SUCCEEDED(hr))out->event_matches_focus=equal?2:1;else detail_failure(out,hr);
    equal=FALSE;hr=runtime(&equal);if(SUCCEEDED(hr))out->focused_matches_bound=equal?2:1;else detail_failure(out,hr);
    hr=focus(1);if(FAILED(hr)){detail_failure(out,hr);return;}
    equal=FALSE;hr=compare(1,&equal);if(SUCCEEDED(hr))out->focus_stable=equal?2:1;else detail_failure(out,hr);
}
// Query-time metadata only. This does not establish identity at event generation.
extern "C" void pf_event_identity_v2(const PfObservation* bound,const PfFocusEvent* event,PfEventIdentity* out){
    *out={};auto fail=[&](DWORD code,HRESULT hr=0,bool has=false){out->status=code;out->hresult=hr;out->has_hresult=has;};
    if(!bound||!event||!bound->count||bound->count>64){fail(3);return;}
    PfObservation before{},after{};PfRejection failure{};
    if(!target_checked(&before,&failure)||!before.normal||!before.desktop||!same_native(before,*bound)){fail(3);return;}
    auto window=reinterpret_cast<HWND>(event->window);DWORD pid=0;
    if(event->object!=OBJID_CLIENT||!IsWindow(window)||!GetWindowThreadProcessId(window,&pid)||pid!=before.pid||GetAncestor(window,GA_ROOT)!=reinterpret_cast<HWND>(before.window)){fail(4);return;}
    HRESULT init=CoInitializeEx(nullptr,COINIT_MULTITHREADED);if(FAILED(init)){fail(5,init,true);return;}
    [&]{
        Com<IAccessible> accessible;Com<IUIAutomation> automation;Com<IUIAutomationElement> element,focused,second;
        struct Variant{VARIANT value;Variant(){VariantInit(&value);}~Variant(){VariantClear(&value);}} child;
        HRESULT hr=AccessibleObjectFromEvent(window,event->object,event->child,accessible.out(),&child.value);
        if(FAILED(hr)||!accessible.p){fail(6,hr,true);return;}
        if(child.value.vt!=VT_I4){fail(7);return;}
        hr=CoCreateInstance(CLSID_CUIAutomation,nullptr,CLSCTX_INPROC_SERVER,IID_PPV_ARGS(automation.out()));
        if(FAILED(hr)||!automation.p){fail(8,hr,true);return;}
        hr=automation->ElementFromIAccessible(accessible.p,child.value.lVal,element.out());
        if(FAILED(hr)||!element.p){fail(9,hr,true);return;}
        PfRuntimeIdentity actual{};hr=read_runtime_identity(element.p,actual);if(FAILED(hr)){fail(10,hr,true);return;}
        bool same=same_runtime(*bound,actual.control,actual.count);
        int type=0;hr=element->get_CurrentControlType(&type);if(SUCCEEDED(hr))out->control_type=control_class(type);else detail_failure(out,hr);
        BOOL has_focus=FALSE;hr=element->get_CurrentHasKeyboardFocus(&has_focus);if(SUCCEEDED(hr))out->event_has_focus=has_focus?2:1;else detail_failure(out,hr);
        int element_pid=0;hr=element->get_CurrentProcessId(&element_pid);if(SUCCEEDED(hr)&&element_pid>0)out->event_pid_matches_target=static_cast<DWORD>(element_pid)==bound->pid?2:1;else detail_failure(out,FAILED(hr)?hr:E_UNEXPECTED);
        collect_focus_snapshot(out,[&](unsigned index){
            auto slot=index?second.out():focused.out();HRESULT result=automation->GetFocusedElement(slot);return SUCCEEDED(result)&&!*slot?E_POINTER:result;
        },[&](unsigned index,BOOL* equal){return index?automation->CompareElements(focused.p,second.p,equal):automation->CompareElements(element.p,focused.p,equal);
        },[&](BOOL* equal){PfRuntimeIdentity current{};HRESULT result=read_runtime_identity(focused.p,current);if(SUCCEEDED(result))*equal=same_runtime(*bound,current.control,current.count);return result;});
        if(same&&out->event_matches_focus!=2){fail(11);return;}
        if(!target_checked(&after,&failure)||!after.normal||!after.desktop||!same_native(after,*bound)){fail(12);return;}
        out->status=same?1:2;
    }();
    CoUninitialize();
}

// Pure transition policy, shared with offline tests. bit2 is sticky invalidation.
extern "C" unsigned long pf_policy_step(unsigned long state,unsigned long kind,unsigned long relation) {
    if(state&4)return state;
    auto stage=state&3;
    if(kind==3)return state|4;
    if(kind==1) {
        if(relation==1&&stage!=2)return (state&~3)|1;
        if(relation==2&&stage==2)return state;
    } else if(kind==2) {
        if(relation==1&&stage!=2)return state;
        if(relation==2&&stage==2&&!(state&8))return state|8;
    }
    return state|4;
}
struct PfWatchDiagnostic {DWORD reason,flags,policy,invalid_source,event,relation,object,child,previous,next;};
static_assert(sizeof(PfWatchDiagnostic)==40&&alignof(PfWatchDiagnostic)==4);
enum WatchReason:DWORD {Matched=0,Missing=1,NotReady=2,Invalid=3,Stopped=4,ValidationUnavailable=5,PostFailed=6,TicketExhausted=7,AckUnconfirmed=8,PolicyInvalid=9,SnapshotOnly=10};
enum InvalidSource:DWORD {NoInvalidSource=0,HooksFailed=1,ReadyUnconfirmed=2,WaitFailed=3,PostFailure=4,TicketFailure=5,AckFailure=6};
struct Watch {
    HWND top,focus,panel; DWORD pid;
    // Per-origin monotonic permit: 0 unavailable, 1 armed, 2 retired.
    // WinEvents are vetoes, not a claim that a provider reports every change.
    std::atomic<DWORD> ime_epoch{0};
    PfObservation origin{};
    std::atomic<bool> invalid{false},stop{false},ready{false};
    std::atomic<unsigned long> policy{0};
    std::atomic<unsigned long> first_event{0},invalid_source{0};
    PfFocusEvent focus_event{};
    std::atomic<bool> focus_event_ready{false};
    const bool timing_enabled;
    // Written only by the hook thread and read only after that thread joins.
    DWORD focus_sequence=0;
    PfWinEventTiming return_timing{};
    std::atomic<unsigned long> ticket{0},ack{0};
    std::atomic<DWORD> thread_id{0};
    std::mutex validation;
    bool cleanup_ok=true;
    std::thread thread;
    Watch(HWND t,HWND f,HWND p,DWORD id,bool timing=false):top(t),focus(f),panel(p),pid(id),timing_enabled(timing){}
};
static void invalidate(Watch* w,InvalidSource reason){unsigned long expected=0;w->invalid_source.compare_exchange_strong(expected,reason);w->invalid=true;}
static bool watch_result(Watch* w,WatchReason reason,PfWatchDiagnostic* out,bool result){
    if(out){*out={};out->reason=reason;if(w){
        out->flags=(w->ready?1:0)|(w->invalid?2:0)|(w->stop?4:0);out->policy=w->policy.load()&15;out->invalid_source=w->invalid_source.load();
        auto first=w->first_event.load();out->event=first&3;out->relation=(first>>2)&7;out->object=(first>>5)&7;out->child=(first>>8)&3;out->previous=(first>>10)&15;out->next=(first>>14)&15;
    }}return result;
}
static unsigned long object_class(LONG object){return object==OBJID_WINDOW?1:object==OBJID_CLIENT?2:object==OBJID_CARET?3:4;}
static void apply_policy(Watch* w,unsigned long action,unsigned long relation,unsigned long diagnostic_relation,unsigned long object,unsigned long child,const PfFocusEvent* focus=nullptr,const PfWinEventSample* timing=nullptr){
    auto state=w->policy.load();
    for(;;){auto next=pf_policy_step(state,action,relation);if(w->policy.compare_exchange_weak(state,next)){
        if(timing&&state==2&&next==10)w->return_timing.accepted=*timing;
        if(!(state&4)&&(next&4)){unsigned long expected=0;auto packed=(action&3)|((diagnostic_relation&7)<<2)|((object&7)<<5)|((child&3)<<8)|((state&15)<<10)|((next&15)<<14);if(w->first_event.compare_exchange_strong(expected,packed)&&focus){
            w->focus_event=*focus;
            if(timing)w->return_timing.rejected=*timing;
            w->focus_event_ready.store(true,std::memory_order_release);
        }}
        return;
    }}
}
extern "C" bool pf_watch_focus_event(void* pointer,PfFocusEvent* out){auto w=static_cast<Watch*>(pointer);if(!w||!out||!w->focus_event_ready.load(std::memory_order_acquire))return false;*out=w->focus_event;return true;}
static thread_local Watch* current_watch=nullptr;
static unsigned long post_validation(Watch* w,WatchReason* failure=nullptr) {
    auto ticket=w->ticket.fetch_add(1)+1;
    if(!ticket){if(failure)*failure=TicketExhausted;invalidate(w,TicketFailure);return 0;}
    if(!PostThreadMessageW(w->thread_id,WM_APP+1,ticket,0)){if(failure)*failure=PostFailed;invalidate(w,PostFailure);return 0;}
    return ticket;
}
static void watch_pump(Watch* w,void(*after_drain)(Watch*)=nullptr) {
    MSG message{};
    while(PeekMessageW(&message,nullptr,0,0,PM_REMOVE)) {
        if(message.message==WM_QUIT){w->stop=true;break;}
        if(message.message==WM_APP+1){w->ack.store(static_cast<unsigned long>(message.wParam));continue;}
#ifdef PF_TEST_FIXTURES
        if(message.message==WM_APP+2){apply_policy(w,3,3,3,0,0);continue;}
#endif
        DispatchMessageW(&message);
    }
    if(after_drain)after_drain(w);
}
#ifdef PF_TEST_FIXTURES
// Only this thread's private message queue is exercised; no hooks or windows.
extern "C" bool pf_event_test_focus_details(){
    for(DWORD status=1;status<=2;++status){
        PfEventIdentity out{};out.status=status;int focuses=0,compares=0,runtimes=0;
        collect_focus_snapshot(&out,[&](unsigned){++focuses;return S_OK;},[&](unsigned index,BOOL* equal){++compares;*equal=index?TRUE:FALSE;return S_OK;},[&](BOOL* equal){++runtimes;*equal=TRUE;return S_OK;});
        if(focuses!=2||compares!=2||runtimes!=1||out.event_matches_focus!=1||out.focused_matches_bound!=2||out.focus_stable!=2||out.has_detail_hresult)return false;
    }
    PfEventIdentity failed{};collect_focus_snapshot(&failed,[](unsigned){return E_FAIL;},[](unsigned,BOOL*){return S_OK;},[](BOOL*){return S_OK;});
    if(failed.event_matches_focus||failed.focused_matches_bound||failed.focus_stable||!failed.has_detail_hresult||failed.detail_hresult!=E_FAIL)return false;
    PfEventIdentity partial{};collect_focus_snapshot(&partial,[](unsigned){return S_OK;},[](unsigned index,BOOL* equal){*equal=FALSE;return index?S_OK:E_ABORT;},[](BOOL*){return E_FAIL;});
    return partial.event_matches_focus==0&&partial.focused_matches_bound==0&&partial.focus_stable==1&&partial.detail_hresult==E_ABORT&&control_class(UIA_DocumentControlTypeId)==2&&control_class(UIA_EditControlTypeId)==1;
}
extern "C" bool pf_watch_test_focus_event(){
    Watch w(reinterpret_cast<HWND>(100),reinterpret_cast<HWND>(200),reinterpret_cast<HWND>(300),42);w.policy=10;
    PfFocusEvent first{400,OBJID_CLIENT,-7},later{500,OBJID_CLIENT,-8},out{};
    if(pf_watch_focus_event(&w,&out))return false;
    apply_policy(&w,2,3,4,2,2,&first);apply_policy(&w,2,3,4,2,2,&later);
    if(!pf_watch_focus_event(&w,&out)||out.window!=first.window||out.object!=first.object||out.child!=first.child||w.policy.load()!=14)return false;
    PfObservation bound{};bound.count=2;bound.control[0]=1;bound.control[1]=2;LONG same[2]{1,2},changed[2]{1,3};
    return same_runtime(bound,same,2)&&!same_runtime(bound,changed,2)&&!same_runtime(bound,same,1)&&!same_runtime(bound,nullptr,2);
}
extern "C" bool pf_watch_test_drain_gap() {
    Watch w(nullptr,nullptr,nullptr,0);w.thread_id=GetCurrentThreadId();
    MSG message{};PeekMessageW(&message,nullptr,0,0,PM_NOREMOVE);
    watch_pump(&w,[](Watch* watch){
        PostThreadMessageW(watch->thread_id,WM_APP+2,0,0);
        post_validation(watch);
    });
    bool unacknowledged=w.ack.load()==0&&!(w.policy.load()&4);
    watch_pump(&w);
    return unacknowledged&&w.ack.load()==1&&(w.policy.load()&4);
}
#endif
static void CALLBACK event(HWINEVENTHOOK,DWORD kind,HWND window,LONG object,LONG child,DWORD,DWORD generated_ms) {
    Watch* w=current_watch;if(!w||w->stop) return;
    if(kind==EVENT_OBJECT_IME_SHOW || kind==EVENT_OBJECT_IME_HIDE ||
        kind==EVENT_OBJECT_IME_CHANGE || kind==EVENT_OBJECT_TEXTEDIT_CONVERSIONTARGETCHANGED) {
        w->ime_epoch.store(2);
        return;
    }
    PfWinEventSample timing{};
    if(w->timing_enabled&&kind==EVENT_OBJECT_FOCUS&&w->focus_sequence!=MAXDWORD){
        LARGE_INTEGER tick{};
        if(QueryPerformanceCounter(&tick)&&tick.QuadPart>0)timing.qpc=static_cast<unsigned long long>(tick.QuadPart);
        timing.generated_ms=generated_ms;
        timing.sequence=++w->focus_sequence;
    }
    unsigned long action=0,relation=3,diagnostic_relation=3;
    if(kind==EVENT_OBJECT_DESTROY) {
        DWORD pid=0;GetWindowThreadProcessId(window,&pid);
        if(window==w->top||window==w->focus||(pid==w->pid&&object==OBJID_CLIENT)) action=3;
        diagnostic_relation=window==w->top||window==w->focus?2:5;
    } else if(kind==EVENT_SYSTEM_FOREGROUND) {
        action=1;relation=window==w->panel?1:window==w->top?2:3;
        diagnostic_relation=relation;
    } else if(kind==EVENT_OBJECT_FOCUS) {
        HWND root=GetAncestor(window,GA_ROOT);
        action=2;relation=root==w->panel?1:root==w->top&&window==w->focus?2:3;
        diagnostic_relation=relation==3&&root==w->top?4:relation;
    }
    PfFocusEvent focus{reinterpret_cast<unsigned long long>(window),object,child};
    if(action)apply_policy(w,action,relation,diagnostic_relation,object_class(object),child==CHILDID_SELF?1:2,action==2?&focus:nullptr,timing.sequence?&timing:nullptr);
}
static Watch* start_watch(unsigned long long top,unsigned long long focus,unsigned long long panel,DWORD pid,bool timing,bool bind_desktop) {
    auto w=new(std::nothrow) Watch(reinterpret_cast<HWND>(top),reinterpret_cast<HWND>(focus),reinterpret_cast<HWND>(panel),pid,timing);
    if(!w)return nullptr;
    try {w->thread=std::thread([w,bind_desktop] {
        current_watch=w;w->thread_id=GetCurrentThreadId();MSG message{};PeekMessageW(&message,nullptr,0,0,PM_NOREMOVE);
        auto foreground=SetWinEventHook(EVENT_SYSTEM_FOREGROUND,EVENT_SYSTEM_FOREGROUND,nullptr,event,0,0,WINEVENT_OUTOFCONTEXT);
        auto focus=SetWinEventHook(EVENT_OBJECT_FOCUS,EVENT_OBJECT_FOCUS,nullptr,event,0,0,WINEVENT_OUTOFCONTEXT);
        auto destroy=SetWinEventHook(EVENT_OBJECT_DESTROY,EVENT_OBJECT_DESTROY,nullptr,event,0,0,WINEVENT_OUTOFCONTEXT);
        if(!foreground||!focus||!destroy)invalidate(w,HooksFailed);
        HWINEVENTHOOK ime=nullptr, conversion=nullptr;
        // Product capture samples its first identity only after all three hooks
        // are installed. Changes queued during the sample go through the same pump.
        if(bind_desktop) {
            if(!pf_desktop_origin(&w->origin)) invalidate(w,HooksFailed);
            else {
                w->top=reinterpret_cast<HWND>(w->origin.window);
                w->focus=reinterpret_cast<HWND>(w->origin.focus);
                w->pid=w->origin.pid;
                // Install on this same pump before the first UIA sample. Do
                // not disable the copy-only panel if either hook is missing.
                if(w->pid) {
                    ime=SetWinEventHook(EVENT_OBJECT_IME_SHOW,EVENT_OBJECT_IME_CHANGE,nullptr,event,w->pid,0,WINEVENT_OUTOFCONTEXT);
                    conversion=SetWinEventHook(EVENT_OBJECT_TEXTEDIT_CONVERSIONTARGETCHANGED,
                        EVENT_OBJECT_TEXTEDIT_CONVERSIONTARGETCHANGED,nullptr,event,w->pid,0,WINEVENT_OUTOFCONTEXT);
                    DWORD unarmed=0;
                    if(ime && conversion)w->ime_epoch.compare_exchange_strong(unarmed,1);
                }
            }
        }
        w->ready=true;
        while(!w->stop) {
            DWORD result=MsgWaitForMultipleObjects(0,nullptr,FALSE,10,QS_ALLINPUT);
            if(result==WAIT_FAILED){invalidate(w,WaitFailed);break;}
            watch_pump(w);
        }
        if(foreground&&!UnhookWinEvent(foreground))w->cleanup_ok=false;
        if(focus&&!UnhookWinEvent(focus))w->cleanup_ok=false;
        if(destroy&&!UnhookWinEvent(destroy))w->cleanup_ok=false;
        if(ime&&!UnhookWinEvent(ime))w->cleanup_ok=false;
        if(conversion&&!UnhookWinEvent(conversion))w->cleanup_ok=false;
        current_watch=nullptr;
    });}catch(...){delete w;return nullptr;}
    const auto deadline=std::chrono::steady_clock::now()+std::chrono::milliseconds(300);
    while(!w->ready&&std::chrono::steady_clock::now()<deadline)std::this_thread::yield();
    if(!w->ready)invalidate(w,ReadyUnconfirmed);
    return w;
}
extern "C" void* pf_watch_start(unsigned long long top,unsigned long long focus,unsigned long long panel,DWORD pid,bool timing) {
    return start_watch(top,focus,panel,pid,timing,false);
}
extern "C" void* pf_desktop_watch_origin(unsigned long long panel,PfObservation* out) {
    Watch* w=start_watch(0,0,panel,0,false,true);
    if(w && w->ready.load() && !w->invalid.load()) *out=w->origin;
    return w;
}
static bool watch_current_state(Watch* w,WatchReason* reason=nullptr){
    if(!w){if(reason)*reason=Missing;return false;}
    if(!w->ready){if(reason)*reason=NotReady;return false;}
    if(w->invalid){if(reason)*reason=Invalid;return false;}
    if(w->stop){if(reason)*reason=Stopped;return false;}
    if(w->policy.load()&4){if(reason)*reason=PolicyInvalid;return false;}
    if(reason)*reason=Matched;return true;
}
extern "C" DWORD pf_desktop_ime_epoch(void* pointer) {
    auto w=static_cast<Watch*>(pointer);
    return w ? w->ime_epoch.load() : 0;
}
extern "C" bool pf_watch_current(void* pointer){
    return watch_current_state(static_cast<Watch*>(pointer)) && pf_desktop_ime_epoch(pointer)!=2;
}
#ifdef PF_TEST_FIXTURES
extern "C" bool pf_test_desktop_ime_revocation(DWORD kind) {
    Watch w(nullptr,nullptr,nullptr,1);
    w.ready=true;
    w.ime_epoch=1;
    if(!pf_watch_current(&w))return false;
    auto saved=current_watch;
    current_watch=&w;
    event(nullptr,kind,nullptr,0,0,0,0);
    bool retired=!pf_watch_current(&w);
    event(nullptr,EVENT_OBJECT_IME_HIDE,nullptr,0,0,0,0);
    current_watch=saved;
    return retired && !pf_watch_current(&w) && pf_desktop_ime_epoch(&w)==2;
}
#endif
extern "C" bool pf_watch_current_reason(void* pointer,DWORD* output){
    WatchReason reason=Matched;bool result=watch_current_state(static_cast<Watch*>(pointer),&reason);
    if(result && pf_desktop_ime_epoch(pointer)==2){reason=Invalid;result=false;}
    if(output)*output=reason;return result;
}
extern "C" bool pf_watch_valid_ex(void* pointer,PfWatchDiagnostic* out) {
    auto w=static_cast<Watch*>(pointer);if(!w)return watch_result(w,Missing,out,false);
    if(!w->ready)return watch_result(w,NotReady,out,false);
    if(w->invalid)return watch_result(w,Invalid,out,false);
    if(w->stop)return watch_result(w,Stopped,out,false);
    std::unique_lock<std::mutex> request(w->validation,std::try_to_lock);if(!request.owns_lock())return watch_result(w,ValidationUnavailable,out,false);
    WatchReason failed=PostFailed;auto ticket=post_validation(w,&failed);if(!ticket)return watch_result(w,failed,out,false);
    auto deadline=std::chrono::steady_clock::now()+std::chrono::milliseconds(100);
    while(w->ack.load()!=ticket&&!w->invalid&&!w->stop&&std::chrono::steady_clock::now()<deadline)std::this_thread::yield();
    bool unconfirmed=w->ack.load()!=ticket;if(unconfirmed)invalidate(w,AckFailure);
    WatchReason reason=Matched;bool result=watch_current_state(w,&reason);return watch_result(w,unconfirmed?AckUnconfirmed:reason,out,result);
}
extern "C" bool pf_watch_valid(void* pointer){return pf_watch_valid_ex(pointer,nullptr);}
extern "C" void pf_watch_diagnostic(void* pointer,PfWatchDiagnostic* out){watch_result(static_cast<Watch*>(pointer),SnapshotOnly,out,false);}
extern "C" bool pf_watch_return(void* pointer) {auto w=static_cast<Watch*>(pointer);if(!pf_watch_valid(w))return false;unsigned long expected=1;return w->policy.compare_exchange_strong(expected,2);}
extern "C" bool pf_watch_stop_with_timing(void* pointer,DWORD timeout,PfWinEventTiming* timing) {
    auto w=static_cast<Watch*>(pointer);if(!w)return true;w->stop=true;
    if(w->thread_id)PostThreadMessageW(w->thread_id,WM_QUIT,0,0);
    if(!w->thread.joinable()||WaitForSingleObject(w->thread.native_handle(),timeout)!=WAIT_OBJECT_0)return false;
    w->thread.join();if(!w->cleanup_ok)return false;
    if(timing&&w->timing_enabled)*timing=w->return_timing;
    delete w;return true;
}
extern "C" bool pf_watch_stop(void* pointer,DWORD timeout) {return pf_watch_stop_with_timing(pointer,timeout,nullptr);}
#ifdef PF_TEST_FIXTURES
extern "C" bool pf_watch_test_win_event_timing(PfWinEventTiming* out){
    auto w=new Watch(nullptr,nullptr,nullptr,0,true);
    w->thread=std::thread([w]{
        w->policy=2;
        const PfFocusEvent event{100,OBJID_CLIENT,-1};
        const PfWinEventSample accepted{150,11,2},rejected{250,13,4},later{300,14,5};
        apply_policy(w,2,2,2,2,2,&event,&accepted);
        apply_policy(w,2,3,4,2,2,&event,&rejected);
        apply_policy(w,2,2,2,2,2,&event,&later);
    });
    return pf_watch_stop_with_timing(w,1000,out);
}
extern "C" bool pf_watch_test_cached_snapshot(PfWatchDiagnostic* out){
    Watch w(nullptr,nullptr,nullptr,0);w.ready=true;w.policy=2;
    apply_policy(&w,2,2,2,2,2);apply_policy(&w,2,2,2,2,2);
    pf_watch_diagnostic(&w,out);
    return !pf_watch_current(&w)&&w.policy==14&&w.ticket==0&&w.ack==0&&w.thread_id==0;
}
extern "C" bool pf_watch_test_cached_current(DWORD flags,DWORD policy,DWORD* reason,bool* ordinary){
    // Stack-only cached fixture: no watch, thread, hook, window or environment probe.
    Watch w(nullptr,nullptr,nullptr,0);w.ready=(flags&1)!=0;w.invalid=(flags&2)!=0;w.stop=(flags&4)!=0;w.policy=policy;
    Watch* pointer=(flags&8)?nullptr:&w;
    bool result=pf_watch_current_reason(pointer,reason);
    if(ordinary)*ordinary=pf_watch_current(pointer);
    if(result!=pf_watch_current_reason(pointer,nullptr)){if(reason)*reason=~0UL;}return result;
}
static bool test_request_path(PfWatchDiagnostic* output=nullptr) {
    Watch w(nullptr,nullptr,nullptr,0);
    w.thread=std::thread([&w]{
        w.thread_id=GetCurrentThreadId();MSG message{};PeekMessageW(&message,nullptr,0,0,PM_NOREMOVE);w.ready=true;
        while(!w.stop){MsgWaitForMultipleObjects(0,nullptr,FALSE,10,QS_ALLINPUT);watch_pump(&w);}
    });
    auto deadline=std::chrono::steady_clock::now()+std::chrono::seconds(2);
    while(!w.ready&&std::chrono::steady_clock::now()<deadline)std::this_thread::yield();
    PfWatchDiagnostic diagnostic{};
    bool normal=pf_watch_valid_ex(&w,&diagnostic)&&w.ack.load()==1&&diagnostic.reason==Matched;
    w.policy=2;apply_policy(&w,2,2,2,2,2);apply_policy(&w,2,2,2,2,2);
    bool policy=!pf_watch_valid_ex(&w,&diagnostic)&&diagnostic.reason==PolicyInvalid&&diagnostic.event==2&&diagnostic.previous==10&&diagnostic.next==14;
    if(output)*output=diagnostic;
    // Fixture-only reset permits independent failure injections on the private queue.
    w.policy=0;w.first_event=0;
    bool busy=false;
    std::promise<void> holding,release;auto held=holding.get_future();auto gate=release.get_future();
    std::thread holder([&]{std::lock_guard<std::mutex> request(w.validation);holding.set_value();gate.wait();});
    if(held.wait_for(std::chrono::seconds(2))==std::future_status::ready){auto previous=w.ticket.load();busy=!pf_watch_valid_ex(&w,&diagnostic)&&w.ticket.load()==previous&&diagnostic.reason==ValidationUnavailable;}
    release.set_value();holder.join();
    w.ticket=~0UL;bool overflow=!pf_watch_valid_ex(&w,&diagnostic)&&w.invalid.load()&&diagnostic.reason==TicketExhausted&&diagnostic.invalid_source==TicketFailure;
    w.stop=true;PostThreadMessageW(w.thread_id,WM_QUIT,0,0);w.thread.join();
    Watch failed(nullptr,nullptr,nullptr,0);failed.ready=true;
    bool failed_post=!pf_watch_valid_ex(&failed,&diagnostic)&&failed.invalid.load()&&diagnostic.reason==PostFailed&&diagnostic.invalid_source==PostFailure;
    return normal&&policy&&busy&&overflow&&failed_post&&!pf_watch_current(&w);
}
extern "C" bool pf_watch_test_request_path(){return test_request_path();}
extern "C" bool pf_watch_test_diagnostics(PfWatchDiagnostic* output){
    bool requests=test_request_path(output);PfWatchDiagnostic diagnostic{};
    bool missing=!pf_watch_valid_ex(nullptr,&diagnostic)&&diagnostic.reason==Missing;
    Watch bare(nullptr,nullptr,nullptr,0);
    bool not_ready=!pf_watch_valid_ex(&bare,&diagnostic)&&diagnostic.reason==NotReady;
    bare.ready=true;bare.stop=true;
    bool stopped=!pf_watch_valid_ex(&bare,&diagnostic)&&diagnostic.reason==Stopped;
    bare.stop=false;invalidate(&bare,WaitFailed);
    bool invalid=!pf_watch_valid_ex(&bare,&diagnostic)&&diagnostic.reason==Invalid&&diagnostic.invalid_source==WaitFailed;
    Watch first(nullptr,nullptr,nullptr,0);first.policy=2;
    apply_policy(&first,2,2,2,object_class(OBJID_CLIENT),2);bool accepted=first.policy==10&&first.first_event==0;
    apply_policy(&first,2,2,2,object_class(OBJID_CLIENT),2);auto cause=first.first_event.load();
    apply_policy(&first,3,3,5,object_class(OBJID_CARET),1);pf_watch_diagnostic(&first,&diagnostic);
    bool pinned=first.first_event==cause&&diagnostic.reason==SnapshotOnly&&diagnostic.event==2&&diagnostic.relation==2&&diagnostic.object==2&&diagnostic.child==2&&diagnostic.previous==10&&diagnostic.next==14;
    Watch stalled(nullptr,nullptr,nullptr,0);std::promise<void> queued,release;auto ready=queued.get_future();auto gate=release.get_future();
    std::thread thread([&]{stalled.thread_id=GetCurrentThreadId();MSG message{};PeekMessageW(&message,nullptr,0,0,PM_NOREMOVE);queued.set_value();gate.wait();watch_pump(&stalled);});
    bool queued_ready=ready.wait_for(std::chrono::seconds(2))==std::future_status::ready;stalled.ready=true;
    bool no_ack=queued_ready&&!pf_watch_valid_ex(&stalled,&diagnostic)&&diagnostic.reason==AckUnconfirmed&&diagnostic.invalid_source==AckFailure;
    release.set_value();thread.join();
    bool late=!pf_watch_valid_ex(&stalled,&diagnostic)&&diagnostic.reason==Invalid&&!pf_watch_current(&stalled);
    return requests&&missing&&not_ready&&stopped&&invalid&&accepted&&pinned&&no_ack&&late;
}
#endif
