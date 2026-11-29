#include "SelfTest.hpp"

int wmain(int argc, wchar_t** argv) {
    try {
        if (argc == 2 && std::wstring_view(argv[1]) == L"--self-test") {
            std::array<wchar_t, 2048> fixture{};
            const DWORD length = GetEnvironmentVariableW(L"PINFEATHER_EDITOR_SELF_TEST_PEER", fixture.data(),
                                                           static_cast<DWORD>(fixture.size()));
            if (!length) return self_test();
            if (length >= fixture.size() || !canonical_executable(fixture.data())) return 2;
            const bool late = GetEnvironmentVariableW(L"PINFEATHER_EDITOR_SELF_TEST_LATE_LOCK", nullptr, 0) != 0;
            const bool all = GetEnvironmentVariableW(L"PINFEATHER_EDITOR_SELF_TEST_SELECT_ALL", nullptr, 0) != 0;
            return EditorWindow(fixture.data(), nullptr, true, late, all).run();
        }
        if ((argc == 4 || argc == 6) && std::wstring_view(argv[1]) == L"--serve" &&
            std::wstring_view(argv[2]) == L"--pinfeather-exe" && canonical_executable(argv[3]) &&
            (argc == 4 || std::wstring_view(argv[4]) == L"--trace")) {
            FILE* output = nullptr;
            if (argc == 6 && (_wfopen_s(&output, argv[5], L"wx") || !output)) {
                std::fputs("Could not create a new trace file.\n", stderr);
                return 2;
            }
            std::unique_ptr<FILE, decltype(&std::fclose)> trace(output, std::fclose);
            const int status = EditorWindow(argv[3], trace.get()).run();
            if (trace) std::fputs("server_exit -\n", trace.get());
            return status;
        }
        std::fputs("Use --self-test or --serve --pinfeather-exe <absolute exe path> [--trace <new file>].\n", stderr);
        return 2;
    } catch (const std::exception& error) {
        std::fprintf(stderr, "%s\n", error.what());
        return 1;
    }
}
