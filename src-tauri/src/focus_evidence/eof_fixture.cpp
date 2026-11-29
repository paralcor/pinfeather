#include <windows.h>

// Test-only entry without CRT/Node stdout duplicates. No UIA, input or windows.
extern "C" void fixture_entry() {
    CloseHandle(GetStdHandle(STD_OUTPUT_HANDLE));
    Sleep(5000);
    ExitProcess(71);
}
