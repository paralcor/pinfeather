#pragma once

#include "NativeTsf.hpp"
#include "IpcServer.hpp"
#include <windowsx.h>

enum class EditorFocus { Child, Restore, Other };

template<class Revoke, class Restore>
std::optional<LRESULT> activate_editor(WPARAM activation, bool foreground, EditorFocus focus,
                                       Revoke revoke, Restore restore) {
    if (LOWORD(activation) == WA_CLICKACTIVE) revoke();
    if (LOWORD(activation) == WA_ACTIVE && HIWORD(activation) == 0 && foreground &&
        focus != EditorFocus::Other) {
        if (focus == EditorFocus::Restore) restore();
        return 0;
    }
    return std::nullopt;
}

enum class PanelActivation { NotStarted, Unconfirmed, Ready };

template<class Clock, class Activate, class Foreground, class Flush>
PanelActivation activate_before(uint64_t deadline, Clock clock, Activate activate, Foreground foreground, Flush flush) {
    if (clock() >= deadline || !activate()) return PanelActivation::NotStarted;
    if (!foreground()) {
        const auto now = clock();
        if (now >= deadline || !flush(static_cast<UINT>(deadline - now))) return PanelActivation::Unconfirmed;
    }
    return clock() < deadline && foreground() ? PanelActivation::Ready : PanelActivation::Unconfirmed;
}

inline void extend_drag(TextStore& store, int edge) {
    auto selection = store.selection();
    selection.active = edge < 0 ? store.previous(selection.active) : store.next(selection.active);
    store.select(selection);
}

class EditorWindow {
public:
    EditorWindow(std::wstring peer, FILE* trace, bool fixture = false, bool late_lock = false,
                 bool select_all = false, uint64_t ready_tag = 0, std::wstring startup_job = {})
        : a_(tsf_, fixture ? L"ABCDE" : L""), a_view_{this, &a_}, b_view_{this, nullptr},
          peer_(std::move(peer)), trace_(trace), fixture_(fixture), late_lock_(late_lock),
          fixture_selection_(select_all ? Selection{5, 0} : Selection{4, 1}), ready_tag_(ready_tag),
          startup_job_(std::move(startup_job)) {
        if (fixture_) b_view_.editor = &b_.emplace(tsf_, L"ABCDE");
    }

    int run() {
        instance_ = GetModuleHandleW(nullptr);
        register_class(editor_pairing::window_class, main_proc, COLOR_WINDOW, IDC_ARROW);
        register_class(L"PinfeatherNativeTextStore", field_proc, COLOR_WINDOW, IDC_IBEAM);
        const DWORD style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        main_ = CreateWindowExW(0, editor_pairing::window_class, L"片羽配套编辑器",
                                style | (fixture_ ? 0 : WS_THICKFRAME), CW_USEDEFAULT, CW_USEDEFAULT,
                                fixture_ ? 670 : 760, fixture_ ? 210 : 150, nullptr, nullptr, instance_, this);
        require(main_, "Main window creation failed");
        if (fixture_) {
            check(tsf_.value->SetFocus(a_.manager.Get()), "Fixture TSF focus");
            a_.store->select(fixture_selection_);
        }
        server_ = std::make_unique<IpcServer>(main_, peer_, !fixture_);
        server_->start();
        if (fixture_) {
            std::printf("%llu %llu\n", static_cast<unsigned long long>(reinterpret_cast<uintptr_t>(main_)),
                        static_cast<unsigned long long>(reinterpret_cast<uintptr_t>(a_view_.window)));
            std::fflush(stdout);
        } else {
            if (!closed_) require(SetPropW(main_, editor_pairing::ready_property,
                                           editor_pairing::ready_value(ready_tag_)), "Window readiness failed");
            if (!startup_job_.empty()) require(!closed_ && editor_pairing::claim_startup_job(startup_job_),
                                               "Editor startup ownership handoff failed");
            ShowWindow(main_, SW_SHOW);
            if (!GetFocus() || GetFocus() == main_) SetFocus(a_view_.window);
        }
        log("server_ready");

        bool failed = false;
        const HANDLE stopped = server_->stopped_event();
        for (;;) {
            const bool pending_layout = a_.store->has_pending_layout_flush() ||
                (b_ && b_->store->has_pending_layout_flush());
            const DWORD wait = pending_layout ? 20 : INFINITE;
            const auto ready = MsgWaitForMultipleObjectsEx(1, &stopped, wait, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
            if (ready == WAIT_OBJECT_0) break;
            if (ready == WAIT_TIMEOUT) { retry_layout_flushes(); continue; }
            if (ready != WAIT_OBJECT_0 + 1) { failed = true; break; }
            MSG message{};
            const BOOL has_message = PeekMessageW(&message, nullptr, 0, 0, PM_REMOVE);
            // Complete handoff after TSF releases the read lock and before
            // dispatching any newly retrieved keyboard input.
            complete_handoff();
            if (!has_message) { retry_layout_flushes(); continue; }
            if (message.message == WM_QUIT) { failed = true; break; }
            if (!tsf_key(message)) {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
            complete_handoff();
            retry_layout_flushes();
        }
        if (failed) server_->stop();
        server_->join();
        failed = failed || server_->failed();
        server_.reset();
        if (IsWindow(main_)) DestroyWindow(main_);
        if (fixture_) report_fixture();
        return failed ? 1 : 0;
    }

private:
    friend void product_editing_self_test();
    struct View {
        EditorWindow* app;
        Editor* editor;
        HWND window = nullptr;
        WCHAR pending_high = 0;
        bool dragging = false;
        int drag_edge = 0;
        std::optional<int> last_drag_x;
    };
    struct ActiveBinding {
        View* view;
        Binding source;
        std::string session, token;
        uint64_t expiry;
        bool handed_off = false;
    };

    Apartment apartment_;
    ThreadManager tsf_;
    Editor a_;
    std::optional<Editor> b_;
    View a_view_, b_view_;
    std::wstring peer_;
    FILE* trace_;
    bool fixture_, late_lock_;
    Selection fixture_selection_;
    uint64_t ready_tag_;
    std::wstring startup_job_;
    HINSTANCE instance_ = nullptr;
    HWND main_ = nullptr;
    HWND hint_ = nullptr;
    View* last_focused_view_ = nullptr;
    std::optional<ActiveBinding> binding_;
    std::unique_ptr<IpcServer> server_;
    std::shared_ptr<Operation> handoff_, delayed_;
    bool closed_ = false;
    bool late_dispatched_ = false;

    void log(const char* event, const View* view = nullptr) const {
        if (!trace_) return;
        std::fprintf(trace_, "%s %s\n", event, !view ? "-" : (view == &a_view_ ? "A" : "B"));
        std::fflush(trace_);
    }

    void report_fixture() {
        const auto original = [&] {
            const auto selection = a_.store->selection();
            return a_.store->text() == L"ABCDE" && selection.anchor == fixture_selection_.anchor &&
                   selection.active == fixture_selection_.active;
        };
        std::wstring feathers;
        for (int i = 0; i < 256; ++i) feathers += L"\U0001FAB6";
        const auto selection = a_.store->selection();
        const auto end = static_cast<LONG>(feathers.size());
        const bool committed_text = a_.store->text() == feathers;
        const bool committed_caret = selection.anchor == end && selection.active == end;
        const bool untouched = original() && !a_.store->undo();
        const bool one_undo = !untouched && a_.store->undo() && original() && !a_.store->undo();
        std::printf("{\"zero_writes\":%s,\"one_undo\":%s,\"b_unchanged\":%s,\"late_lock\":%s,"
                    "\"committed_text\":%s,\"committed_caret\":%s}\n",
                    untouched ? "true" : "false", one_undo ? "true" : "false",
                    b_->store->text() == L"ABCDE" ? "true" : "false", late_dispatched_ ? "true" : "false",
                    committed_text ? "true" : "false", committed_caret ? "true" : "false");
    }

    void register_class(const wchar_t* name, WNDPROC procedure, int color, LPCWSTR cursor) const {
        WNDCLASSW wc{};
        wc.hInstance = instance_;
        wc.lpfnWndProc = procedure;
        wc.lpszClassName = name;
        wc.hCursor = LoadCursorW(nullptr, cursor);
        wc.hbrBackground = reinterpret_cast<HBRUSH>(static_cast<INT_PTR>(color + 1));
        require(RegisterClassW(&wc), "Window class registration failed");
    }

    HWND control(HWND parent, const wchar_t* type, const wchar_t* text, DWORD style,
                 int x, int y, int width, int height, void* data = nullptr) const {
        HWND window = CreateWindowExW(0, type, text, WS_CHILD | WS_VISIBLE | style, x, y, width, height,
                                      parent, nullptr, instance_, data);
        if (window) SendMessageW(window, WM_SETFONT, reinterpret_cast<WPARAM>(GetStockObject(DEFAULT_GUI_FONT)), TRUE);
        return window;
    }

    bool main_controls(HWND root) {
        if (!fixture_) {
            hint_ = control(root, L"STATIC", L"按 Ctrl+Alt+V 打开快捷面板，点击「回贴原应用」插入选中的文本。",
                            0, 20, 15, 720, 22);
            return hint_ && control(root, L"PinfeatherNativeTextStore", L"", WS_BORDER,
                                    20, 45, 720, 40, &a_view_);
        }
        return control(root, L"STATIC", L"在 A 或 B 编辑。按 Ctrl+Alt+V 打开片羽快捷面板。", 0, 20, 15, 600, 22) &&
               control(root, L"STATIC", L"A", 0, 20, 52, 30, 22) &&
               control(root, L"PinfeatherNativeTextStore", L"", WS_BORDER, 58, 45, 575, 40, &a_view_) &&
               control(root, L"STATIC", L"B", 0, 20, 108, 30, 22) &&
               control(root, L"PinfeatherNativeTextStore", L"", WS_BORDER, 58, 101, 575, 40, &b_view_);
    }

    template<class T>
    static T* data(HWND window, UINT message, LPARAM param) {
        if (message == WM_NCCREATE) {
            auto* initial = static_cast<T*>(reinterpret_cast<const CREATESTRUCTW*>(param)->lpCreateParams);
            SetWindowLongPtrW(window, GWLP_USERDATA, reinterpret_cast<LONG_PTR>(initial));
            return initial;
        }
        return reinterpret_cast<T*>(GetWindowLongPtrW(window, GWLP_USERDATA));
    }

    bool matching_focus(const View& expected) const {
        if (!fixture_ && (GetForegroundWindow() != main_ || GetFocus() != expected.window)) return false;
        ComPtr<ITfDocumentMgr> focused;
        if (tsf_.value->GetFocus(focused.GetAddressOf()) != S_OK || !focused) return false;
        ComPtr<ITfContext> top;
        return focused.Get() == expected.editor->manager.Get() && focused->GetTop(top.GetAddressOf()) == S_OK &&
               top.Get() == expected.editor->context.Get();
    }

    bool bound_to(const Operation& op) const {
        return binding_ && binding_->session == op.connection && binding_->token == op.binding;
    }
    bool matches(const Operation& op) const {
        return bound_to(op) && binding_->view->editor->matches(binding_->source);
    }

    void revoke(const char* event) {
        if (binding_) log(event, binding_->view);
        binding_.reset();
    }

    bool valid_panel(const Operation& op) const {
        DWORD pid = 0;
        return op.panel && GetWindowThreadProcessId(op.panel, &pid) && pid == op.client_pid &&
               GetAncestor(op.panel, GA_ROOT) == op.panel && process_alive(op.client->get());
    }

    PanelActivation activate_panel(const Operation& op) const {
        if (fixture_) return PanelActivation::Ready;
        return activate_before(op.deadline, GetTickCount64, [&] { return SetForegroundWindow(op.panel) != 0; },
            [&] { return GetForegroundWindow() == op.panel; }, [&](UINT remaining) {
            DWORD_PTR ignored = 0;
            // Cross-thread activation can finish asynchronously. Wait in this
            // turn for that window to process its activation notification.
            return SendMessageTimeoutW(op.panel, WM_NULL, 0, 0, SMTO_BLOCK | SMTO_ABORTIFHUNG | SMTO_ERRORONEXIT,
                                       remaining, &ignored) != 0;
        });
    }

    void complete_handoff() {
        if (!handoff_) return;
        auto pending = std::exchange(handoff_, {});
        const bool authorized = !closed_ && GetTickCount64() < pending->deadline &&
            matches(*pending) && matching_focus(*binding_->view) && valid_panel(*pending);
        // SetForegroundWindow may cause synchronous activation callbacks.
        const auto activation = authorized ? activate_panel(*pending) : PanelActivation::NotStarted;
        if (activation == PanelActivation::Ready && matches(*pending)) {
            binding_->handed_off = true;
            log("handoff_ready", binding_->view);
            pending->complete(OpState::Ready);
        } else {
            const bool started = activation != PanelActivation::NotStarted;
            if (bound_to(*pending)) revoke(started ? "handoff_unconfirmed" : "handoff_refused");
            pending->complete(started ? OpState::ActivationUnconfirmed : OpState::Refused);
        }
    }

    HRESULT edit(const std::shared_ptr<Operation>& op, View& view, TfEditCookie cookie) {
        const auto admission = op->admit_before(GetTickCount64);
        if (late_lock_ && op->action == Action::Commit && GetTickCount64() >= op->deadline) {
            late_dispatched_ = true;
            std::puts("late_lock");
            std::fflush(stdout);
        }
        if (admission == Admission::Cancelled) return S_FALSE;
        if (op->action == Action::Capture) op->editor = &view == &a_view_ ? 'A' : 'B';
        if (admission == Admission::Expired || closed_ || !process_alive(op->client->get()) ||
            !matching_focus(view)) {
            if (bound_to(*op)) revoke("edit_refused");
            op->reason = "not_focused";
            op->complete(OpState::Refused);
            return S_FALSE;
        }
        if (op->action == Action::Capture) {
            if (view.dragging) {
                op->reason = "busy";
                op->complete(OpState::Refused);
                return S_FALSE;
            }
            const HRESULT idle = view.editor->idle();
            if (idle == S_OK) op->binding = random_binding();
            if (op->binding.empty()) {
                op->reason = idle == S_FALSE ? "capture_composing" : "capture_unavailable";
                log(op->reason, &view);
                op->complete(OpState::Refused);
                return S_FALSE;
            }
            op->lease += GetTickCount64();
            binding_ = ActiveBinding{&view, view.editor->capture(), op->connection, op->binding, op->lease};
            log("capture_ready", &view);
            op->complete(OpState::Ready);
            return S_OK;
        }
        if (op->action == Action::Handoff) {
            if (matches(*op) && !binding_->handed_off && view.editor->idle() == S_OK && valid_panel(*op)) {
                handoff_ = op;
                return S_OK;
            }
            if (bound_to(*op)) revoke("handoff_refused");
            op->complete(OpState::Refused);
            return S_FALSE;
        }
        ComPtr<ITfRange> range;
        if (!matches(*op) || !binding_->handed_off ||
            view.editor->prepare_replace(binding_->source, cookie, op->payload, range) != S_OK) {
            if (bound_to(*op)) revoke("commit_refused");
            op->complete(OpState::Refused);
            return S_FALSE;
        }

        op->state.store(OpState::Writing);
        const uint64_t version = view.editor->store->version();
        const auto write = view.editor->store->replace_from_edit_session(*range.Get(), cookie, op->payload);
        const OpState outcome = write_result(write, version, view.editor->store->version());
        revoke(outcome == OpState::Committed ? "committed" : outcome == OpState::Refused ? "refused" : "unknown");
        op->complete(outcome);
        return write.status;
    }

    void queue_edit(const std::shared_ptr<Operation>& op) {
        View* view = nullptr;
        if (op->action == Action::Capture) {
            revoke("replaced");
            if (op->focus) view = op->focus == a_view_.window ? &a_view_ : op->focus == b_view_.window ? &b_view_ : nullptr;
            if (op->hwnd != main_ || !view) {
                if (op->admit()) {
                    op->reason = "window_mismatch";
                    op->complete(OpState::Refused);
                }
                return;
            }
        } else if (bound_to(*op)) {
            view = binding_->view;
        }
        if (!view || closed_) { op->cancel(); return; }
        if (op->action == Action::Capture && view->dragging) {
            if (op->admit()) {
                op->reason = "busy";
                op->complete(OpState::Refused);
            }
            return;
        }

        const DWORD access = op->action == Action::Commit ? TF_ES_READWRITE : TF_ES_READ;
        const HRESULT result = view->editor->request(TF_ES_ASYNC | access, [this, op, view](TfEditCookie cookie) {
            try {
                return edit(op, *view, cookie);
            } catch (...) {
                if (bound_to(*op)) revoke("edit_error");
                const OpState state = op->state.load();
                if (state == OpState::Writing || state == OpState::Admitting)
                    op->complete(state == OpState::Writing ? OpState::Unknown : OpState::Refused);
                return E_FAIL;
            }
        });
        if (result != S_OK && result != TF_S_ASYNC) op->cancel();
    }

    void receive_request() {
        auto op = server_->take();
        if (!op || closed_) return;
        if (late_lock_ && op->action == Action::Commit) {
            const auto now = GetTickCount64();
            delayed_ = op;
            if (SetTimer(main_, 1, static_cast<UINT>((now < op->deadline ? op->deadline - now : 0) + 40), nullptr))
                return;
            delayed_.reset();
        }
        queue_edit(op);
    }

    bool tsf_key(const MSG& message) {
        if (!message.hwnd) return false;
        View* view = message.hwnd == a_view_.window ? &a_view_ :
                     message.hwnd == b_view_.window ? &b_view_ : nullptr;
        if (!view || GetFocus() != view->window) return false;
        BOOL eaten = FALSE;
        if (message.message == WM_KEYDOWN &&
            tsf_.keys->TestKeyDown(message.wParam, message.lParam, &eaten) == S_OK && eaten)
            return tsf_.keys->KeyDown(message.wParam, message.lParam, &eaten) == S_OK && eaten;
        if (message.message == WM_KEYUP &&
            tsf_.keys->TestKeyUp(message.wParam, message.lParam, &eaten) == S_OK && eaten)
            return tsf_.keys->KeyUp(message.wParam, message.lParam, &eaten) == S_OK && eaten;
        return false;
    }

    static void paint(View& view) {
        PAINTSTRUCT paint{};
        HDC dc = BeginPaint(view.window, &paint);
        auto& store = *view.editor->store.Get();
        SelectObject(dc, GetStockObject(DEFAULT_GUI_FONT));
        RECT client{};
        GetClientRect(view.window, &client);
        FillRect(dc, &client, GetSysColorBrush(COLOR_WINDOW));
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, GetSysColor(COLOR_WINDOWTEXT));
        TextOutW(dc, store.x_at(dc, 0), TextStore::top, store.text().data(), store.length());
        const auto selection = store.selection();
        if (GetFocus() == view.window && selection.start() != selection.end()) {
            RECT selected{store.x_at(dc, selection.start()), TextStore::top,
                          store.x_at(dc, selection.end()), TextStore::top + 18};
            InvertRect(dc, &selected);
        }
        if (GetFocus() == view.window) SetCaretPos(store.x_at(dc, selection.active), TextStore::top);
        EndPaint(view.window, &paint);
    }

    static bool can_manually_edit(const View& view) {
        return view.editor->request(TF_ES_SYNC | TF_ES_READ, [&](TfEditCookie) {
            return view.editor->idle();
        }) == S_OK;
    }

    static constexpr UINT_PTR drag_timer = 1;

    static void end_drag(View& view, bool release = true) {
        view.dragging = false;
        view.drag_edge = 0;
        view.last_drag_x.reset();
        KillTimer(view.window, drag_timer);
        if (release && GetCapture() == view.window) ReleaseCapture();
    }

    static bool drag_allowed(View& view, bool left_held) {
        return view.dragging && left_held && GetCapture() == view.window && can_manually_edit(view);
    }

    static void begin_drag(View& view, int x, bool extend_selection) {
        if (!can_manually_edit(view)) return;
        HDC dc = GetDC(view.window);
        if (!dc) return;
        auto& store = *view.editor->store.Get();
        SelectObject(dc, GetStockObject(DEFAULT_GUI_FONT));
        const LONG offset = store.offset_at(dc, x);
        ReleaseDC(view.window, dc);
        view.last_drag_x = x;
        store.select({extend_selection ? store.selection().anchor : offset, offset});
        SetCapture(view.window);
        view.dragging = GetCapture() == view.window;
    }

    static void track_drag(View& view, int x, bool releasing = false) {
        RECT client{};
        if (!GetClientRect(view.window, &client) || client.right <= client.left) return;
        const int edge = x < client.left ? -1 : x >= client.right ? 1 : 0;
        const int previous_edge = view.drag_edge;
        if (!releasing && edge && edge == previous_edge) return;
        if (!edge && previous_edge) KillTimer(view.window, drag_timer);
        view.drag_edge = edge;
        if (!edge && view.last_drag_x == x) return;
        auto& store = *view.editor->store.Get();
        HDC dc = GetDC(view.window);
        if (dc) {
            SelectObject(dc, GetStockObject(DEFAULT_GUI_FONT));
            const int visible_x = std::clamp(x, static_cast<int>(client.left), static_cast<int>(client.right - 1));
            const auto offset = store.offset_at(dc, visible_x);
            ReleaseDC(view.window, dc);
            view.last_drag_x = x;
            store.select({store.selection().anchor, offset});
        }
        if (!releasing && edge && !previous_edge && view.dragging) {
            if (!SetTimer(view.window, drag_timer, 50, nullptr)) view.drag_edge = 0;
        }
    }

    static void release_drag(View& view, int x) {
        if (view.last_drag_x != x && drag_allowed(view, true)) track_drag(view, x, true);
        end_drag(view);
    }

    static void character(View& view, WCHAR ch) {
        if (ch < L' ' || !can_manually_edit(view)) return;
        if (ch >= 0xD800 && ch <= 0xDBFF) {
            view.pending_high = ch;
            return;
        }
        WCHAR sequence[]{std::exchange(view.pending_high, WCHAR{}), ch};
        if (ch >= 0xDC00 && ch <= 0xDFFF) {
            if (sequence[0]) view.editor->store->replace_selection({sequence, 2});
        } else {
            view.editor->store->replace_selection({sequence + 1, 1});
        }
    }

    static bool navigation(View& view, WPARAM key) {
        auto& store = *view.editor->store.Get();
        const bool modifier = GetKeyState(VK_CONTROL) < 0;
        if (modifier && key != L'A' && key != L'Z') return false;
        if (key != VK_LEFT && key != VK_RIGHT && key != VK_HOME && key != VK_END &&
            key != VK_BACK && key != VK_DELETE && !(modifier && (key == L'A' || key == L'Z'))) return false;
        if (!can_manually_edit(view)) return true;
        auto selection = store.selection();
        if (modifier && key == L'Z') store.undo();
        else if (modifier && key == L'A') store.select({0, store.length()});
        else if (key == VK_BACK || key == VK_DELETE) {
            if (selection.anchor == selection.active) {
                selection.active = key == VK_BACK ? store.previous(selection.active) : store.next(selection.active);
                store.select(selection);
            }
            store.replace_selection({});
        } else {
            const bool shift = GetKeyState(VK_SHIFT) < 0;
            LONG next = selection.active;
            if (key == VK_HOME) next = 0;
            else if (key == VK_END) next = store.length();
            else if (key == VK_LEFT) next = shift || selection.start() == selection.end() ?
                                          store.previous(next) : selection.start();
            else next = shift || selection.start() == selection.end() ? store.next(next) : selection.end();
            store.select({shift ? selection.anchor : next, next});
        }
        return true;
    }

    static LRESULT CALLBACK field_proc(HWND window, UINT message, WPARAM wparam, LPARAM lparam) {
        auto* view = data<View>(window, message, lparam);
        if (!view) return DefWindowProcW(window, message, wparam, lparam);
        auto& app = *view->app;
        auto& store = *view->editor->store.Get();
        switch (message) {
        case WM_NCCREATE:
            view->window = window;
            store.attach(window);
            return TRUE;
        case WM_SETFOCUS:
            app.tsf_.value->SetFocus(view->editor->manager.Get());
            app.last_focused_view_ = view;
            if (app.binding_ && app.binding_->view != view) app.revoke("other_editor_focused");
            CreateCaret(window, nullptr, 2, 17);
            ShowCaret(window);
            InvalidateRect(window, nullptr, FALSE);
            return 0;
        case WM_KILLFOCUS:
            end_drag(*view);
            view->pending_high = 0;
            DestroyCaret();
            InvalidateRect(window, nullptr, FALSE);
            return 0;
        case WM_LBUTTONDOWN: {
            SetFocus(window);
            begin_drag(*view, GET_X_LPARAM(lparam), GetKeyState(VK_SHIFT) < 0);
            return 0;
        }
        case WM_MOUSEMOVE:
            if (!view->dragging) break;
            if (drag_allowed(*view, (wparam & MK_LBUTTON) != 0)) track_drag(*view, GET_X_LPARAM(lparam));
            else end_drag(*view);
            return 0;
        case WM_TIMER:
            if (wparam != drag_timer) break;
            if (!drag_allowed(*view, GetKeyState(VK_LBUTTON) < 0)) end_drag(*view);
            else if (view->drag_edge) extend_drag(store, view->drag_edge);
            return 0;
        case WM_LBUTTONUP:
            release_drag(*view, GET_X_LPARAM(lparam));
            return 0;
        case WM_CANCELMODE:
            end_drag(*view);
            return 0;
        case WM_CAPTURECHANGED:
            end_drag(*view, false);
            return 0;
        case WM_KEYDOWN:
            if (navigation(*view, wparam)) return 0;
            break;
        case WM_CHAR:
            character(*view, static_cast<WCHAR>(wparam));
            return 0;
        case WM_PAINT:
            paint(*view);
            return 0;
        case WM_APP_LAYOUT_FLUSH:
            store.dispatch_layout_flush();
            return 0;
        case WM_NCDESTROY:
            end_drag(*view);
            store.attach(nullptr);
            view->window = nullptr;
            SetWindowLongPtrW(window, GWLP_USERDATA, 0);
            break;
        }
        return DefWindowProcW(window, message, wparam, lparam);
    }

    void notify_layout() {
        a_.store->layout_changed();
        if (b_) b_->store->layout_changed();
    }

    void retry_layout_flushes() {
        a_.store->retry_layout_flush();
        if (b_) b_->store->retry_layout_flush();
    }

    static LRESULT CALLBACK main_proc(HWND window, UINT message, WPARAM wparam, LPARAM lparam) {
        auto* app = data<EditorWindow>(window, message, lparam);
        if (!app) return DefWindowProcW(window, message, wparam, lparam);
        switch (message) {
        case WM_CREATE:
            return app->main_controls(window) ? 0 : -1;
        case WM_GETMINMAXINFO:
            if (app->fixture_) break;
            {
                auto& limits = *reinterpret_cast<MINMAXINFO*>(lparam);
                const int dpi = static_cast<int>(GetDpiForWindow(window));
                limits.ptMinTrackSize.x = MulDiv(420, dpi ? dpi : 96, 96);
                limits.ptMaxTrackSize.y = limits.ptMinTrackSize.y = MulDiv(150, dpi ? dpi : 96, 96);
                return 0;
            }
        case WM_SIZE:
            if (!app->fixture_ && wparam != SIZE_MINIMIZED && app->a_view_.window) {
                const auto width = std::max(1, static_cast<int>(LOWORD(lparam)) - 40);
                MoveWindow(app->hint_, 20, 15, width, 22, TRUE);
                MoveWindow(app->a_view_.window, 20, 45, width, 40, TRUE);
                app->a_.store->resize_view();
            }
            return 0;
        case WM_WINDOWPOSCHANGED: {
            const auto result = DefWindowProcW(window, message, wparam, lparam);
            app->notify_layout();
            return result;
        }
        case WM_DPICHANGED: {
            const auto& suggested = *reinterpret_cast<const RECT*>(lparam);
            SetWindowPos(window, nullptr, suggested.left, suggested.top, suggested.right - suggested.left,
                         suggested.bottom - suggested.top, SWP_NOZORDER | SWP_NOACTIVATE);
            app->notify_layout();
            return 0;
        }
        case WM_ACTIVATE: {
            auto* last = app->last_focused_view_;
            const HWND focus = GetFocus();
            const bool child_focused = focus && (focus == app->a_view_.window || focus == app->b_view_.window);
            const auto action = child_focused ? EditorFocus::Child :
                ((!focus || focus == app->main_) && last && IsWindow(last->window) ? EditorFocus::Restore : EditorFocus::Other);
            const auto handled = activate_editor(wparam, GetForegroundWindow() == app->main_,
                action,
                [&] { app->revoke("click_activated"); }, [&] { SetFocus(last->window); });
            if (handled) return 0;
            break;
        }
        case WM_APP_IPC_WAKE:
            if (app->server_) app->receive_request();
            return 0;
        case WM_APP_IPC_STOPPED:
            return 0;
        case WM_TIMER:
            if (wparam == 1 && app->delayed_) {
                KillTimer(window, 1);
                auto op = std::exchange(app->delayed_, {});
                app->queue_edit(op);
            }
            return 0;
        case WM_CLOSE:
            if (!app->fixture_) RemovePropW(window, editor_pairing::ready_property);
            if (!app->closed_) {
                app->closed_ = true;
                app->revoke("closing");
                ShowWindow(window, SW_HIDE);
                if (app->server_) app->server_->stop();
            }
            return 0;
        }
        return DefWindowProcW(window, message, wparam, lparam);
    }
};
