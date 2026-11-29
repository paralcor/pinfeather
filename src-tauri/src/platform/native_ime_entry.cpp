#include "native_ime_runtime.h"
#ifdef PF_IME_DLL_BUILD
extern "C" BOOL WINAPI DllMain(HINSTANCE instance,DWORD reason,LPVOID){
    if(reason==DLL_PROCESS_ATTACH)pf_ime::module_attached(instance);
    return TRUE;
}
#define PF_IME_EXPORT __declspec(dllexport)
#else
#define PF_IME_EXPORT
#endif
extern "C" PF_IME_EXPORT LRESULT CALLBACK PinfeatherImeGetMsgProc(int code,WPARAM w,LPARAM l){return pf_ime::hook_message(code,w,l);}
