#pragma once

#include <windows.h>
#include <bcrypt.h>
#include <array>
#include <atomic>
#include <charconv>
#include <cstdint>
#include <initializer_list>
#include <memory>
#include <mutex>
#include <optional>
#include <stdexcept>
#include <string>
#include <string_view>
#include <thread>
#include <utility>
#include <vector>

namespace wire {
constexpr DWORD control_size = 1028;
constexpr DWORD chunk_bytes = 64 * 1024;
constexpr DWORD operation_size = chunk_bytes + 4;

inline std::optional<std::wstring> utf16(std::string_view bytes) {
    if (bytes.empty()) return std::wstring{};
    const auto size = static_cast<int>(bytes.size());
    const int length = MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, bytes.data(), size, nullptr, 0);
    if (!length) return std::nullopt;
    std::wstring value(static_cast<size_t>(length), L'\0');
    if (MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, bytes.data(), size, value.data(), length) != length)
        return std::nullopt;
    return value;
}

inline bool valid_id(std::wstring_view id) {
    if (id.size() != 32) return false;
    for (wchar_t c : id) if (!(c >= L'0' && c <= L'9') && !(c >= L'a' && c <= L'f')) return false;
    return true;
}

inline std::string ascii(std::wstring_view text) {
    std::string result;
    result.reserve(text.size());
    for (auto c : text) result.push_back(static_cast<char>(c));
    return result;
}

inline std::string frame(std::string_view body) {
    const auto n = static_cast<uint32_t>(body.size());
    std::string result;
    for (unsigned shift = 0; shift < 32; shift += 8) result.push_back(static_cast<char>(n >> shift));
    result.append(body);
    return result;
}

enum class Field : size_t {
    version, kind, session, hwnd, focus_hwnd, lease_ms, binding, panel_hwnd,
    operation_id, byte_length, deadline_tick_ms, index, text, count,
};

struct Message {
    std::array<std::wstring, static_cast<size_t>(Field::count)> strings;
    std::array<uint64_t, static_cast<size_t>(Field::count)> numbers{};
    unsigned fields = 0;
    const std::wstring& str(Field field) const { return strings[static_cast<size_t>(field)]; }
    uint64_t num(Field field) const { return numbers[static_cast<size_t>(field)]; }
    bool exact(std::initializer_list<Field> payload) const {
        unsigned mask = bit(Field::version) | bit(Field::kind) | bit(Field::session);
        for (auto field : payload) mask |= bit(field);
        return fields == mask;
    }
    static unsigned bit(Field field) { return 1u << static_cast<unsigned>(field); }
};

// This protocol takes exactly one flat object, with string and unsigned integer
// fields. Unknown keys, duplicates and alternate number formats are rejected.
class Parser {
public:
    explicit Parser(std::wstring_view text) : text_(text) {}
    std::optional<Message> message() {
        Message result;
        if (!take(L'{')) return std::nullopt;
        do {
            std::wstring key;
            if (!string(key) || !take(L':')) return std::nullopt;
            size_t index = 0;
            while (index < keys_.size() && keys_[index] != key) ++index;
            if (index == keys_.size() || (result.fields & (1u << index))) return std::nullopt;
            result.fields |= 1u << index;
            if (strings_ & (1u << index)) {
                if (!string(result.strings[index])) return std::nullopt;
            } else if (!number(result.numbers[index])) {
                return std::nullopt;
            }
        } while (take(L','));
        if (!take(L'}') || pos_ != text_.size() || result.num(Field::version) != 1 ||
            !valid_id(result.str(Field::session))) return std::nullopt;
        return result;
    }

private:
    static constexpr std::array<std::wstring_view, static_cast<size_t>(Field::count)> keys_{
        L"version", L"kind", L"session", L"hwnd", L"focus_hwnd", L"lease_ms", L"binding",
        L"panel_hwnd", L"operation_id", L"byte_length", L"deadline_tick_ms", L"index", L"text",
    };
    static constexpr unsigned strings_ = (1u << 1) | (1u << 2) | (1u << 6) | (1u << 8) | (1u << 12);
    std::wstring_view text_;
    size_t pos_ = 0;

    void space() {
        while (pos_ < text_.size() && (text_[pos_] == L' ' || text_[pos_] == L'\t' ||
               text_[pos_] == L'\r' || text_[pos_] == L'\n')) ++pos_;
    }
    bool take(wchar_t expected) {
        space();
        if (pos_ == text_.size() || text_[pos_] != expected) return false;
        ++pos_;
        space();
        return true;
    }
    bool number(uint64_t& value) {
        space();
        std::array<char, 20> digits{};
        size_t length = 0;
        while (pos_ < text_.size() && text_[pos_] >= L'0' && text_[pos_] <= L'9') {
            if (length == digits.size()) return false;
            digits[length++] = static_cast<char>(text_[pos_++]);
        }
        return length && (length == 1 || digits[0] != '0') &&
               std::from_chars(digits.data(), digits.data() + length, value).ec == std::errc{};
    }
    bool string(std::wstring& result) {
        space();
        if (pos_ == text_.size() || text_[pos_++] != L'"') return false;
        while (pos_ < text_.size()) {
            wchar_t c = text_[pos_++];
            if (c == L'"') return true;
            if (c < 0x20) return false;
            if (c == L'\\') {
                if (pos_ == text_.size()) return false;
                c = text_[pos_++];
                switch (c) {
                case L'"': case L'\\': case L'/': break;
                case L'b': c = L'\b'; break;
                case L'f': c = L'\f'; break;
                case L'n': c = L'\n'; break;
                case L'r': c = L'\r'; break;
                case L't': c = L'\t'; break;
                case L'u': {
                    if (text_.size() - pos_ < 4) return false;
                    unsigned code = 0;
                    for (int i = 0; i < 4; ++i) {
                        const wchar_t h = text_[pos_++];
                        if (h >= L'0' && h <= L'9') code = code * 16 + h - L'0';
                        else if (h >= L'a' && h <= L'f') code = code * 16 + h - L'a' + 10;
                        else if (h >= L'A' && h <= L'F') code = code * 16 + h - L'A' + 10;
                        else return false;
                    }
                    c = static_cast<wchar_t>(code);
                    break;
                }
                default: return false;
                }
            }
            result.push_back(c);
        }
        return false;
    }
};

inline std::optional<Message> decode(std::string_view frame_bytes, size_t limit) {
    if (frame_bytes.size() <= 4 || frame_bytes.size() > limit) return std::nullopt;
    uint32_t n = 0;
    for (unsigned i = 0; i < 4; ++i) n |= static_cast<uint32_t>(static_cast<unsigned char>(frame_bytes[i])) << (8 * i);
    if (n != frame_bytes.size() - 4) return std::nullopt;
    const auto text = utf16(frame_bytes.substr(4));
    return text ? Parser(*text).message() : std::nullopt;
}

inline int byte_length(std::wstring_view text) {
    if (text.empty()) return 0;
    return WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, text.data(),
                               static_cast<int>(text.size()), nullptr, 0, nullptr, nullptr);
}
} // namespace wire

inline constexpr UINT WM_APP_IPC_WAKE = WM_APP + 1;
inline constexpr UINT WM_APP_IPC_STOPPED = WM_APP + 2;
inline constexpr DWORD pipe_client_access = FILE_GENERIC_READ | FILE_WRITE_DATA | FILE_WRITE_EA | FILE_WRITE_ATTRIBUTES;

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

inline std::wstring pipe_name(DWORD pid) {
    return L"\\\\.\\pipe\\Pinfeather.NativeEditor.v1." + std::to_wstring(pid);
}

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

inline bool process_alive(HANDLE process) {
    return WaitForSingleObject(process, 0) == WAIT_TIMEOUT;
}
inline bool process_matches(HANDLE process, const std::wstring& expected) {
    std::array<wchar_t, 32768> image{};
    DWORD length = static_cast<DWORD>(image.size());
    return process_alive(process) && QueryFullProcessImageNameW(process, 0, image.data(), &length) &&
           canonical_executable(std::wstring_view(image.data(), length), false) &&
           CompareStringOrdinal(image.data(), static_cast<int>(length), expected.data(),
                                static_cast<int>(expected.size()), TRUE) == CSTR_EQUAL &&
           process_alive(process);
}

inline std::string random_binding() {
    std::array<unsigned char, 16> bytes{};
    if (BCryptGenRandom(nullptr, bytes.data(), static_cast<ULONG>(bytes.size()), BCRYPT_USE_SYSTEM_PREFERRED_RNG) != 0)
        return {};
    static constexpr char hex[] = "0123456789abcdef";
    std::string id;
    for (auto byte : bytes) {
        id.push_back(hex[byte >> 4]);
        id.push_back(hex[byte & 15]);
    }
    return id;
}

class LocalPipe {
public:
    LocalPipe() : value_(create()) {
        if (!value_) throw std::runtime_error("Could not create the native editor pipe");
    }
    HANDLE get() const { return value_.get(); }

private:
    Handle value_;
    static HANDLE create() {
        HANDLE raw = nullptr;
        if (!OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw)) return INVALID_HANDLE_VALUE;
        Handle token(raw);
        alignas(TOKEN_GROUPS) std::array<unsigned char, 512> groups_bytes{};
        DWORD used = 0;
        if (!GetTokenInformation(token.get(), TokenLogonSid, groups_bytes.data(),
                                 static_cast<DWORD>(groups_bytes.size()), &used)) return INVALID_HANDLE_VALUE;
        auto* groups = reinterpret_cast<TOKEN_GROUPS*>(groups_bytes.data());
        if (groups->GroupCount != 1 || !IsValidSid(groups->Groups[0].Sid)) return INVALID_HANDLE_VALUE;
        alignas(ACL) std::array<unsigned char, 128> acl_bytes{};
        auto* acl = reinterpret_cast<ACL*>(acl_bytes.data());
        SECURITY_DESCRIPTOR descriptor{};
        if (!InitializeAcl(acl, static_cast<DWORD>(acl_bytes.size()), ACL_REVISION) ||
            !AddAccessAllowedAce(acl, ACL_REVISION, pipe_client_access, groups->Groups[0].Sid) ||
            !InitializeSecurityDescriptor(&descriptor, SECURITY_DESCRIPTOR_REVISION) ||
            !SetSecurityDescriptorDacl(&descriptor, TRUE, acl, FALSE)) return INVALID_HANDLE_VALUE;
        SECURITY_ATTRIBUTES security{sizeof(security), &descriptor, FALSE};
        return CreateNamedPipeW(pipe_name(GetCurrentProcessId()).c_str(),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAG_OVERLAPPED,
            PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_REJECT_REMOTE_CLIENTS,
            1, wire::control_size, wire::operation_size, 0, &security);
    }
};

enum class Action { Capture, Handoff, Commit };
enum class OpState { Pending, Admitting, Writing, Cancelled, Ready, ActivationUnconfirmed, Committed, Refused, Unknown };
enum class Admission { Cancelled, Expired, Admitted };

struct Operation {
    Operation(Action kind, uint64_t due) : action(kind), deadline(due), done(CreateEventW(nullptr, TRUE, FALSE, nullptr)) {
        if (!done) throw std::runtime_error("Could not create the IPC completion event");
    }

    bool admit() {
        auto expected = OpState::Pending;
        return state.compare_exchange_strong(expected, OpState::Admitting);
    }
    template<class Clock>
    Admission admit_before(Clock clock) {
        if (!admit()) return Admission::Cancelled;
        return clock() < deadline ? Admission::Admitted : Admission::Expired;
    }
    void cancel() {
        auto expected = OpState::Pending;
        if (state.compare_exchange_strong(expected, OpState::Cancelled)) SetEvent(done.get());
    }
    void complete(OpState result) {
        state.store(result);
        SetEvent(done.get());
    }

    Action action;
    uint64_t deadline;
    Handle done;
    std::atomic<OpState> state{OpState::Pending};
    HWND hwnd = nullptr, focus = nullptr, panel = nullptr;
    ULONG client_pid = 0;
    std::shared_ptr<Handle> client;
    uint64_t lease = 0;
    std::wstring payload;
    std::string connection, binding;
    char editor = '\0';
    const char* reason = "capture_unavailable";
};

inline OpState write_result(ApplicationWriteResult write, uint64_t before, uint64_t after) {
    if (!write.callbacks_valid) return OpState::Unknown;
    if (write.status == S_OK && after == before + 1) return OpState::Committed;
    if (write.status != S_OK && after == before) return OpState::Refused;
    return OpState::Unknown;
}

class IpcServer {
public:
    IpcServer(HWND main, std::wstring peer)
        : main_(main), peer_(std::move(peer)), shutdown_(CreateEventW(nullptr, TRUE, FALSE, nullptr)),
          stopped_(CreateEventW(nullptr, TRUE, FALSE, nullptr)), io_(CreateEventW(nullptr, TRUE, FALSE, nullptr)) {
        if (!shutdown_ || !stopped_ || !io_) throw std::runtime_error("Could not create native IPC events");
    }
    ~IpcServer() { stop(); join(); }

    void start() { thread_ = std::thread([this] { listen(); }); }
    void stop() {
        SetEvent(shutdown_.get());
        std::lock_guard lock(queue_guard_);
        if (current_) current_->cancel();
    }
    void join() { if (thread_.joinable()) thread_.join(); }
    HANDLE stopped_event() const { return stopped_.get(); }
    bool failed() const { return failed_.load(); }
    std::shared_ptr<Operation> take() {
        std::lock_guard lock(queue_guard_);
        return std::exchange(queued_, {});
    }

private:
    friend void pipe_self_test();
    HWND main_;
    std::wstring peer_;
    LocalPipe pipe_;
    Handle shutdown_, stopped_, io_;
    std::mutex queue_guard_;
    std::shared_ptr<Operation> queued_, current_;
    std::thread thread_;
    std::atomic_bool failed_{false};

    DWORD io_result(OVERLAPPED& io, DWORD& length, BOOL immediate, uint64_t deadline) const {
        if (immediate) return ERROR_SUCCESS;
        const DWORD error = GetLastError();
        if (error != ERROR_IO_PENDING) return error;
        const uint64_t now = GetTickCount64();
        const DWORD wait = deadline == UINT64_MAX ? INFINITE : static_cast<DWORD>(now < deadline ? deadline - now : 0);
        const HANDLE events[]{shutdown_.get(), io_.get()};
        if (WaitForMultipleObjects(2, events, FALSE, wait) == WAIT_OBJECT_0 + 1) {
            return GetOverlappedResult(pipe_.get(), &io, &length, TRUE) ? ERROR_SUCCESS : GetLastError();
        }
        CancelIoEx(pipe_.get(), &io);
        GetOverlappedResult(pipe_.get(), &io, &length, TRUE);
        return ERROR_OPERATION_ABORTED;
    }

    OVERLAPPED begin_io() const {
        ResetEvent(io_.get());
        OVERLAPPED io{};
        io.hEvent = io_.get();
        return io;
    }

    DWORD connect() const {
        auto io = begin_io();
        DWORD ignored = 0;
        const BOOL immediate = ConnectNamedPipe(pipe_.get(), &io);
        return io_result(io, ignored, immediate, UINT64_MAX);
    }

    std::optional<wire::Message> receive(DWORD limit, uint64_t due) const {
        if (GetTickCount64() >= due || WaitForSingleObject(shutdown_.get(), 0) != WAIT_TIMEOUT)
            return std::nullopt;
        std::vector<char> bytes(limit);
        auto io = begin_io();
        DWORD length = 0;
        const BOOL immediate = ReadFile(pipe_.get(), bytes.data(), limit, &length, &io);
        if (io_result(io, length, immediate, due) != ERROR_SUCCESS || length > limit) return std::nullopt;
        return wire::decode(std::string_view(bytes.data(), length), limit);
    }

    bool send(std::string_view body) const {
        if (body.size() + 4 > wire::control_size || WaitForSingleObject(shutdown_.get(), 0) != WAIT_TIMEOUT)
            return false;
        const auto bytes = wire::frame(body);
        auto io = begin_io();
        DWORD length = 0;
        const BOOL immediate = WriteFile(pipe_.get(), bytes.data(), static_cast<DWORD>(bytes.size()), &length, &io);
        return io_result(io, length, immediate, GetTickCount64() + 500) == ERROR_SUCCESS && length == bytes.size();
    }

    DWORD wait_peer_close() const {
        auto io = begin_io();
        DWORD length = 0;
        char unexpected{};
        const BOOL immediate = ReadFile(pipe_.get(), &unexpected, 1, &length, &io);
        // Broken pipe, EOF, extra data and timeout all end this one-use connection.
        return io_result(io, length, immediate, GetTickCount64() + 500);
    }

    bool dispatch(const std::shared_ptr<Operation>& op) {
        {
            std::lock_guard lock(queue_guard_);
            if (WaitForSingleObject(shutdown_.get(), 0) != WAIT_TIMEOUT) return false;
            queued_ = current_ = op;
        }
        if (!PostMessageW(main_, WM_APP_IPC_WAKE, 0, 0)) op->cancel();
        bool connected = true;
        for (;;) {
            const uint64_t now = GetTickCount64();
            if (now >= op->deadline) op->cancel();
            const HANDLE events[]{shutdown_.get(), op->done.get()};
            const DWORD result = WaitForMultipleObjects(2, events, FALSE, 5);
            if (result == WAIT_OBJECT_0 + 1) break;
            if (result != WAIT_TIMEOUT || !PeekNamedPipe(pipe_.get(), nullptr, 0, nullptr, nullptr, nullptr)) {
                op->cancel();
                connected = false;
                break;
            }
            // If the GUI won admission it owns the result. Bound IPC waiting
            // independently in case an edit provider stalls during that call.
            if (now >= op->deadline + 500) {
                connected = false;
                break;
            }
        }
        std::lock_guard lock(queue_guard_);
        if (queued_ == op) queued_.reset();
        current_.reset();
        return connected;
    }

    void listen() noexcept {
        try {
            while (WaitForSingleObject(shutdown_.get(), 0) == WAIT_TIMEOUT) {
                const DWORD connection = connect();
                if (connection == ERROR_NO_DATA) {
                    DisconnectNamedPipe(pipe_.get());
                    continue;
                }
                if (connection != ERROR_SUCCESS && connection != ERROR_PIPE_CONNECTED) break;
                ULONG pid = 0;
                if (GetNamedPipeClientProcessId(pipe_.get(), &pid) && pid != 0) {
                    auto client = std::make_shared<Handle>(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE, FALSE, pid));
                    if (*client && process_matches(client->get(), peer_)) conversation(pid, client);
                }
                DisconnectNamedPipe(pipe_.get());
            }
        } catch (const std::exception&) {
            DisconnectNamedPipe(pipe_.get());
        }
        failed_.store(WaitForSingleObject(shutdown_.get(), 0) == WAIT_TIMEOUT);
        PostMessageW(main_, WM_APP_IPC_STOPPED, 0, 0);
        SetEvent(stopped_.get());
    }

    void conversation(ULONG pid, const std::shared_ptr<Handle>& client) {
        using F = wire::Field;
        const auto capture_due = GetTickCount64() + 500;
        const auto capture = receive(wire::control_size, capture_due);
        if (!capture || capture->str(F::kind) != L"capture" || !capture->exact({F::hwnd, F::focus_hwnd, F::lease_ms}) ||
            capture->num(F::lease_ms) < 1000 || capture->num(F::lease_ms) > 30000 ||
            capture->num(F::hwnd) > UINTPTR_MAX || capture->num(F::focus_hwnd) > UINTPTR_MAX) return;
        const auto session = wire::ascii(capture->str(F::session));
        const auto association = ",\"session\":\"" + session + "\"";
        auto captured = std::make_shared<Operation>(Action::Capture, capture_due);
        captured->hwnd = reinterpret_cast<HWND>(static_cast<uintptr_t>(capture->num(F::hwnd)));
        captured->focus = reinterpret_cast<HWND>(static_cast<uintptr_t>(capture->num(F::focus_hwnd)));
        captured->client = client;
        captured->connection = session;
        captured->lease = capture->num(F::lease_ms);
        if (!dispatch(captured)) return;
        const std::string capture_reply = "{\"version\":1,\"kind\":\"capture_result\"" + association;
        if (captured->state.load() != OpState::Ready) {
            const std::string editor = captured->editor ? std::string("\"") + captured->editor + "\"" : "null";
            if (send(capture_reply + ",\"binding\":null,\"editor_id\":" + editor +
                     ",\"result\":\"refused\",\"reason\":\"" + captured->reason + "\"}")) wait_peer_close();
            return;
        }

        const auto due = captured->lease;
        const auto binding = captured->binding;
        const auto ids = association + ",\"binding\":\"" + binding + "\"";
        if (!send(capture_reply + ",\"binding\":\"" + binding + "\",\"editor_id\":\"" + captured->editor +
                  "\",\"result\":\"ready\"}")) return;
        const auto related = [&](const wire::Message& m) {
            return m.str(F::session) == capture->str(F::session) && m.str(F::binding) == std::wstring(binding.begin(), binding.end());
        };

        auto next = receive(wire::control_size, due);
        if (!next || !related(*next)) return;
        if (next->str(F::kind) != L"handoff_panel" || !next->exact({F::binding, F::panel_hwnd}) ||
            next->num(F::panel_hwnd) > UINTPTR_MAX) return;
        auto handoff = std::make_shared<Operation>(Action::Handoff, (std::min)(due, GetTickCount64() + 500));
        handoff->panel = reinterpret_cast<HWND>(static_cast<uintptr_t>(next->num(F::panel_hwnd)));
        handoff->client = client;
        handoff->client_pid = pid;
        handoff->binding = binding;
        handoff->connection = session;
        if (!dispatch(handoff)) return;
        const auto handoff_result = handoff->state.load();
        // The v1 refusal confirms that activation never started.
        if (handoff_result == OpState::ActivationUnconfirmed) return;
        const bool ready = handoff_result == OpState::Ready;
        if (!send("{\"version\":1,\"kind\":\"handoff_result\"" + ids +
                  ",\"result\":\"" + (ready ? "ready" : "refused") + "\"}")) return;
        if (!ready) { wait_peer_close(); return; }

        const auto start = receive(wire::control_size, due);
        if (!start || !related(*start) || start->str(F::kind) != L"start" ||
            !start->exact({F::binding, F::operation_id, F::byte_length, F::deadline_tick_ms}) ||
            !wire::valid_id(start->str(F::operation_id))) return;
        const auto operation = wire::ascii(start->str(F::operation_id));
        const auto end = (std::min)(due, start->num(F::deadline_tick_ms));
        // Frames may already have arrived at expiry. Admission uses the
        // operation deadline, while the bounded read allows a refusal receipt.
        const auto read_due = (std::min)(due, end + 500);
        const auto late_handoff = [&](const std::optional<wire::Message>& msg) {
            if (!msg || !related(*msg) || msg->str(F::kind) != L"handoff_panel" ||
                !msg->exact({F::binding, F::panel_hwnd})) return false;
            if (send("{\"version\":1,\"kind\":\"handoff_result\"" + ids + ",\"result\":\"refused\"}"))
                wait_peer_close();
            return true;
        };
        const auto chunk = receive(wire::operation_size, read_due);
        const auto current = [&](const wire::Message& m) { return related(m) && m.str(F::operation_id) == start->str(F::operation_id); };
        if (late_handoff(chunk) || !chunk || !current(*chunk) ||
            chunk->str(F::kind) != L"chunk" || !chunk->exact({F::binding, F::operation_id, F::index, F::text}) ||
            chunk->num(F::index) != 0) return;
        const auto finish = receive(wire::control_size, read_due);
        if (late_handoff(finish) || !finish || !current(*finish) || finish->str(F::kind) != L"finish" ||
            !finish->exact({F::binding, F::operation_id})) return;
        const auto& text = chunk->str(F::text);
        const int length = wire::byte_length(text);
        auto result = OpState::Refused;
        if (length > 0 && static_cast<uint64_t>(length) == start->num(F::byte_length) &&
            static_cast<unsigned>(length) <= wire::chunk_bytes) {
            auto commit = std::make_shared<Operation>(Action::Commit, end);
            commit->binding = binding;
            commit->connection = session;
            commit->client = client;
            commit->payload = text;
            if (!dispatch(commit)) return;
            result = commit->state.load();
        }
        const char* outcome = result == OpState::Committed ? "committed" : result == OpState::Unknown ? "unknown" : "refused";
        if (send("{\"version\":1,\"kind\":\"result\"" + ids + ",\"operation_id\":\"" + operation +
                 "\",\"result\":\"" + outcome + "\"}")) wait_peer_close();
    }
};
