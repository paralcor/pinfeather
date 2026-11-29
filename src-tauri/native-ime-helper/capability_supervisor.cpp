// Private owner for one pinned metadata reader. No product IME source.
#include <algorithm>
#include <cstdint>
#include <cstdio>
#include <cwchar>
#include <limits>
#include <map>
#include <string>
#include <vector>
#ifndef PF_S1_PROBE_SHA
#error Build with build-probe.ps1 and its pinned supervisor header.
#endif

#ifndef PF_C3A_REVOCATION
#define PF_C3A_REVOCATION 0
#endif
#ifndef PF_SELECTION_SUPERVISION
#define PF_SELECTION_SUPERVISION 0
#endif
#if PF_SELECTION_SUPERVISION
#if PF_C3A_REVOCATION
#error Selection and C3a profiles are mutually exclusive.
#endif
#define PF_SELECTION_CONTRACT_ONLY
#include "selection_entry.cpp"
#undef PF_SELECTION_CONTRACT_ONLY
#endif
namespace s1 {
constexpr bool RevokeProfile=PF_C3A_REVOCATION!=0;
#if PF_SELECTION_SUPERVISION
constexpr const char* InnerKind="native-ime-selection-reader";
constexpr const char* OuterKind="native-ime-selection-supervision";
#else
constexpr const char* InnerKind=RevokeProfile?"native-ime-c3a-revocation":"native-ime-c1";
constexpr const char* OuterKind=RevokeProfile?"native-ime-c3a-revocation-supervision":"native-ime-c1-supervision";
#endif
using u64 = std::uint64_t;
using u32 = std::uint32_t;
#if PF_SELECTION_SUPERVISION
constexpr const wchar_t* Root=PF_SELECTION_ROOT;
constexpr const wchar_t* ProbePath=PF_SELECTION_PROBE_PATH;
#else
constexpr const wchar_t* Root = L"D:\\Develop\\Misc Workspace\\archive\\pinfeather-native-ime-capability-c1";
constexpr const wchar_t* ProbePath=PF_C1_PROBE_PATH;
#endif
constexpr u64 WallMs = 90000, KillWaitMs = 5000;
constexpr u32 CreationFlags = 0x00000004 | 0x08000000 | 0x00080000;
struct Config { std::string trial, authorization_sha; };
struct File { std::string bytes, sha; };
struct JobPolicy { bool kill_on_close = true, inheritable = false, breakaway = false; u32 active_limit = 1; };
struct Launch {
    std::wstring application;
    std::vector<std::wstring> arguments;
    u32 flags = CreationFlags;
    bool std_handles_only = true, inherit_job = false;
#if PF_SELECTION_SUPERVISION
    selection_entry::Mode mode=selection_entry::Mode::CaptureOnly;
#endif
};
enum class Wait { Signaled, Timeout, Failed };
enum class Reason { Rejected, StartupFailed, NaturalExit, Timeout, Cancelled, WaitFailed, TerminationUnconfirmed, OutputFailed };
struct Result {
    Reason reason = Reason::Rejected;
    bool child_created = false, exit_confirmed = false, deadline_exceeded = false;
    bool termination_requested = false, termination_succeeded = false;
    bool exit_code_known = false;
    u32 exit_code = 0;
    u64 elapsed = 0;
};
class Ops {
public:
    virtual bool own_image(File&) = 0;
    virtual bool read_locked(const std::wstring&, unsigned, File&) = 0;
    virtual bool consume(const Config&) = 0;
    virtual u64 now() = 0;
    virtual bool cancelled() = 0;
    virtual bool create_job(const JobPolicy&) = 0;
    virtual bool create_child(const Launch&) = 0;
    virtual bool verify_child() = 0;
    virtual bool resume() = 0;
    virtual Wait wait(u32) = 0;
    virtual bool exit_code(u32&) = 0;
    virtual bool terminate(bool through_job) = 0;
#if PF_SELECTION_SUPERVISION
    virtual bool validate_output(const Config&,u32) = 0;
#endif
    virtual void close_resources() noexcept = 0;
    virtual ~Ops() = default;
};
bool hex(const std::string& value, unsigned length) {
    return value.size() == length && value.find_first_not_of("0123456789abcdef") == value.npos && value.find_first_not_of('0') != value.npos;
}
bool valid(const Config& c) { return hex(c.trial, 32) && hex(c.authorization_sha, 64); }
std::wstring wide(const std::string& value) { return {value.begin(), value.end()}; }
std::string ascii(const std::wstring& value) {
    std::string result;
    for (auto ch : value) { if (ch < 32 || ch > 126) return {}; result += char(ch); }
    return result;
}
bool parse(const std::vector<std::wstring>& args, Config& out) {
    if (args.size() != 4) return false;
    std::map<std::wstring, std::wstring> fields;
    for (unsigned i = 0; i < args.size(); i += 2) {
        if (args[i] != L"--trial" && args[i] != L"--supervision-authorization-sha256") return false;
        if (!fields.emplace(args[i], args[i + 1]).second) return false;
    }
    Config c{ascii(fields[L"--trial"]), ascii(fields[L"--supervision-authorization-sha256"])};
    if (!valid(c)) return false;
    out = c; return true;
}
std::wstring authorization_path(const Config& c, bool outer) {
    return std::wstring(Root) + (outer ? L"\\supervision-authorizations\\" : L"\\authorizations\\") + wide(c.trial) + L".auth";
}
std::wstring trial_path(const Config& c, bool supervision) {
    return std::wstring(Root) + (supervision ? L"\\supervision\\" : L"\\trials\\") + wide(c.trial);
}
bool number(const std::string& text, u64& out) {
    if (text.empty() || text.size() > 20) return false;
    out = 0;
    for (auto ch : text) {
        if (ch < '0' || ch > '9' || out > (UINT64_MAX - unsigned(ch - '0')) / 10) return false;
        out = out * 10 + unsigned(ch - '0');
    }
    return true;
}
bool fields(const std::string& bytes, std::map<std::string, std::string>& out) {
    if (bytes.empty() || bytes.size() > 8192 || bytes.back() != '\n') return false;
    std::map<std::string, std::string> parsed;
    for (std::size_t pos = 0; pos < bytes.size();) {
        auto end = bytes.find('\n', pos); auto line = bytes.substr(pos, end - pos); pos = end + 1;
        if (!line.empty() && line.back() == '\r') line.pop_back();
        for (unsigned char ch : line) if (ch < 32 || ch > 126) return false;
        auto equal = line.find('=');
        if (equal == line.npos || !equal || equal + 1 == line.size() || !parsed.emplace(line.substr(0, equal), line.substr(equal + 1)).second) return false;
    }
    out = std::move(parsed); return true;
}
bool version_label(const std::string& value) {
    if (value.empty() || value.size() > 32 || value.front() == '.' || value.back() == '.' || std::count(value.begin(), value.end(), '.') != 3) return false;
    unsigned digits = 0;
    for (auto ch : value) { if (ch == '.') { if (!digits) return false; digits = 0; } else if (ch < '0' || ch > '9' || ++digits > 8) return false; }
    return true;
}
bool fixed_fields(const std::map<std::string, std::string>& got, const std::map<std::string, std::string>& fixed) {
    for (const auto& pair : fixed) { auto it = got.find(pair.first); if (it == got.end() || it->second != pair.second) return false; }
    return true;
}
bool prepare(const Config& c, Ops& ops, Launch& launch) {
    if (!valid(c) || ops.cancelled()) return false;
#if PF_SELECTION_SUPERVISION
    File own,outer,inner,probe,manifest;
    if(!ops.own_image(own)||!hex(own.sha,64)||!ops.read_locked(authorization_path(c,true),8192,outer)||outer.sha!=c.authorization_sha)return false;
    std::map<std::string,std::string> grant;
    if(!fields(outer.bytes,grant)||grant.size()!=11||!fixed_fields(grant,{
        {"schema","2"},{"kind",OuterKind},{"trial",c.trial},{"supervisor_sha256",own.sha},{"probe_sha256",PF_S1_PROBE_SHA},
        {"wall_ms","90000"},{"kill_wait_ms","5000"},{"terminate_owned_child_on_timeout","yes"},{"metadata_only","yes"},{"no_product_permission","yes"}}))return false;
    auto inner_sha=grant.find("probe_authorization_sha256");
    if(inner_sha==grant.end()||!hex(inner_sha->second,64)||!ops.read_locked(authorization_path(c,false),8192,inner)||inner.sha!=inner_sha->second)return false;
    selection_entry::Grant selected;selection_entry::Config child{c.trial,inner.sha};
    if(!selection_entry::authorize(child,inner.bytes,inner.sha,PF_S1_PROBE_SHA,selected)||
        !ops.read_locked(ProbePath,16*1024*1024,probe)||probe.sha!=PF_S1_PROBE_SHA||
        !ops.read_locked(PF_SELECTION_MANIFEST_PATH,65536,manifest)||manifest.sha!=PF_SELECTION_MANIFEST_SHA)return false;
    launch.application=ProbePath;launch.arguments={L"--trial",wide(c.trial),L"--authorization-sha256",wide(inner.sha)};launch.mode=selected.mode;
#else
    File own, outer, inner, probe, manifest, dll;
    if (!ops.own_image(own) || !hex(own.sha, 64) || !ops.read_locked(authorization_path(c, true), 8192, outer) || outer.sha != c.authorization_sha) return false;
    std::map<std::string, std::string> grant;
    if (!fields(outer.bytes, grant) || grant.size() != 12 || !fixed_fields(grant, {
        {"schema", "1"}, {"kind", OuterKind}, {"trial", c.trial}, {"supervisor_sha256", own.sha}, {"probe_sha256", PF_S1_PROBE_SHA},
        {"wall_ms", "90000"}, {"kill_wait_ms", "5000"}, {"terminate_owned_child_on_timeout", "yes"}, {"retain_until_target_exit", "yes"}, {"metadata_only", "yes"}, {"no_product_permission", "yes"}})) return false;
    auto inner_sha = grant.find("probe_authorization_sha256");
    if (inner_sha == grant.end() || !hex(inner_sha->second, 64) || !ops.read_locked(authorization_path(c, false), 8192, inner) || inner.sha != inner_sha->second) return false;
    std::map<std::string, std::string> input;
    if (!fields(inner.bytes, input) || input.size() != 20 || !fixed_fields(input, {
        {"schema", "1"}, {"kind", InnerKind}, {"trial", c.trial}, {"probe_sha256", PF_S1_PROBE_SHA}, {"dll_sha256", PF_C1_DLL_SHA}, {"build_id", PF_C1_BUILD_ID},
        {"ime_profile", "microsoft-pinyin-declared"}, {"retain_until_target_exit", "yes"}, {"metadata_only", "yes"}, {"no_product_permission", "yes"}})) return false;
    std::map<std::string, u64> n;
    for (const auto* key : {"pid", "tid", "process_created", "thread_created", "window", "focus", "duration_ms", "requests", "interval_ms"}) {
        auto it = input.find(key); u64 value = 0;
        if (it == input.end() || !number(it->second, value)) return false;
        n[key] = value;
    }
    if (!n["pid"] || n["pid"] > UINT32_MAX || !n["tid"] || n["tid"] > UINT32_MAX || !n["process_created"] || !n["thread_created"] || !n["window"] || !n["focus"] ||
        !n["duration_ms"] || n["duration_ms"] > 80000 || !n["requests"] || n["requests"] > 24 || n["interval_ms"] > 90000 ||
        (RevokeProfile ? (n["requests"]!=2 || n["interval_ms"]!=0 || n["duration_ms"]!=45000) :
        (n["requests"] > 1 && (n["interval_ms"] < 1000 || n["interval_ms"] * (n["requests"] - 1) >= n["duration_ms"])))) return false;
    auto edge = input.find("edge_version"); if (edge == input.end() || !version_label(edge->second)) return false;
    if (!ops.read_locked(PF_C1_PROBE_PATH, 16 * 1024 * 1024, probe) || probe.sha != PF_S1_PROBE_SHA ||
        !ops.read_locked(PF_C1_MANIFEST_PATH, 65536, manifest) || manifest.sha != PF_C1_MANIFEST_SHA ||
        !ops.read_locked(PF_C1_DLL_PATH, 16 * 1024 * 1024, dll) || dll.sha != PF_C1_DLL_SHA) return false;
    launch.application = PF_C1_PROBE_PATH;
    launch.arguments = {L"--dll", PF_C1_DLL_PATH, L"--manifest", PF_C1_MANIFEST_PATH, L"--authorization", authorization_path(c, false), L"--output", trial_path(c, false),
        L"--trial", wide(c.trial), L"--authorization-sha256", wide(inner.sha)};
    for (const auto& pair : std::vector<std::pair<const wchar_t*, const char*>>{{L"--pid","pid"},{L"--tid","tid"},{L"--process-created","process_created"},{L"--thread-created","thread_created"},
        {L"--window","window"},{L"--focus","focus"},{L"--duration-ms","duration_ms"},{L"--requests","requests"},{L"--interval-ms","interval_ms"}}) {
        launch.arguments.emplace_back(pair.first); launch.arguments.emplace_back(std::to_wstring(n[pair.second]));
    }
#endif
    return !ops.cancelled();
}
std::wstring quote(const std::wstring& value) {
    std::wstring result = L"\""; unsigned slashes = 0;
    for (auto ch : value) {
        if (ch == L'\\') { ++slashes; continue; }
        result.append(ch == L'"' ? slashes * 2 + 1 : slashes, L'\\'); slashes = 0; result += ch;
    }
    result.append(slashes * 2, L'\\'); return result + L'"';
}
std::wstring command_line(const Launch& launch) {
    auto text = quote(launch.application);
    for (const auto& arg : launch.arguments) text += L" " + quote(arg);
    return text;
}
const char* reason_name(Reason value) {
    switch (value) {
    case Reason::Rejected: return "rejected"; case Reason::StartupFailed: return "startup_failed";
    case Reason::NaturalExit: return "natural_exit"; case Reason::Timeout: return "timeout";
    case Reason::Cancelled: return "cancelled"; case Reason::WaitFailed: return "wait_failed";
    case Reason::TerminationUnconfirmed: return "termination_unconfirmed"; default: return "output_failed";
    }
}
bool success(const Result& result) { return result.reason == Reason::NaturalExit && result.exit_confirmed && result.exit_code_known && !result.exit_code && !result.deadline_exceeded; }
std::string result_json(const Config& c, const Result& r) {
    auto boolean = [](bool value) { return value ? "true" : "false"; };
    return std::string(
#if PF_SELECTION_SUPERVISION
        "{\"schema\":2,\"kind\":\"selection_supervision_result\",\"trial\":\""
#else
        "{\"schema\":1,\"kind\":\"c1_supervision_result\",\"trial\":\""
#endif
        ) + (valid(c) ? c.trial : "") + "\",\"reason\":\"" + reason_name(r.reason) +
        "\",\"child_created\":" + boolean(r.child_created) + ",\"child_exit_confirmed\":" + boolean(r.exit_confirmed) + ",\"child_exit_code\":" + (r.exit_code_known ? std::to_string(r.exit_code) : "null") +
        ",\"deadline_exceeded\":" + boolean(r.deadline_exceeded) + ",\"termination_requested\":" + boolean(r.termination_requested) + ",\"termination_call_succeeded\":" + boolean(r.termination_succeeded) +
        ",\"elapsed_ms\":" + std::to_string(r.elapsed) + ",\"service_retirement\":\"unconfirmed\",\"product_permission\":false}\n";
}
Result run(const Config& c, Ops& ops) {
    struct Cleanup { Ops& ops; ~Cleanup() { ops.close_resources(); } } cleanup{ops};
    Result result;
    u64 start = 0, last = 0, end = 0;
    bool started = false, verified = false;
    auto clock = [&]() {
        auto current = ops.now();
        if (current < last) return false;
        last = current; result.elapsed = current - start;
        result.deadline_exceeded = current >= end;
        return true;
    };
    auto boundary = [&]() {
        if (!clock()) { result.reason = Reason::WaitFailed; return false; }
        if (result.deadline_exceeded) { result.reason = Reason::Timeout; return false; }
        if (ops.cancelled()) { result.reason = Reason::Cancelled; return false; }
        return true;
    };
    auto confirm = [&]() {
        result.exit_confirmed = true;
        result.exit_code_known = ops.exit_code(result.exit_code);
        if (!result.exit_code_known) result.reason = Reason::WaitFailed;
#if PF_SELECTION_SUPERVISION
        if(result.reason==Reason::NaturalExit&&result.exit_code_known){
            if(!ops.validate_output(c,result.exit_code))result.reason=Reason::OutputFailed;
            boundary();
        }
#endif
    };
    auto stop = [&]() {
        if (!result.child_created || result.exit_confirmed) return;
        if (result.termination_requested) { result.reason = Reason::TerminationUnconfirmed; return; }
        if (ops.wait(0) == Wait::Signaled) { confirm(); return; }
        result.termination_requested = true;
        result.termination_succeeded = ops.terminate(verified);
        auto stop_start = ops.now();
        if (stop_start < last || stop_start > UINT64_MAX - KillWaitMs) {
            result.reason = Reason::TerminationUnconfirmed; return;
        }
        auto stop_end = stop_start + KillWaitMs;
        for (;;) {
            auto current = ops.now();
            if (current < stop_start || current < last) { result.reason = Reason::TerminationUnconfirmed; return; }
            last = current; result.elapsed = current - start;
            auto waited = ops.wait(u32(std::min<u64>(250, stop_end > current ? stop_end - current : 0)));
            if (waited == Wait::Signaled) {
                confirm(); auto final_time = ops.now(); if (final_time >= last) result.elapsed = final_time - start;
                return;
            }
            if (waited == Wait::Failed || current >= stop_end) { result.reason = Reason::TerminationUnconfirmed; return; }
        }
    };
    try {
        if (ops.cancelled()) { result.reason = Reason::Cancelled; return result; }
        Launch launch;
        if (!prepare(c, ops, launch)) { if (ops.cancelled()) result.reason = Reason::Cancelled; return result; }
        if (!ops.consume(c)) return result;
        start = last = ops.now();
        if (start > UINT64_MAX - WallMs) return result;
        end = start + WallMs; started = true;
        if (!boundary()) return result;
        result.reason = Reason::StartupFailed;
        if (!ops.create_job(JobPolicy{})) { boundary(); return result; }
        if (!boundary()) return result;
        if (!ops.create_child(launch)) { boundary(); return result; }
        result.child_created = true;
        verified = ops.verify_child();
        if (!verified) { boundary(); stop(); return result; }
        if (!boundary()) { stop(); return result; }
        if (!ops.resume()) { boundary(); stop(); return result; }
        for (;;) {
            auto waited = ops.wait(0);
            if (waited == Wait::Signaled) {
                result.reason = Reason::NaturalExit;
                boundary(); confirm(); return result;
            }
            if (waited == Wait::Failed) { result.reason = Reason::WaitFailed; stop(); return result; }
            if (!boundary()) { stop(); return result; }
            waited = ops.wait(u32(std::min<u64>(250, end - last)));
            if (waited == Wait::Failed) { result.reason = Reason::WaitFailed; stop(); return result; }
            if (waited == Wait::Signaled) {
                result.reason = Reason::NaturalExit;
                boundary(); confirm(); return result;
            }
        }
    } catch (...) {
        result.reason = started ? Reason::StartupFailed : Reason::Rejected;
        try { stop(); } catch (...) { result.reason = Reason::TerminationUnconfirmed; }
        return result;
    }
}
} // namespace s1

#ifndef PF_SUPERVISOR_TESTS
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#ifndef _WIN32_WINNT
#define _WIN32_WINNT 0x0A00
#endif
#include <Windows.h>
#include <bcrypt.h>
#include <array>
#include <atomic>
#include <utility>

namespace s1 {
static_assert(CreationFlags == (CREATE_SUSPENDED | CREATE_NO_WINDOW | EXTENDED_STARTUPINFO_PRESENT), "creation policy");
class Handle {
    HANDLE value_ = INVALID_HANDLE_VALUE;
public:
    Handle() = default;
    explicit Handle(HANDLE value) : value_(value) {}
    Handle(const Handle&) = delete;
    Handle& operator=(const Handle&) = delete;
    Handle(Handle&& other) noexcept : value_(std::exchange(other.value_, INVALID_HANDLE_VALUE)) {}
    Handle& operator=(Handle&& other) noexcept { reset(); value_ = std::exchange(other.value_, INVALID_HANDLE_VALUE); return *this; }
    ~Handle() { reset(); }
    bool good() const { return value_ && value_ != INVALID_HANDLE_VALUE; }
    HANDLE get() const { return value_; }
    void reset() noexcept { if (good()) CloseHandle(value_); value_ = INVALID_HANDLE_VALUE; }
};
bool physical_path(const std::wstring& path, bool directory) {
    if (path.size() < 4 || path.size() > 32760 || !((path[0] >= L'A' && path[0] <= L'Z') || (path[0] >= L'a' && path[0] <= L'z')) || path[1] != L':' || path[2] != L'\\' || path.back() == L'\\') return false;
    for (std::size_t start = 3; start < path.size();) {
        auto end = path.find(L'\\', start); if (end == path.npos) end = path.size();
        auto part = path.substr(start, end - start);
        if (part.empty() || part.back() == L'.' || part.back() == L' ') return false;
        for (auto ch : part) if (ch < 32 || std::wstring(L"/:\"<>|?*").find(ch) != std::wstring::npos) return false;
        auto attributes = GetFileAttributesW(path.substr(0, end).c_str());
        if (attributes == INVALID_FILE_ATTRIBUTES || (attributes & FILE_ATTRIBUTE_REPARSE_POINT)) return false;
        if (bool(attributes & FILE_ATTRIBUTE_DIRECTORY) != (end < path.size() || directory)) return false;
        start = end + 1;
    }
    return true;
}
bool exact_handle_path(HANDLE handle, const std::wstring& expected) {
    std::array<wchar_t, 32768> path{};
    auto length = GetFinalPathNameByHandleW(handle, path.data(), DWORD(path.size()), FILE_NAME_NORMALIZED | VOLUME_NAME_DOS);
    if (!length || length >= path.size()) return false;
    const wchar_t* actual = path.data();
    if (std::wcsncmp(actual, L"\\\\?\\", 4) == 0) actual += 4;
    return _wcsicmp(actual, expected.c_str()) == 0;
}
bool digest(const std::string& bytes, std::string& out) {
    BCRYPT_ALG_HANDLE algorithm = nullptr; BCRYPT_HASH_HANDLE hash = nullptr;
    if (BCryptOpenAlgorithmProvider(&algorithm, BCRYPT_SHA256_ALGORITHM, nullptr, 0) < 0) return false;
    struct Algorithm { BCRYPT_ALG_HANDLE value; ~Algorithm() { BCryptCloseAlgorithmProvider(value, 0); } } algorithm_owner{algorithm};
    if (BCryptCreateHash(algorithm, &hash, nullptr, 0, nullptr, 0, 0) < 0) return false;
    struct Hash { BCRYPT_HASH_HANDLE value; ~Hash() { BCryptDestroyHash(value); } } hash_owner{hash};
    std::array<unsigned char, 32> result{};
    if (BCryptHashData(hash, reinterpret_cast<PUCHAR>(const_cast<char*>(bytes.data())), ULONG(bytes.size()), 0) < 0 || BCryptFinishHash(hash, result.data(), ULONG(result.size()), 0) < 0) return false;
    constexpr char digits[] = "0123456789abcdef"; out.clear();
    for (auto value : result) { out += digits[value >> 4]; out += digits[value & 15]; }
    return true;
}
bool write_all(HANDLE handle, const std::string& text) {
    unsigned offset = 0;
    while (offset < text.size()) {
        DWORD count = 0;
        if (!WriteFile(handle, text.data() + offset, DWORD(text.size() - offset), &count, nullptr) || !count) return false;
        offset += count;
    }
    return FlushFileBuffers(handle) != FALSE;
}
std::atomic<bool> control_cancelled{false};
BOOL WINAPI on_control(DWORD event) {
    if (event != CTRL_C_EVENT && event != CTRL_BREAK_EVENT) return FALSE;
    control_cancelled.store(true, std::memory_order_relaxed); return TRUE;
}
class Native final : public Ops {
    Config config_;
    std::wstring directory_;
    std::vector<Handle> locks_;
    Handle job_, process_, thread_, input_, stdout_, stderr_;
    bool consumed_ = false;
#if PF_SELECTION_SUPERVISION
    selection_entry::Mode mode_=selection_entry::Mode::CaptureOnly;
#endif
public:
    explicit Native(Config c) : config_(std::move(c)), directory_(trial_path(config_, true)) {}
    ~Native() override { close_resources(); }
    bool own_image(File& file) override {
        std::array<wchar_t, 32768> path{};
        auto length = GetModuleFileNameW(nullptr, path.data(), DWORD(path.size()));
        return length && length < path.size() && _wcsicmp(path.data(), PF_S1_SUPERVISOR_PATH) == 0 && read_locked(path.data(), 16 * 1024 * 1024, file);
    }
    bool read_locked(const std::wstring& path, unsigned limit, File& file) override {
        if (!physical_path(path, false)) return false;
        Handle handle(CreateFileW(path.c_str(), GENERIC_READ, FILE_SHARE_READ, nullptr, OPEN_EXISTING, FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_SEQUENTIAL_SCAN, nullptr));
        BY_HANDLE_FILE_INFORMATION information{}; LARGE_INTEGER size{};
        if (!handle.good() || GetFileType(handle.get()) != FILE_TYPE_DISK || !GetFileInformationByHandle(handle.get(), &information) ||
            (information.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT)) || !exact_handle_path(handle.get(), path) ||
            !GetFileSizeEx(handle.get(), &size) || size.QuadPart < 0 || u64(size.QuadPart) > limit) return false;
        File result; result.bytes.resize(std::size_t(size.QuadPart)); unsigned offset = 0;
        while (offset < result.bytes.size()) {
            DWORD count = 0;
            if (!ReadFile(handle.get(), &result.bytes[offset], DWORD(result.bytes.size() - offset), &count, nullptr) || !count) return false;
            offset += count;
        }
        if (!digest(result.bytes, result.sha)) return false;
        locks_.push_back(std::move(handle)); file = std::move(result); return true;
    }
    bool consume(const Config& c) override {
        if (consumed_ || !physical_path(Root, true)) return false;
        auto parent = std::wstring(Root) + L"\\supervision";
        if (!CreateDirectoryW(parent.c_str(), nullptr) && GetLastError() != ERROR_ALREADY_EXISTS) return false;
        if (!physical_path(parent, true) || !CreateDirectoryW(directory_.c_str(), nullptr) || !physical_path(directory_, true)) return false;
        Handle receipt(CreateFileW((directory_ + L"\\consumed.json").c_str(), GENERIC_WRITE, FILE_SHARE_READ, nullptr, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, nullptr));
        if (!receipt.good() || !write_all(receipt.get(), std::string(
#if PF_SELECTION_SUPERVISION
            "{\"schema\":2,\"kind\":\"selection_supervision_consumed\",\"trial\":\""
#else
            "{\"schema\":1,\"kind\":\"c1_supervision_consumed\",\"trial\":\""
#endif
            ) + c.trial + "\",\"authorization_sha256\":\"" + c.authorization_sha + "\"}\n")) return false;
        consumed_ = true; return true;
    }
    u64 now() override { return GetTickCount64(); }
    bool cancelled() override { return control_cancelled.load(std::memory_order_relaxed); }
    bool create_job(const JobPolicy& policy) override {
        if (job_.good() || !policy.kill_on_close || policy.inheritable || policy.breakaway || policy.active_limit != 1) return false;
        job_ = Handle(CreateJobObjectW(nullptr, nullptr)); if (!job_.good()) return false;
        DWORD flags = 0;
        if (!GetHandleInformation(job_.get(), &flags) || (flags & HANDLE_FLAG_INHERIT)) return false;
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION limits{};
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
        limits.BasicLimitInformation.ActiveProcessLimit = 1;
        return SetInformationJobObject(job_.get(), JobObjectExtendedLimitInformation, &limits, sizeof(limits)) != FALSE;
    }
    bool create_child(const Launch& launch) override {
        if (!job_.good() || process_.good() || launch.application != ProbePath || launch.flags != CreationFlags || !launch.std_handles_only || launch.inherit_job || !consumed_) return false;
#if PF_SELECTION_SUPERVISION
        mode_=launch.mode;
#endif
        auto command = command_line(launch); if (command.size() >= 32767) return false;
        SECURITY_ATTRIBUTES security{sizeof(SECURITY_ATTRIBUTES), nullptr, TRUE};
        input_ = Handle(CreateFileW(L"NUL", GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE, &security, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, nullptr));
        stdout_ = Handle(CreateFileW((directory_ + L"\\stdout.jsonl").c_str(), GENERIC_WRITE, FILE_SHARE_READ, &security, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, nullptr));
        stderr_ = Handle(CreateFileW((directory_ + L"\\stderr.log").c_str(), GENERIC_WRITE, FILE_SHARE_READ, &security, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, nullptr));
        if (!input_.good() || !stdout_.good() || !stderr_.good()) return false;
        SIZE_T size = 0;
        InitializeProcThreadAttributeList(nullptr, 2, 0, &size); if (!size) return false;
        std::vector<unsigned char> storage(size);
        auto list = reinterpret_cast<LPPROC_THREAD_ATTRIBUTE_LIST>(storage.data());
        if (!InitializeProcThreadAttributeList(list, 2, 0, &size)) return false;
        struct Attributes { LPPROC_THREAD_ATTRIBUTE_LIST value; ~Attributes() { DeleteProcThreadAttributeList(value); } } attributes{list};
        HANDLE job = job_.get(); std::array<HANDLE, 3> inherited{input_.get(), stdout_.get(), stderr_.get()};
        if (!UpdateProcThreadAttribute(list, 0, PROC_THREAD_ATTRIBUTE_JOB_LIST, &job, sizeof(job), nullptr, nullptr) ||
            !UpdateProcThreadAttribute(list, 0, PROC_THREAD_ATTRIBUTE_HANDLE_LIST, inherited.data(), sizeof(inherited), nullptr, nullptr)) return false;
        STARTUPINFOEXW startup{}; startup.StartupInfo.cb = sizeof(startup); startup.lpAttributeList = list;
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        startup.StartupInfo.hStdInput = input_.get(); startup.StartupInfo.hStdOutput = stdout_.get(); startup.StartupInfo.hStdError = stderr_.get();
        PROCESS_INFORMATION process{};
        auto working = launch.application.substr(0, launch.application.find_last_of(L'\\'));
        if (!CreateProcessW(ProbePath, &command[0], nullptr, nullptr, TRUE, launch.flags, nullptr, working.c_str(), &startup.StartupInfo, &process)) return false;
        process_ = Handle(process.hProcess); thread_ = Handle(process.hThread); return true;
    }
    bool verify_child() override {
        if (!process_.good() || !thread_.good() || !job_.good()) return false;
        BOOL member = FALSE; std::array<wchar_t, 32768> path{}; DWORD length = DWORD(path.size());
        return IsProcessInJob(process_.get(), job_.get(), &member) && member && QueryFullProcessImageNameW(process_.get(), 0, path.data(), &length) &&
            length && length < path.size() && _wcsicmp(path.data(), ProbePath) == 0;
    }
    bool resume() override { return thread_.good() && ResumeThread(thread_.get()) == 1; }
    Wait wait(u32 duration) override {
        if (!process_.good()) return Wait::Failed;
        auto result = WaitForSingleObject(process_.get(), duration);
        return result == WAIT_OBJECT_0 ? Wait::Signaled : result == WAIT_TIMEOUT ? Wait::Timeout : Wait::Failed;
    }
    bool exit_code(u32& code) override { DWORD value = 0; if (!process_.good() || !GetExitCodeProcess(process_.get(), &value)) return false; code = value; return true; }
    bool terminate(bool through_job) override {
        if (!process_.good()) return false;
        return through_job ? job_.good() && TerminateJobObject(job_.get(), 0xe001) != FALSE : TerminateProcess(process_.get(), 0xe001) != FALSE;
    }
#if PF_SELECTION_SUPERVISION
    bool validate_output(const Config& c,u32 code)override{
        if(!process_.good()||WaitForSingleObject(process_.get(),0)!=WAIT_OBJECT_0)return false;
        stdout_.reset();stderr_.reset();File output;
        return read_locked(directory_+L"\\stdout.jsonl",selection_entry::MaxRecords*selection_entry::MaxLine,output)&&
            selection_entry::validate_output(output.bytes,{c.trial,c.authorization_sha},mode_,code);
    }
#endif
    void close_resources() noexcept override {
        thread_.reset(); process_.reset(); job_.reset(); locks_.clear(); input_.reset(); stdout_.reset(); stderr_.reset();
    }
    bool publish(const std::string& text) {
        if (!consumed_) return true;
        if (!physical_path(directory_, true)) return false;
        Handle output(CreateFileW((directory_ + L"\\result.json").c_str(), GENERIC_WRITE, FILE_SHARE_READ, nullptr, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, nullptr));
        return output.good() && write_all(output.get(), text);
    }
};
} // namespace s1
int wmain(int argc, wchar_t** argv) {
    using namespace s1;
    Config config; Result result;
    try {
        std::vector<std::wstring> args; for (int i = 1; i < argc; ++i) args.emplace_back(argv[i]);
        if (parse(args, config)) {
            Native native(config);
            if (SetConsoleCtrlHandler(on_control, TRUE)) {
                result = run(config, native);
                SetConsoleCtrlHandler(on_control, FALSE);
            } else result.reason = Reason::StartupFailed;
            if (!native.publish(result_json(config, result))) result.reason = Reason::OutputFailed;
        }
        auto text = result_json(config, result); std::fwrite(text.data(), 1, text.size(), stdout);
    } catch (...) { return 2; }
    return success(result) ? 0 : 1;
}
#endif
