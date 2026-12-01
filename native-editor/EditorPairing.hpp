#pragma once

#include <windows.h>
#include <bcrypt.h>
#include <array>
#include <cstdint>
#include <cstring>
#include <optional>
#include <string>
#include <string_view>
#include <utility>
#include <vector>

class Handle {
public:
    explicit Handle(HANDLE value = nullptr) : value_(value == INVALID_HANDLE_VALUE ? nullptr : value) {}
    ~Handle() { if (value_) CloseHandle(value_); }
    Handle(const Handle&) = delete;
    Handle& operator=(const Handle&) = delete;
    Handle(Handle&& other) noexcept : value_(std::exchange(other.value_, nullptr)) {}
    HANDLE get() const { return value_; }
    explicit operator bool() const { return value_ != nullptr; }

private:
    HANDLE value_;
};

inline bool canonical_executable(std::wstring_view path, bool require_upper_drive = true) {
    if (path.size() < 7 || path.size() > 1024 ||
        (!(path[0] >= L'A' && path[0] <= L'Z') && (require_upper_drive || !(path[0] >= L'a' && path[0] <= L'z'))) ||
        path[1] != L':' || path[2] != L'\\' ||
        CompareStringOrdinal(path.data() + path.size() - 4, 4, L".exe", 4, TRUE) != CSTR_EQUAL)
        return false;
    for (size_t start = 3; start < path.size();) {
        auto end = path.find(L'\\', start);
        if (end == std::wstring_view::npos) end = path.size();
        const auto part = path.substr(start, end - start);
        if (part.empty() || part.back() == L'.' || part.back() == L' ') return false;
        for (auto c : part) {
            if (c < 0x20 || c == 0x7f || std::wstring_view(L"/<>:\"|?*").find(c) != std::wstring_view::npos) return false;
        }
        start = end + 1;
    }
    return true;
}

namespace editor_pairing {
inline constexpr wchar_t host_exe[] = L"pinfeather.exe";
inline constexpr wchar_t editor_exe[] = L"pinfeather-editor.exe";
inline constexpr wchar_t window_class[] = L"PinfeatherNativeEditor";
inline constexpr wchar_t ready_property[] = L"Pinfeather.PairReady";
inline constexpr int handoff_exit_code = 3;
inline constexpr int handoff_timeout_exit_code = 5;

enum class MutexStatus { Acquired, Occupied, Failed };

inline MutexStatus mutex_status(DWORD wait) {
    if (wait == WAIT_OBJECT_0 || wait == WAIT_ABANDONED) return MutexStatus::Acquired;
    return wait == WAIT_TIMEOUT ? MutexStatus::Occupied : MutexStatus::Failed;
}

class MutexClaim {
public:
    explicit MutexClaim(const std::wstring& name) : mutex_(CreateMutexW(nullptr, FALSE, name.c_str())),
        status_(mutex_ ? mutex_status(WaitForSingleObject(mutex_.get(), 0)) : MutexStatus::Failed) {}
    ~MutexClaim() { if (status_ == MutexStatus::Acquired) ReleaseMutex(mutex_.get()); }
    MutexStatus status() const { return status_; }
private:
    Handle mutex_;
    MutexStatus status_;
};

inline HANDLE ready_value(uint64_t tag) {
    static_assert(sizeof(uintptr_t) == sizeof(uint64_t), "Product pairing requires a 64-bit build");
    return reinterpret_cast<HANDLE>(static_cast<uintptr_t>(tag));
}

inline void uppercase_drive(std::wstring& path) {
    if (!path.empty() && path[0] >= L'a' && path[0] <= L'z') path[0] -= L'a' - L'A';
}

inline std::optional<std::wstring> current_exe() {
    std::wstring path(32768, L'\0');
    const DWORD length = GetModuleFileNameW(nullptr, path.data(), static_cast<DWORD>(path.size()));
    if (!length || length >= path.size()) return std::nullopt;
    path.resize(length);
    if (path.compare(0, 4, LR"(\\?\)") == 0) path.erase(0, 4);
    uppercase_drive(path);
    return path;
}

enum class PathStatus { Invalid, Missing, Busy, Reparse };

inline bool allowed_reparse(DWORD tag) {
    return !IsReparseTagNameSurrogate(tag) && (tag & ~0x0000f000UL) == IO_REPARSE_TAG_CLOUD;
}

enum class DirectoryCase { CaseSensitive, CaseInsensitive, QueryFailed };

struct DirectoryCaseResult {
    DirectoryCase mode;
    DWORD error;

    bool allows_pairing() const {
        return mode == DirectoryCase::CaseInsensitive ||
            (mode == DirectoryCase::QueryFailed &&
             (error == ERROR_INVALID_FUNCTION || error == ERROR_NOT_SUPPORTED || error == ERROR_INVALID_PARAMETER));
    }
};

inline DirectoryCaseResult directory_case_result(BOOL queried, ULONG flags, DWORD error) {
    if (!queried) return {DirectoryCase::QueryFailed, error};
    return {(flags & FILE_CS_FLAG_CASE_SENSITIVE_DIR) ?
        DirectoryCase::CaseSensitive : DirectoryCase::CaseInsensitive, ERROR_SUCCESS};
}

enum class PathKind { DriveRoot, AncestorDirectory, Executable };

struct FileOpenOptions {
    DWORD access, share, flags;
};

inline constexpr FileOpenOptions file_open_options(PathKind kind) {
    constexpr DWORD directory_flags = FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT;
    if (kind == PathKind::DriveRoot) {
        return {FILE_READ_ATTRIBUTES, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, directory_flags};
    }
    if (kind == PathKind::AncestorDirectory) {
        return {FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
                FILE_SHARE_READ | FILE_SHARE_WRITE, directory_flags};
    }
    return {GENERIC_READ, FILE_SHARE_READ, FILE_FLAG_OPEN_REPARSE_POINT};
}

inline Handle open_checked(const std::wstring& path, PathKind kind, PathStatus& failure) {
    const auto options = file_open_options(kind);
    const bool directory = kind != PathKind::Executable;
    const auto extended = LR"(\\?\)" + path;
    Handle handle(CreateFileW(extended.c_str(), options.access, options.share, nullptr, OPEN_EXISTING, options.flags, nullptr));
    failure = PathStatus::Invalid;
    if (!handle) {
        const DWORD error = GetLastError();
        if (error == ERROR_SHARING_VIOLATION) failure = PathStatus::Busy;
        if (error == ERROR_FILE_NOT_FOUND || error == ERROR_PATH_NOT_FOUND) failure = PathStatus::Missing;
        return Handle{};
    }
    FILE_ATTRIBUTE_TAG_INFO info{};
    if (!GetFileInformationByHandleEx(handle.get(), FileAttributeTagInfo, &info, sizeof(info))) return Handle{};
    if ((info.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) && !allowed_reparse(info.ReparseTag)) {
        failure = PathStatus::Reparse;
        return Handle{};
    }
    if (((info.FileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0) != directory) return Handle{};
    if (directory) {
        FILE_CASE_SENSITIVE_INFO case_info{};
        const BOOL queried = GetFileInformationByHandleEx(handle.get(), FileCaseSensitiveInfo,
                                                          &case_info, sizeof(case_info));
        const DWORD error = queried ? ERROR_SUCCESS : GetLastError();
        if (!directory_case_result(queried, case_info.Flags, error).allows_pairing()) return Handle{};
    }
    return handle;
}

struct LockedExe {
    std::wstring path;
    std::vector<Handle> ancestors;
    Handle file;
};

inline std::optional<LockedExe> lock_exe(const std::wstring& path, PathStatus& failure) {
    failure = PathStatus::Invalid;
    if (!canonical_executable(path)) return std::nullopt;
    std::array<wchar_t, 32768> device{};
    if (!QueryDosDeviceW(path.substr(0, 2).c_str(), device.data(), static_cast<DWORD>(device.size())) ||
        std::wstring_view(device.data()).compare(0, 8, L"\\Device\\") != 0) return std::nullopt;
    // Inspect root attributes separately. Only directories below it need R1 locks.
    if (!open_checked(path.substr(0, 3), PathKind::DriveRoot, failure)) return std::nullopt;
    std::vector<Handle> ancestors;
    for (size_t end = path.find(L'\\', 3); end != std::wstring::npos; end = path.find(L'\\', end + 1)) {
        auto ancestor = open_checked(path.substr(0, end), PathKind::AncestorDirectory, failure);
        if (!ancestor) return std::nullopt;
        ancestors.push_back(std::move(ancestor));
    }
    auto file = open_checked(path, PathKind::Executable, failure);
    if (!file) return std::nullopt;
    std::wstring final(32768, L'\0');
    const DWORD length = GetFinalPathNameByHandleW(file.get(), final.data(), static_cast<DWORD>(final.size()),
                                                  FILE_NAME_NORMALIZED | VOLUME_NAME_DOS);
    if (length <= 4 || length >= final.size() || final.compare(0, 4, LR"(\\?\)") != 0) return std::nullopt;
    final.resize(length);
    final.erase(0, 4);
    uppercase_drive(final);
    if (final != path) return std::nullopt;
    return LockedExe{std::move(final), std::move(ancestors), std::move(file)};
}

inline std::optional<std::wstring> upper(std::wstring_view value) {
    const int size = static_cast<int>(value.size());
    const auto map = [&](wchar_t* out, int capacity) {
        return LCMapStringEx(LOCALE_NAME_INVARIANT, LCMAP_UPPERCASE, value.data(), size,
                             out, capacity, nullptr, nullptr, 0);
    };
    const int capacity = map(nullptr, 0);
    if (capacity <= 0) return std::nullopt;
    std::wstring result(static_cast<size_t>(capacity), L'\0');
    if (map(result.data(), capacity) != capacity) return std::nullopt;
    return result;
}

struct Key {
    std::wstring mutex_name;
    std::wstring startup_reservation;
    uint64_t ready_tag;
};

inline std::optional<Key> key(std::wstring_view editor, std::wstring_view host) {
    auto input = upper(editor);
    const auto upper_host = upper(host);
    if (!input || !upper_host) return std::nullopt;
    input->push_back(L'\0');
    input->append(*upper_host);
    std::array<UCHAR, 32> digest{};
    BCRYPT_ALG_HANDLE algorithm = nullptr;
    if (BCryptOpenAlgorithmProvider(&algorithm, BCRYPT_SHA256_ALGORITHM, nullptr, 0) < 0) return std::nullopt;
    const auto result = BCryptHash(algorithm, nullptr, 0, reinterpret_cast<PUCHAR>(input->data()),
                                  static_cast<ULONG>(input->size() * sizeof(wchar_t)),
                                  digest.data(), static_cast<ULONG>(digest.size()));
    const auto closed = BCryptCloseAlgorithmProvider(algorithm, 0);
    if (result < 0 || closed < 0) return std::nullopt;
    static constexpr wchar_t hex[] = L"0123456789abcdef";
    Key pair{L"Local\\Pinfeather.Editor.Pair.", L"Local\\Pinfeather.Editor.Reservation.v1.", 0};
    for (size_t i = 0; i < 16; ++i) {
        pair.mutex_name.push_back(hex[digest[i] >> 4]);
        pair.mutex_name.push_back(hex[digest[i] & 15]);
        pair.startup_reservation.push_back(hex[digest[i] >> 4]);
        pair.startup_reservation.push_back(hex[digest[i] & 15]);
        if (i < 8) pair.ready_tag |= static_cast<uint64_t>(digest[i]) << (i * 8);
    }
    pair.ready_tag |= 1;
    return pair;
}

inline int hex_digit(wchar_t digit) {
    if (digit >= L'0' && digit <= L'9') return digit - L'0';
    if (digit >= L'a' && digit <= L'f') return digit - L'a' + 10;
    return -1;
}

inline std::optional<std::wstring> startup_job_name(std::wstring_view nonce) {
    if (nonce.size() != 32) return std::nullopt;
    for (const auto digit : nonce) if (hex_digit(digit) < 0) return std::nullopt;
    return L"Local\\Pinfeather.Editor.StartupJob.v1." + std::wstring(nonce);
}

inline HANDLE startup_reservation_handle(std::wstring_view encoded) {
    if (encoded.size() != 16) return nullptr;
    uint64_t handle = 0;
    for (const auto digit : encoded) {
        const int value = hex_digit(digit);
        if (value < 0) return nullptr;
        handle = (handle << 4) | static_cast<uint64_t>(value);
    }
    return ready_value(handle);
}

inline Handle claim_startup_reservation(const std::wstring& name, HANDLE inherited) {
    if (!inherited || inherited == INVALID_HANDLE_VALUE) return Handle{};
    // The Windows 10 API is exported by KernelBase, which this SDK has no import library for.
    const auto module = GetModuleHandleW(L"kernelbase.dll");
    const auto address = module ? GetProcAddress(module, "CompareObjectHandles") : nullptr;
    decltype(&CompareObjectHandles) compare = nullptr;
    static_assert(sizeof(compare) == sizeof(address));
    std::memcpy(&compare, &address, sizeof(compare));
    const Handle expected(OpenEventW(SYNCHRONIZE, FALSE, name.c_str()));
    if (!compare || !expected || !compare(expected.get(), inherited) ||
        !SetHandleInformation(inherited, HANDLE_FLAG_INHERIT, 0)) return Handle{};
    return Handle(inherited);
}

inline Handle reserve_startup_pair(const std::wstring& name, DWORD& error) {
    SetLastError(ERROR_SUCCESS);
    Handle reservation(CreateEventExW(nullptr, name.c_str(), 0, SYNCHRONIZE));
    error = GetLastError();
    if (error == ERROR_ALREADY_EXISTS) return Handle{};
    return reservation;
}

inline bool claim_startup_job(const std::wstring& name) {
    const Handle job(OpenJobObjectW(JOB_OBJECT_QUERY | JOB_OBJECT_SET_ATTRIBUTES, FALSE, name.c_str()));
    BOOL member = FALSE;
    if (!job || !IsProcessInJob(GetCurrentProcess(), job.get(), &member) || !member) return false;
    JOBOBJECT_BASIC_ACCOUNTING_INFORMATION accounting{};
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION limits{};
    if (!QueryInformationJobObject(job.get(), JobObjectBasicAccountingInformation, &accounting, sizeof(accounting), nullptr) ||
        accounting.ActiveProcesses != 1 ||
        !QueryInformationJobObject(job.get(), JobObjectExtendedLimitInformation, &limits, sizeof(limits), nullptr) ||
        limits.BasicLimitInformation.LimitFlags != JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE) return false;
    // Ownership commits before the first visible/editable state. The child holds this handle
    // during the transfer, so losing the parent handle cannot undo a successful handoff.
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION independent{};
    return SetInformationJobObject(job.get(), JobObjectExtendedLimitInformation, &independent, sizeof(independent)) != FALSE;
}
} // namespace editor_pairing
