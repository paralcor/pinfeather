#pragma once
#include "EditorWindow.hpp"

class CompositionSink final : public Microsoft::WRL::RuntimeClass<
    Microsoft::WRL::RuntimeClassFlags<Microsoft::WRL::ClassicCom>, ITfCompositionSink> {
public:
    STDMETHODIMP OnCompositionTerminated(TfEditCookie, ITfComposition*) override { return S_OK; }
};

class CompositionViewFixture final : public Microsoft::WRL::RuntimeClass<
    Microsoft::WRL::RuntimeClassFlags<Microsoft::WRL::ClassicCom>, ITfCompositionView> {
    class Alias final : public ITfCompositionView {
    public:
        explicit Alias(CompositionViewFixture& owner) : owner_(owner) {}
        STDMETHODIMP QueryInterface(REFIID iid, void** result) override { return owner_.QueryInterface(iid, result); }
        STDMETHODIMP_(ULONG) AddRef() override { return owner_.AddRef(); }
        STDMETHODIMP_(ULONG) Release() override { return owner_.Release(); }
        STDMETHODIMP GetOwnerClsid(CLSID* clsid) override { return owner_.GetOwnerClsid(clsid); }
        STDMETHODIMP GetRange(ITfRange** range) override { return owner_.GetRange(range); }
    private:
        CompositionViewFixture& owner_;
    };

public:
    ITfCompositionView* alias() { return &alias_; }
    STDMETHODIMP GetOwnerClsid(CLSID*) override { return E_NOTIMPL; }
    STDMETHODIMP GetRange(ITfRange**) override { return E_NOTIMPL; }

private:
    Alias alias_{*this};
};

inline void phase_one_self_test() {
    Apartment apartment;
    ThreadManager tsf;
    Editor a(tsf, L"ABCDE"), b(tsf, L"ABCDE");
    const auto apply = [](Editor& editor, const Binding& binding, std::wstring_view value) {
        return editor.request(TF_ES_SYNC | TF_ES_READWRITE, [&](TfEditCookie cookie) {
            return editor.replace_locked(binding, cookie, value);
        });
    };
    const Binding first = a.capture();
    check(a.request(TF_ES_SYNC | TF_ES_READ, [&](TfEditCookie) { return a.eligible(first); }), "Initial A idle");
    check(b.request(TF_ES_SYNC | TF_ES_READ, [&](TfEditCookie) { return b.idle(); }), "Initial B idle");
    check(a.request(TF_ES_SYNC | TF_ES_READ, [&](TfEditCookie cookie) {
        return a.replace_locked(first, cookie, L"blocked");
    }), "Write under read lock", TS_E_NOLOCK);

    auto sink = Microsoft::WRL::Make<CompositionSink>();
    require(sink, "Composition sink allocation");
    ComPtr<ITfComposition> composition;
    const Binding before_composition = a.capture();
    check(a.request(TF_ES_SYNC | TF_ES_READWRITE, [&](TfEditCookie cookie) {
        ComPtr<ITfRange> range;
        HRESULT result = a.context->GetStart(cookie, range.GetAddressOf());
        if (result != S_OK) return result;
        return a.compositions->StartComposition(cookie, range.Get(), sink.Get(), composition.GetAddressOf());
    }), "Start composition on A");
    require(composition, "Synthetic composition was declined");
    check(apply(a, before_composition, L"blocked"), "New composition revoked the prior binding", S_FALSE);
    check(apply(a, a.capture(), L"blocked"), "Lock-time composition refused", S_FALSE);
    check(apply(b, before_composition, L"blocked"), "B refused A binding", S_FALSE);
    require(a.store->text() == L"ABCDE" && b.store->text() == L"ABCDE", "Refusal changed text");
    check(a.request(TF_ES_SYNC | TF_ES_READWRITE, [&](TfEditCookie cookie) {
        return composition->EndComposition(cookie);
    }), "End composition");
    composition.Reset();
    check(apply(a, before_composition, L"blocked"), "Finished composition kept old binding revoked", S_FALSE);

    check(a.store->replace_selection(L"!"), "Previous manual edit");
    a.store->select({4, 1});
    const Binding before_move = a.capture();
    a.store->select({0, 0});
    a.store->select({4, 1});
    check(apply(a, before_move, L"blocked"), "Position ABA refused", S_FALSE);
    check(apply(a, a.capture(), L"BCD"), "Same text refused", S_FALSE);
    require(a.store->selection().anchor == 4 && a.store->selection().active == 1,
            "Same-text refusal changed selection direction");

    const Binding operation = a.capture();
    check(apply(a, operation, L"\u6587\U0001F642"), "Replace selected Unicode range");
    require(a.store->text() == L"A\u6587\U0001F642E!", "Unexpected document after replacement");
    require(a.store->selection().active == 4 && a.store->selection().anchor == 4, "Caret did not land after payload");
    check(apply(a, operation, L"duplicate"), "Repeat operation refused", S_FALSE);
    check(a.store->replace_selection(L"+"), "Following manual edit");
    require(a.store->undo() && a.store->text() == L"A\u6587\U0001F642E!", "First undo affected paste");
    require(a.store->undo() && a.store->text() == L"ABCDE!", "Second undo did not isolate paste");
    require(a.store->undo() && a.store->text() == L"ABCDE", "Third undo did not restore original");
    require(!a.store->undo(), "Unexpected undo operation");

    Editor rebuilt(tsf, L"ABCDE");
    check(apply(rebuilt, a.capture(), L"blocked"), "Fresh A refused previous instance", S_FALSE);
    require(rebuilt.store->text() == L"ABCDE" && b.store->text() == L"ABCDE", "Other editor changed");

    const Binding before_queue = a.capture();
    HRESULT observed = E_PENDING;
    int queue_order = 0;
    check(a.request(TF_ES_ASYNC | TF_ES_READWRITE, [&](TfEditCookie cookie) {
        if (queue_order != 0) return E_UNEXPECTED;
        ComPtr<ITfRange> range;
        HRESULT result = a.context->GetStart(cookie, range.GetAddressOf());
        if (result != S_OK) return result;
        result = a.compositions->StartComposition(cookie, range.Get(), sink.Get(), composition.GetAddressOf());
        if (result == S_OK && composition) queue_order = 1;
        return result;
    }), "Queue composition", TF_S_ASYNC);
    check(a.request(TF_ES_ASYNC | TF_ES_READ, [&](TfEditCookie) {
        observed = queue_order == 1 ? a.eligible(before_queue) : E_UNEXPECTED;
        queue_order = 2;
        return observed;
    }), "Queue final read", TF_S_ASYNC);
    const ULONGLONG due = GetTickCount64() + 2500;
    while (queue_order < 2) {
        const ULONGLONG now = GetTickCount64();
        require(now < due, "TSF asynchronous queue timed out");
        const DWORD waited = MsgWaitForMultipleObjectsEx(0, nullptr, static_cast<DWORD>(due - now),
                                                         QS_ALLINPUT, MWMO_INPUTAVAILABLE);
        require(waited == WAIT_OBJECT_0, "TSF asynchronous queue did not become ready");
        MSG input{};
        if (PeekMessageW(&input, nullptr, 0, 0, PM_REMOVE)) DispatchMessageW(&input);
    }
    check(observed, "Queued final read observed prior composition", S_FALSE);
    check(a.request(TF_ES_SYNC | TF_ES_READWRITE, [&](TfEditCookie cookie) {
        return composition->EndComposition(cookie);
    }), "End queued composition");
    composition.Reset();

    std::puts("{\"application_text_stores\":2,\"initial_idle\":true,\"read_lock_denies_write\":true,"
              "\"composition_before_finish_refused\":true,\"composition_end_kept_old_binding_revoked\":true,"
              "\"B_and_rebuild_refused\":true,\"selection_aba_refused\":true,\"same_text_unchanged\":true,"
              "\"unicode_replaced_once\":true,\"three_undo_boundaries\":true,\"queued_tsf_order\":true}");
}

inline void pipe_self_test() {
    const auto name = pipe_name(GetCurrentProcessId());
    {
        IpcServer server(nullptr, L"");
        DWORD peer_closed = ERROR_OPERATION_ABORTED;
        std::atomic_bool sent{false};
        std::thread worker([&] {
            const auto status = server.connect();
            if (status != ERROR_SUCCESS && status != ERROR_PIPE_CONNECTED) return;
            sent = server.send(R"({"result":"committed"})");
            peer_closed = server.wait_peer_close();
        });
        bool received = false;
        {
            Handle client(CreateFileW(name.c_str(), pipe_client_access, 0, nullptr, OPEN_EXISTING,
                                      SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION, nullptr));
            if (client) {
                Sleep(100);
                // Only read after the bounded server write completed.
                const auto due = GetTickCount64() + 250;
                while (!sent && GetTickCount64() < due) Sleep(1);
                std::array<char, wire::control_size> bytes{};
                DWORD count = 0;
                received = sent && ReadFile(client.get(), bytes.data(), static_cast<DWORD>(bytes.size()), &count, nullptr) &&
                    std::string_view(bytes.data(), count) == wire::frame(R"({"result":"committed"})");
            } else {
                server.stop();
            }
        }
        worker.join();
        require(received && (peer_closed == ERROR_BROKEN_PIPE || peer_closed == ERROR_PIPE_NOT_CONNECTED),
                "Receipt could not be read before the server reaped client EOF");
    }
    {
        IpcServer server(nullptr, L"");
        server.start();
        server.stop();
        require(WaitForSingleObject(server.stopped_event(), 500) == WAIT_OBJECT_0, "Pending pipe listener did not stop");
        server.join();
        require(!server.failed(), "Listener shutdown failed");
    }
}

inline int self_test() {
    phase_one_self_test();
    using F = wire::Field;
    const std::string capture = R"({"kind":"capture","version":1,"session":"0123456789abcdef0123456789abcdef","hwnd":123,"focus_hwnd":42,"lease_ms":15000})";
    const auto decoded = wire::decode(wire::frame(capture), wire::control_size);
    require(decoded && decoded->exact({F::hwnd, F::focus_hwnd, F::lease_ms}) && decoded->num(F::focus_hwnd) == 42,
            "Capture frame mismatch");
    require(!wire::decode(wire::frame(capture) + "x", wire::control_size), "Extra pipe bytes accepted");
    const auto prefix = capture.substr(0, capture.size() - 1);
    require(!wire::decode(wire::frame(prefix + R"(,"hwnd":777})"), wire::control_size), "Duplicate field accepted");
    require(!wire::decode(wire::frame(prefix + R"(,"extra":777})"), wire::control_size), "Unknown field accepted");
    require(!wire::decode(wire::frame(std::string(1, '\xFF')), wire::control_size), "Malformed UTF-8 accepted");
    const auto id = random_binding();
    require(wire::valid_id(std::wstring(id.begin(), id.end())), "Binding is not 32 hex digits");

    Apartment apartment;
    ThreadManager tsf;
    Editor editor(tsf, L"ABCDE");
    editor.store->select({4, 1});
    const auto source = editor.capture();
    auto apply = [&](std::wstring_view value) {
        return editor.request(TF_ES_SYNC | TF_ES_READWRITE, [&](TfEditCookie cookie) {
            return editor.replace_locked(source, cookie, value);
        });
    };
    const WCHAR surrogate[] = {0xD800};
    for (const auto text : {std::wstring_view(L"x\r"), std::wstring_view(L"x\n"), std::wstring_view(L"x\t"),
                           std::wstring_view(surrogate, 1), std::wstring_view(L"BCD")}) {
        check(apply(text), "Invalid or same-text replacement", S_FALSE);
    }
    check(apply(std::wstring(511, L'x')), "Replacement would exceed the document cap", S_FALSE);
    require(editor.store->version() == source.version && editor.store->selection().anchor == 4 && !editor.store->undo(),
            "Refusal changed the reverse selection or undo");
    const std::wstring payload = std::wstring(508, L'x') + L"\U0001F642";
    check(apply(payload), "512-code-unit replacement");
    require(editor.store->length() == 512 && editor.store->undo() && editor.store->selection().anchor == 4 &&
            editor.store->selection().active == 1 && !editor.store->undo(), "Replacement changed undo boundaries");

    const auto before = editor.store->version();
    check(editor.request(TF_ES_SYNC | TF_ES_READWRITE, [&](TfEditCookie) {
        TS_TEXTCHANGE change{};
        return editor.store->SetText(0, 1, 4, L"\t", 1, &change);
    }), "Text-store SetText rejected invalid data", TS_E_FORMAT);
    ApplicationWriteResult failed{E_FAIL};
    editor.request(TF_ES_SYNC | TF_ES_READWRITE, [&](TfEditCookie cookie) {
        ComPtr<ITfRange> range;
        const auto status = editor.prepare_replace(editor.capture(), cookie, L"x", range);
        failed = status == S_OK ? editor.store->replace_from_edit_session(*range.Get(), cookie, L"\t") :
            ApplicationWriteResult{status};
        return failed.status;
    });
    require(editor.store->version() == before &&
            write_result(failed, before, editor.store->version()) == OpState::Refused &&
            write_result({E_OUTOFMEMORY}, before, before) == OpState::Refused &&
            write_result({S_OK}, before, before) == OpState::Unknown &&
            write_result({E_OUTOFMEMORY}, before, before + 1) == OpState::Unknown, "Zero-write classification failed");

    auto first = Microsoft::WRL::Make<CompositionViewFixture>();
    auto second = Microsoft::WRL::Make<CompositionViewFixture>();
    require(first && second, "Composition view fixture allocation");
    ITfCompositionView* view = first.Get();
    auto* alias = first->alias();
    ITfCompositionView* other = second.Get();
    require(view != alias, "Composition views must have distinct interface addresses");
    ComPtr<IUnknown> canonical, alias_identity, other_identity;
    check(view->QueryInterface(IID_PPV_ARGS(canonical.GetAddressOf())), "Primary view identity");
    check(alias->QueryInterface(IID_PPV_ARGS(alias_identity.GetAddressOf())), "Alias view identity");
    check(other->QueryInterface(IID_PPV_ARGS(other_identity.GetAddressOf())), "Other view identity");
    require(canonical.Get() == alias_identity.Get() && canonical.Get() != other_identity.Get(),
            "Composition view identities did not match the fixture");
    auto& store = *editor.store.Get();
    const auto start = [&](ITfCompositionView* composition, BOOL expected) {
        BOOL allowed = !expected;
        check(store.OnStartComposition(composition, &allowed), "Temporary composition start");
        require(allowed == expected, "Wrong admission for temporary composition");
    };
    const auto classify = [&](auto callbacks) {
        const auto write = store.application_write([&] { callbacks(); return S_OK; });
        require(store.version() == before, "Temporary composition callbacks changed the store version");
        return write_result(write, before, before + 1);
    };
    require(classify([&] {
        start(view, TRUE); store.OnUpdateComposition(alias, nullptr); store.OnEndComposition(alias);
    }) == OpState::Committed, "Aliases of the same application composition were rejected");
    require(classify([&] {
        start(view, TRUE); start(view, FALSE); store.OnEndComposition(view);
    }) == OpState::Unknown, "Duplicate application composition was accepted");
    require(classify([&] {
        start(view, TRUE); store.OnEndComposition(view); start(other, FALSE);
    }) == OpState::Unknown, "Second application composition after End was accepted");
    require(classify([&] {
        start(view, TRUE); store.OnUpdateComposition(other, nullptr); store.OnEndComposition(view);
    }) == OpState::Unknown, "Mismatched application composition update was accepted");
    require(classify([&] {
        start(view, TRUE); store.OnEndComposition(other); store.OnEndComposition(view);
    }) == OpState::Unknown, "Mismatched application composition end was accepted");
    require(classify([&] { start(view, TRUE); }) == OpState::Unknown, "Open composition was accepted");
    require(classify([] {}) == OpState::Committed, "Application write scope did not reset");

    Operation pending(Action::Commit, 100);
    require(pending.admit_before([&] {
        require(pending.state.load() == OpState::Admitting, "Read clock before taking admission");
        pending.cancel();
        return uint64_t{100};
    }) == Admission::Expired, "Late owner was admitted");
    Operation cancelled(Action::Commit, 100);
    cancelled.cancel();
    require(cancelled.admit_before([]() -> uint64_t { throw std::runtime_error("Read clock after cancellation"); }) ==
            Admission::Cancelled, "Cancelled operation was admitted");

    bool revoked = false, restored = false;
    const auto revoke = [&] { revoked = true; };
    const auto restore = [&] { restored = true; };
    require(!activate_editor(WA_CLICKACTIVE, true, EditorFocus::Restore, revoke, restore) && revoked && !restored,
            "Click activation restored the old editor");
    require(activate_editor(WA_ACTIVE, true, EditorFocus::Restore, revoke, restore) == 0 && restored,
            "Keyboard activation did not handle and return zero");
    restored = false;
    require(activate_editor(WA_ACTIVE, true, EditorFocus::Child, revoke, restore) == 0 && !restored,
            "Keyboard activation with existing child focus must return zero without refocusing");
    require(!activate_editor(MAKEWPARAM(WA_ACTIVE, 1), true, EditorFocus::Restore, revoke, restore) && !restored,
            "Minimized activation restored an editor");
    uint64_t now = 100;
    bool foreground = false;
    const auto clock = [&] { return now; };
    const auto is_foreground = [&] { return foreground; };
    const auto start_activation = [] { return true; };
    require(activate_before(600, clock, start_activation, is_foreground, [&](UINT budget) {
        require(budget == 500, "Handoff did not use the remaining budget");
        now += 75;
        return foreground = true;
    }) == PanelActivation::Ready, "Activation after 50 ms was refused");
    foreground = false;
    require(activate_before(600, clock, start_activation, is_foreground, [](UINT) {
        return false;
    }) == PanelActivation::Unconfirmed, "An issued activation timed out without an unconfirmed result");
    now = 600;
    require(activate_before(600, clock, [] { require(false, "Expired handoff tried to activate"); return false; },
                            is_foreground, [](UINT) { return false; }) == PanelActivation::NotStarted,
            "Expired activation was not classified as unstarted");
    pipe_self_test();
    std::puts(R"({"native_frames":true,"payload_boundaries":true,"reverse_selection_undo":true,"admit_before_clock":true,"set_text_zero_write":true,"application_composition_identity":true,"activation_rules":true,"handoff_activation_budget":true,"client_close_first":true,"shutdown":true})");
    return 0;
}
