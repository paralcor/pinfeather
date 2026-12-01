#include "SelfTest.hpp"

struct ProductPair {
    std::wstring host;
    std::wstring editor;
    editor_pairing::Key key;
};

static std::optional<ProductPair> resolve_pair(const wchar_t* explicit_host, editor_pairing::PathStatus& failure) {
    using namespace editor_pairing;
    const auto current = current_exe();
    if (!current) return std::nullopt;
    const auto editor = lock_exe(*current, failure);
    if (!editor) return std::nullopt;
    const std::wstring host_path = explicit_host ? explicit_host :
        editor->path.substr(0, editor->path.find_last_of(L'\\') + 1) + host_exe;
    const auto host = lock_exe(host_path, failure);
    if (!host) return std::nullopt;
    auto pair_key = key(editor->path, host->path);
    if (!pair_key) return std::nullopt;
    return ProductPair{host->path, editor->path, std::move(*pair_key)};
}

static int report_error(int status, const char* message, bool noninteractive) {
    const HANDLE stream = GetStdHandle(STD_ERROR_HANDLE);
    if (stream && stream != INVALID_HANDLE_VALUE && GetFileType(stream) != FILE_TYPE_UNKNOWN) {
        std::fputs(message, stderr);
        std::fputc('\n', stderr);
    } else if (!noninteractive) {
        const auto wide = wire::utf16(message);
        MessageBoxW(nullptr, wide ? wide->c_str() : L"配套编辑器启动失败。", L"片羽配套编辑器",
                    MB_OK | MB_ICONERROR);
    }
    return status;
}

struct ReadyCandidate {
    HWND window;
    DWORD pid;
};

static std::optional<ReadyCandidate> verify_ready(HWND window, const ProductPair& pair) {
    const auto marker = [&] {
        return IsWindowVisible(window) && !GetWindow(window, GW_OWNER) &&
            GetPropW(window, editor_pairing::ready_property) == editor_pairing::ready_value(pair.key.ready_tag);
    };
    if (!marker()) return std::nullopt;
    wchar_t cls[64]{};
    if (!GetClassNameW(window, cls, static_cast<int>(std::size(cls))) ||
        std::wstring_view(cls) != editor_pairing::window_class) return std::nullopt;
    DWORD pid = 0;
    if (!GetWindowThreadProcessId(window, &pid) || !pid) return std::nullopt;
    const Handle process(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE, FALSE, pid));
    if (!process || !process_matches(process.get(), pair.editor, true)) return std::nullopt;
    DWORD current = 0;
    if (!GetWindowThreadProcessId(window, &current) || current != pid || !marker()) return std::nullopt;
    return ReadyCandidate{window, pid};
}

static std::optional<ReadyCandidate> find_ready(const ProductPair& pair) {
    struct Search {
        const ProductPair& pair;
        std::optional<ReadyCandidate> match;
        static BOOL CALLBACK window(HWND hwnd, LPARAM data) {
            auto& search = *reinterpret_cast<Search*>(data);
            const auto candidate = verify_ready(hwnd, search.pair);
            if (!candidate) return TRUE;
            if (search.match) return FALSE;
            search.match = candidate;
            return TRUE;
        }
    } search{pair, std::nullopt};
    if (!EnumWindows(Search::window, reinterpret_cast<LPARAM>(&search))) return std::nullopt;
    return search.match;
}

static int hand_off(const ProductPair& pair, bool noninteractive) {
    const auto deadline = GetTickCount64() + 2000;
    do {
        if (const auto candidate = find_ready(pair)) {
            const auto ready = verify_ready(candidate->window, pair);
            if (ready && ready->pid == candidate->pid) {
                if (IsIconic(ready->window)) ShowWindowAsync(ready->window, SW_RESTORE);
                SetForegroundWindow(ready->window);
                return editor_pairing::handoff_exit_code;
            }
        }
        Sleep(20);
    } while (GetTickCount64() < deadline);
    return report_error(editor_pairing::handoff_timeout_exit_code, "编辑器正在启动或暂未就绪。", noninteractive);
}

int wmain(int argc, wchar_t** argv) {
    const std::wstring_view mode = argc > 1 ? argv[1] : L"";
    const bool serve = mode == L"--serve";
    const bool self_test_mode = mode == L"--self-test";
    const bool noninteractive = serve || self_test_mode;
    if (noninteractive) {
        _set_abort_behavior(0, _WRITE_ABORT_MSG | _CALL_REPORTFAULT);
        SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX);
    }
    try {
        if (argc == 2 && self_test_mode) {
            std::array<wchar_t, 2048> fixture{};
            const DWORD length = GetEnvironmentVariableW(L"PINFEATHER_EDITOR_SELF_TEST_PEER", fixture.data(),
                                                           static_cast<DWORD>(fixture.size()));
            if (!length) return self_test();
            if (length >= fixture.size() || !canonical_executable(fixture.data()))
                return report_error(2, "Invalid editor self-test peer path.", true);
            const bool late = GetEnvironmentVariableW(L"PINFEATHER_EDITOR_SELF_TEST_LATE_LOCK", nullptr, 0) != 0;
            const bool all = GetEnvironmentVariableW(L"PINFEATHER_EDITOR_SELF_TEST_SELECT_ALL", nullptr, 0) != 0;
            return EditorWindow(fixture.data(), nullptr, true, late, all).run();
        }
        const bool guarded_start = serve && argc > 4 && std::wstring_view(argv[4]) == L"--startup-job-v1";
        const int args = guarded_start ? 7 : (serve ? 4 : 1);
        if ((argc != args && argc != args + 2) ||
            (serve && std::wstring_view(argv[2]) != L"--pinfeather-exe") ||
            (argc == args + 2 && std::wstring_view(argv[args]) != L"--trace")) {
            return report_error(2, "Use [--serve --pinfeather-exe <absolute exe path>] [--trace <new file>] or --self-test.",
                                noninteractive);
        }
        auto startup_job = guarded_start ? editor_pairing::startup_job_name(argv[5]) : std::nullopt;
        if (guarded_start && !startup_job) return report_error(2, "Invalid editor startup Job nonce.", true);
        editor_pairing::PathStatus failure{};
        const auto pair = resolve_pair(serve ? argv[3] : nullptr, failure);
        if (!pair) {
            switch (failure) {
            case editor_pairing::PathStatus::Missing:
                return report_error(4, "missing: 找不到配套的 pinfeather.exe。", noninteractive);
            case editor_pairing::PathStatus::Busy:
                return report_error(4, "busy: 配套程序文件被占用，请稍后重试。", noninteractive);
            case editor_pairing::PathStatus::Reparse:
                return report_error(4, "reparse_in_path: 请将配套程序移至非同步、非联接的本地目录。", noninteractive);
            default:
                return report_error(4, "invalid: 无法验证片羽和配套编辑器的路径。", noninteractive);
            }
        }
        DWORD reservation_error = ERROR_SUCCESS;
        const Handle reservation = guarded_start ? editor_pairing::claim_startup_reservation(
            pair->key.startup_reservation, editor_pairing::startup_reservation_handle(argv[6])) :
            editor_pairing::reserve_startup_pair(pair->key.startup_reservation, reservation_error);
        if (!reservation) {
            if (reservation_error == ERROR_ALREADY_EXISTS) return hand_off(*pair, noninteractive);
            return report_error(1, "Editor startup reservation unavailable.", noninteractive);
        }
        const editor_pairing::MutexClaim claim(pair->key.mutex_name);
        if (claim.status() == editor_pairing::MutexStatus::Occupied) return hand_off(*pair, noninteractive);
        if (claim.status() != editor_pairing::MutexStatus::Acquired)
            return report_error(1, "无法取得配套编辑器的单实例锁。", noninteractive);
        FILE* output = nullptr;
        if (argc == args + 2 && (_wfopen_s(&output, argv[args + 1], L"wx") || !output)) {
            return report_error(2, "Could not create a new trace file.", noninteractive);
        }
        std::unique_ptr<FILE, decltype(&std::fclose)> trace(output, std::fclose);
        const int status = EditorWindow(pair->host, trace.get(), false, false, false, pair->key.ready_tag,
                                        startup_job.value_or(L"")).run();
        if (trace) std::fputs("server_exit -\n", trace.get());
        return status == 0 ? 0 : report_error(status, "配套编辑器异常退出。", noninteractive);
    } catch (const std::exception& error) {
        return report_error(1, error.what(), noninteractive);
    }
}
