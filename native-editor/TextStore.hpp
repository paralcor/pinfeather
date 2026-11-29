#pragma once

#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#include <msctf.h>
#include <textstor.h>
#include <olectl.h>
#include <wrl.h>

#include <algorithm>
#include <cstdint>
#include <new>
#include <optional>
#include <string>
#include <string_view>
#include <utility>
#include <vector>

using Microsoft::WRL::ComPtr;
inline constexpr UINT WM_APP_LAYOUT_FLUSH = WM_APP + 3;

struct Selection {
    LONG anchor{};
    LONG active{};
    LONG start() const { return std::min(anchor, active); }
    LONG end() const { return std::max(anchor, active); }
};

struct ApplicationWriteResult {
    HRESULT status;
    bool callbacks_valid = true;
};

class TextStore final : public Microsoft::WRL::RuntimeClass<
    Microsoft::WRL::RuntimeClassFlags<Microsoft::WRL::ClassicCom>,
    ITextStoreACP, ITfContextOwnerCompositionSink> {
public:
    static constexpr LONG limit = 512;
    static constexpr int left = 10, top = 9;
    static constexpr TsViewCookie view = 1;

    HRESULT RuntimeClassInitialize(std::wstring initial_text) {
        if (initial_text.size() > limit || !valid_text(initial_text)) return E_INVALIDARG;
        text_ = std::move(initial_text);
        selection_ = {length(), length()};
        undo_.reserve(max_undo);
        return S_OK;
    }

    const std::wstring& text() const { return text_; }
    LONG length() const { return static_cast<LONG>(text_.size()); }
    Selection selection() const { return selection_; }
    uint64_t version() const { return version_; }
    bool writable_lock() const { return lock_ == TS_LF_READWRITE; }
    bool has_sink() const { return sink_ != nullptr; }
    bool can_replace_selection(std::wstring_view payload) const {
        return !payload.empty() && range(selection_.start(), selection_.end()) &&
               fits(selection_.start(), selection_.end(), payload);
    }

    ApplicationWriteResult replace_from_edit_session(ITfRange& range, TfEditCookie cookie, std::wstring_view payload) {
        if (!writable_lock() || application_write_ || composition_before_) return {TS_E_NOLOCK};
        return application_write([&] {
            return range.SetText(cookie, 0, payload.data(), static_cast<LONG>(payload.size()));
        });
    }

    void attach(HWND window) {
        window_ = window;
        layout_posted_ = false;
    }
    void resize_view() {
        const int before = scroll_x_;
        update_viewport();
        if (window_ && scroll_x_ != before) InvalidateRect(window_, nullptr, FALSE);
        layout_changed();
    }
    void layout_changed() {
        layout_dirty_ = true;
        flush_layout();
    }
    void dispatch_layout_flush() {
        layout_posted_ = false;
        flush_layout();
    }
    bool has_pending_layout_flush() const {
        return layout_dirty_ && !layout_posted_ && !lock_ && !notifying_ && window_ && IsWindow(window_);
    }
    void retry_layout_flush() {
        if (has_pending_layout_flush()) flush_layout();
    }

    void select(Selection selection) {
        if (lock_ || notifying_ || !boundary(selection.anchor) || !boundary(selection.active)) return;
        if (set_selection(selection)) notify(nullptr, true);
    }

    HRESULT replace_selection(std::wstring_view text) {
        if (lock_ || notifying_) return TS_E_NOLOCK;
        TS_TEXTCHANGE change{};
        const HRESULT result = replace(selection_.start(), selection_.end(), text, &change);
        if (result == S_OK) notify(&change, true);
        else flush_layout();
        return result;
    }

    bool undo() {
        if (lock_ || notifying_ || undo_.empty() || composition_before_) return false;
        TS_TEXTCHANGE change{0, length(), static_cast<LONG>(undo_.back().text.size())};
        text_.swap(undo_.back().text);
        selection_ = undo_.back().selection;
        undo_.pop_back();
        ++version_;
        update_viewport();
        notify(&change, true);
        return true;
    }

    LONG previous(LONG position) const {
        if (position == 0) return 0;
        return boundary(position - 1) ? position - 1 : position - 2;
    }

    LONG next(LONG position) const {
        if (position == length()) return position;
        return boundary(position + 1) ? position + 1 : position + 2;
    }

    int x_at(HDC dc, LONG offset) const {
        return left + content_x(dc, offset) - scroll_x_;
    }

    LONG offset_at(HDC dc, int x) const {
        LONG start = 0;
        int start_x = x_at(dc, 0);
        while (start < length()) {
            LONG end = next(start);
            int end_x = x_at(dc, end);
            if (x <= start_x + (end_x - start_x) / 2) break;
            start = end;
            start_x = end_x;
        }
        return start;
    }

    STDMETHODIMP AdviseSink(REFIID iid, IUnknown* unknown, DWORD mask) override {
        if (iid != __uuidof(ITextStoreACPSink) || !unknown) return E_INVALIDARG;
        ComPtr<ITextStoreACPSink> candidate;
        HRESULT result = unknown->QueryInterface(IID_PPV_ARGS(candidate.GetAddressOf()));
        if (FAILED(result)) return result;
        if (sink_ && sink_.Get() != candidate.Get()) return CONNECT_E_ADVISELIMIT;
        sink_ = std::move(candidate);
        mask_ = mask;
        return S_OK;
    }

    STDMETHODIMP UnadviseSink(IUnknown* unknown) override {
        if (!unknown || !sink_) return CONNECT_E_NOCONNECTION;
        ComPtr<ITextStoreACPSink> candidate;
        if (FAILED(unknown->QueryInterface(IID_PPV_ARGS(candidate.GetAddressOf()))) ||
            sink_.Get() != candidate.Get()) return CONNECT_E_NOCONNECTION;
        pending_upgrade_ = false;
        layout_dirty_ = false;
        mask_ = 0;
        sink_.Reset();
        return S_OK;
    }

    STDMETHODIMP RequestLock(DWORD flags, HRESULT* result) override {
        if (!result) return E_INVALIDARG;
        if (!sink_) return E_UNEXPECTED;
        const DWORD access = flags & ~TS_LF_SYNC;
        if (access != TS_LF_READ && access != TS_LF_READWRITE) return E_INVALIDARG;
        if (lock_) {
            if (flags & TS_LF_SYNC) {
                *result = TS_E_SYNCHRONOUS;
            } else if (lock_ == TS_LF_READ && access == TS_LF_READWRITE && !pending_upgrade_) {
                pending_upgrade_ = true;
                *result = TS_S_ASYNC;
            } else {
                *result = E_UNEXPECTED;
            }
            return S_OK;
        }
        auto sink = sink_;
        lock_ = access;
        *result = sink->OnLockGranted(access);
        lock_ = 0;
        if (std::exchange(pending_upgrade_, false) && sink_.Get() == sink.Get()) {
            lock_ = TS_LF_READWRITE;
            sink->OnLockGranted(TS_LF_READWRITE);
            lock_ = 0;
        }
        if (window_) InvalidateRect(window_, nullptr, FALSE);
        flush_layout();
        return S_OK;
    }

    STDMETHODIMP GetStatus(TS_STATUS* status) override {
        if (!status) return E_INVALIDARG;
        *status = {0, TS_SS_NOHIDDENTEXT};
        return S_OK;
    }

    STDMETHODIMP QueryInsert(LONG start, LONG end, ULONG count, LONG* first, LONG* last) override {
        if (!first || !last) return E_INVALIDARG;
        if (!range(start, end)) return TS_E_INVALIDPOS;
        if (count > static_cast<ULONG>(limit - length() + end - start)) return TS_E_FORMAT;
        *first = start;
        *last = end;
        return S_OK;
    }

    STDMETHODIMP GetSelection(ULONG index, ULONG count, TS_SELECTION_ACP* result, ULONG* fetched) override {
        if (!lock_) return TS_E_NOLOCK;
        if (!result || !fetched || count == 0) return E_INVALIDARG;
        *fetched = 0;
        if (index != TS_DEFAULT_SELECTION && index != 0) return TS_E_NOSELECTION;
        *result = {selection_.start(), selection_.end(),
                   {selection_.active < selection_.anchor ? TS_AE_START : TS_AE_END, FALSE}};
        *fetched = 1;
        return S_OK;
    }

    STDMETHODIMP SetSelection(ULONG count, const TS_SELECTION_ACP* selection) override {
        if (!writable_lock()) return TS_E_NOLOCK;
        if (count != 1 || !selection) return E_INVALIDARG;
        if (!range(selection->acpStart, selection->acpEnd)) return TS_E_INVALIDPOS;
        if (selection->style.ase == TS_AE_START) {
            set_selection({selection->acpEnd, selection->acpStart});
        } else {
            set_selection({selection->acpStart, selection->acpEnd});
        }
        return S_OK;
    }

    STDMETHODIMP GetText(LONG start, LONG end, WCHAR* text, ULONG capacity, ULONG* read,
                         TS_RUNINFO* runs, ULONG run_capacity, ULONG* run_count, LONG* next) override {
        if (!lock_) return TS_E_NOLOCK;
        if (!read || !run_count || !next || (capacity && !text) || (run_capacity && !runs)) return E_INVALIDARG;
        if (end == -1) end = length();
        if (start < 0 || end < start || end > length()) return TS_E_INVALIDPOS;
        const ULONG available = static_cast<ULONG>(end - start);
        *read = std::min(capacity, available);
        *run_count = 0;
        if (*read) std::copy_n(text_.data() + start, *read, text);
        const ULONG reported = capacity ? *read : (run_capacity ? available : 0);
        if (run_capacity && reported) {
            runs[0] = {reported, TS_RT_PLAIN};
            *run_count = 1;
        }
        *next = start + static_cast<LONG>(reported);
        return S_OK;
    }

    STDMETHODIMP SetText(DWORD, LONG start, LONG end, const WCHAR* text,
                         ULONG count, TS_TEXTCHANGE* change) override {
        if (!writable_lock()) return TS_E_NOLOCK;
        if ((!text && count) || !change) return E_INVALIDARG;
        const HRESULT result = replace(start, end, std::wstring_view(text ? text : L"", count), change);
        return result == S_FALSE ? S_OK : result;
    }

    STDMETHODIMP InsertTextAtSelection(DWORD flags, const WCHAR* text, ULONG count,
                                       LONG* start, LONG* end, TS_TEXTCHANGE* change) override {
        if (!lock_ || (!(flags & TS_IAS_QUERYONLY) && !writable_lock())) return TS_E_NOLOCK;
        if ((!text && count) || (!(flags & TS_IAS_NOQUERY) && (!start || !end))) return E_INVALIDARG;
        const LONG first = selection_.start(), last = selection_.end();
        const auto replacement = std::wstring_view(text ? text : L"", count);
        if (!fits(first, last, replacement)) return TS_E_FORMAT;
        if (!(flags & TS_IAS_NOQUERY)) {
            *start = first;
            *end = first + static_cast<LONG>(count);
        }
        if (flags & TS_IAS_QUERYONLY) return S_OK;
        if (!change) return E_INVALIDARG;
        return SetText(0, first, last, text, count, change);
    }

    STDMETHODIMP GetFormattedText(LONG, LONG, IDataObject** object) override {
        if (!object) return E_INVALIDARG;
        *object = nullptr;
        return E_NOTIMPL;
    }
    STDMETHODIMP GetEmbedded(LONG, REFGUID, REFIID, IUnknown** object) override {
        if (!object) return E_INVALIDARG;
        *object = nullptr;
        return TS_E_NOOBJECT;
    }
    STDMETHODIMP QueryInsertEmbedded(const GUID*, const FORMATETC*, BOOL* insertable) override {
        if (!insertable) return E_INVALIDARG;
        *insertable = FALSE;
        return S_OK;
    }
    STDMETHODIMP InsertEmbedded(DWORD, LONG, LONG, IDataObject*, TS_TEXTCHANGE*) override { return E_NOTIMPL; }
    STDMETHODIMP InsertEmbeddedAtSelection(DWORD, IDataObject*, LONG*, LONG*, TS_TEXTCHANGE*) override { return E_NOTIMPL; }
    STDMETHODIMP RequestSupportedAttrs(DWORD, ULONG, const TS_ATTRID*) override { return S_OK; }
    STDMETHODIMP RequestAttrsAtPosition(LONG, ULONG, const TS_ATTRID*, DWORD) override { return S_OK; }
    STDMETHODIMP RequestAttrsTransitioningAtPosition(LONG, ULONG, const TS_ATTRID*, DWORD) override { return S_OK; }
    STDMETHODIMP FindNextAttrTransition(LONG, LONG halt, ULONG, const TS_ATTRID*, DWORD,
                                       LONG* next, BOOL* found, LONG* offset) override {
        if (!next || !found || !offset) return E_INVALIDARG;
        *next = halt;
        *found = FALSE;
        *offset = 0;
        return S_OK;
    }
    STDMETHODIMP RetrieveRequestedAttrs(ULONG, TS_ATTRVAL*, ULONG* fetched) override {
        if (!fetched) return E_INVALIDARG;
        *fetched = 0;
        return S_OK;
    }
    STDMETHODIMP GetEndACP(LONG* end) override {
        if (!lock_) return TS_E_NOLOCK;
        if (!end) return E_INVALIDARG;
        *end = length();
        return S_OK;
    }
    STDMETHODIMP GetActiveView(TsViewCookie* cookie) override {
        if (!cookie) return E_INVALIDARG;
        *cookie = view;
        return S_OK;
    }
    STDMETHODIMP GetWnd(TsViewCookie cookie, HWND* window) override {
        if (cookie != view || !window) return E_INVALIDARG;
        *window = window_;
        return S_OK;
    }
    STDMETHODIMP GetScreenExt(TsViewCookie cookie, RECT* rect) override {
        if (cookie != view || !rect) return E_INVALIDARG;
        if (!window_ || !GetClientRect(window_, rect)) return TS_E_NOLAYOUT;
        MapWindowPoints(window_, nullptr, reinterpret_cast<POINT*>(rect), 2);
        return S_OK;
    }
    STDMETHODIMP GetACPFromPoint(TsViewCookie cookie, const POINT* point, DWORD flags, LONG* result) override {
        if (cookie != view || !point || !result) return E_INVALIDARG;
        if (!lock_) return TS_E_NOLOCK;
        if (!window_) return TS_E_NOLAYOUT;
        POINT client = *point;
        ScreenToClient(window_, &client);
        RECT rect{};
        GetClientRect(window_, &rect);
        if (!(flags & GXFPF_NEAREST) && !PtInRect(&rect, client)) return TS_E_INVALIDPOINT;
        HDC dc = GetDC(window_);
        if (!dc) return TS_E_NOLAYOUT;
        SelectObject(dc, GetStockObject(DEFAULT_GUI_FONT));
        *result = offset_at(dc, client.x);
        ReleaseDC(window_, dc);
        return S_OK;
    }
    STDMETHODIMP GetTextExt(TsViewCookie cookie, LONG start, LONG end, RECT* rect, BOOL* clipped) override {
        if (cookie != view || !rect || !clipped) return E_INVALIDARG;
        if (!lock_) return TS_E_NOLOCK;
        if (!range(start, end)) return TS_E_INVALIDPOS;
        if (!window_) return TS_E_NOLAYOUT;
        *rect = {};
        *clipped = FALSE;
        if (!IsWindowVisible(window_) || IsIconic(GetAncestor(window_, GA_ROOT))) return S_OK;
        HDC dc = GetDC(window_);
        if (!dc) return TS_E_NOLAYOUT;
        SelectObject(dc, GetStockObject(DEFAULT_GUI_FONT));
        TEXTMETRICW metrics{};
        GetTextMetricsW(dc, &metrics);
        RECT layout{x_at(dc, start), top, std::max(x_at(dc, start) + 1, x_at(dc, end)), top + metrics.tmHeight};
        ReleaseDC(window_, dc);
        RECT visible{};
        GetClientRect(window_, &visible);
        *rect = clip_layout(layout, visible);
        *clipped = !EqualRect(rect, &layout);
        if (!IsRectEmpty(rect)) MapWindowPoints(window_, nullptr, reinterpret_cast<POINT*>(rect), 2);
        return S_OK;
    }

    static RECT clip_layout(RECT layout, const RECT& visible) {
        if (visible.right > visible.left) {
            if (layout.right <= visible.left) {
                layout.left = visible.left;
                layout.right = visible.left + 1;
            } else if (layout.left >= visible.right) {
                layout.right = visible.right;
                layout.left = visible.right - 1;
            }
        }
        RECT clipped{};
        IntersectRect(&clipped, &layout, &visible);
        return clipped;
    }

    STDMETHODIMP OnStartComposition(ITfCompositionView* composition, BOOL* allowed) override {
        if (allowed) *allowed = FALSE;
        if (application_write_) {
            auto& write = *application_write_;
            if (!allowed || !composition || write.phase != CompositionPhase::None || write.invalid) {
                write.invalid = true;
                return allowed ? S_OK : E_INVALIDARG;
            }
            if (FAILED(composition->QueryInterface(IID_IUnknown,
                    reinterpret_cast<void**>(write.identity.GetAddressOf()))) || !write.identity) {
                write.invalid = true;
                return S_OK;
            }
            write.phase = CompositionPhase::Started;
            *allowed = TRUE;
            return S_OK;
        }
        if (!allowed) return E_INVALIDARG;
        if (composition_before_) return S_OK;
        try {
            composition_before_.emplace(Snapshot{text_, selection_});
        } catch (const std::bad_alloc&) {
            return E_OUTOFMEMORY;
        }
        ++version_;
        *allowed = TRUE;
        return S_OK;
    }
    STDMETHODIMP OnUpdateComposition(ITfCompositionView* composition, ITfRange*) override {
        if (application_write_) { matches_application_composition(composition); return S_OK; }
        ++version_;
        return S_OK;
    }
    STDMETHODIMP OnEndComposition(ITfCompositionView* composition) override {
        if (application_write_) {
            if (matches_application_composition(composition)) application_write_->phase = CompositionPhase::Ended;
            return S_OK;
        }
        if (composition_before_ && composition_before_->text != text_) {
            remember(std::move(*composition_before_));
        }
        composition_before_.reset();
        ++version_;
        return S_OK;
    }

private:
    enum class CompositionPhase { None, Started, Ended };
    struct ApplicationWrite {
        CompositionPhase phase = CompositionPhase::None;
        ComPtr<IUnknown> identity;
        bool invalid = false;
    };

    friend int self_test();
    template<class SetText>
    ApplicationWriteResult application_write(SetText set_text) {
        struct Scope {
            std::optional<ApplicationWrite>& write;
            ~Scope() { write.reset(); }
        } scope{application_write_};
        auto& write = application_write_.emplace();
        const HRESULT status = set_text();
        return {status, !write.invalid && write.phase != CompositionPhase::Started};
    }

    bool matches_application_composition(ITfCompositionView* composition) {
        auto& write = *application_write_;
        ComPtr<IUnknown> identity;
        const bool matches = write.phase == CompositionPhase::Started && composition &&
            SUCCEEDED(composition->QueryInterface(IID_IUnknown, reinterpret_cast<void**>(identity.GetAddressOf()))) &&
            identity.Get() == write.identity.Get();
        if (!matches) write.invalid = true;
        return matches;
    }

    struct Snapshot { std::wstring text; Selection selection; };
    static constexpr size_t max_undo = 40;
    std::wstring text_;
    Selection selection_;
    uint64_t version_ = 1;
    std::vector<Snapshot> undo_;
    std::optional<Snapshot> composition_before_;
    ComPtr<ITextStoreACPSink> sink_;
    DWORD mask_ = 0, lock_ = 0;
    bool pending_upgrade_ = false, notifying_ = false, layout_dirty_ = false, layout_posted_ = false;
    std::optional<ApplicationWrite> application_write_;
    HWND window_ = nullptr;
    int scroll_x_ = 0;

    int content_x(HDC dc, LONG offset) const {
        SIZE size{};
        GetTextExtentPoint32W(dc, text_.data(), offset, &size);
        return size.cx;
    }

    void update_viewport() {
        if (!window_) return;
        RECT client{};
        if (!GetClientRect(window_, &client)) return;
        HDC dc = GetDC(window_);
        if (!dc) return;
        SelectObject(dc, GetStockObject(DEFAULT_GUI_FONT));
        constexpr int caret_width = 2;
        const int content_w = content_x(dc, length()) + caret_width;
        const int view_w = std::max(caret_width, static_cast<int>(client.right) - 2 * left);
        const int active = content_x(dc, selection_.active);
        ReleaseDC(window_, dc);
        const int before = scroll_x_;
        scroll_x_ = std::clamp(scroll_x_, active + caret_width - view_w, active);
        scroll_x_ = std::clamp(scroll_x_, 0, std::max(0, content_w - view_w));
        if (scroll_x_ != before) layout_dirty_ = true;
    }

    friend void product_editing_self_test();
    void flush_layout(decltype(&PostMessageW) post = PostMessageW) {
        if (lock_ || notifying_) return;
        // A callback may request a lock and dirty layout again. Deliver one
        // follow-up after the callback without recursing into the TSF sink.
        for (int call = 0; layout_dirty_ && call < 2; ++call) {
            layout_dirty_ = false;
            if (!sink_ || !(mask_ & TS_AS_LAYOUT_CHANGE)) return;
            notifying_ = true;
            auto sink = sink_;
            sink->OnLayoutChange(TS_LC_CHANGE, view);
            notifying_ = false;
        }
        if (layout_dirty_ && window_ && !layout_posted_) {
            layout_posted_ = post(window_, WM_APP_LAYOUT_FLUSH, 0, 0) != FALSE;
        }
    }

    static bool high(wchar_t ch) { return ch >= 0xD800 && ch <= 0xDBFF; }
    static bool low(wchar_t ch) { return ch >= 0xDC00 && ch <= 0xDFFF; }
    static bool valid_text(std::wstring_view text) {
        for (size_t i = 0; i < text.size(); ++i) {
            const wchar_t ch = text[i];
            if (ch < L' ' || low(ch)) return false;
            if (high(ch) && (++i == text.size() || !low(text[i]))) return false;
        }
        return true;
    }
    bool boundary(LONG position) const {
        return position >= 0 && position <= length() &&
               (position == length() || !low(text_[position]));
    }
    bool range(LONG start, LONG end) const {
        return start <= end && boundary(start) && boundary(end);
    }
    bool fits(LONG start, LONG end, std::wstring_view text) const {
        return text.size() <= static_cast<size_t>(limit - length() + end - start) && valid_text(text);
    }
    bool set_selection(Selection position) {
        if (selection_.anchor == position.anchor && selection_.active == position.active) return false;
        selection_ = position;
        ++version_;
        update_viewport();
        return true;
    }
    void remember(Snapshot snapshot) {
        if (undo_.size() == max_undo) undo_.erase(undo_.begin());
        undo_.push_back(std::move(snapshot));
    }
    HRESULT replace(LONG start, LONG end, std::wstring_view text, TS_TEXTCHANGE* change) {
        if (!range(start, end)) return TS_E_INVALIDPOS;
        if (!fits(start, end, text)) return TS_E_FORMAT;
        const LONG after = start + static_cast<LONG>(text.size());
        *change = {start, end, after};
        if (std::wstring_view(text_).substr(start, end - start) == text) {
            set_selection({after, after});
            return S_FALSE;
        }
        try {
            auto next_value = text_;
            next_value.replace(start, end - start, text);
            if (!composition_before_) remember({text_, selection_});
            text_.swap(next_value);
            selection_ = {after, after};
            ++version_;
            update_viewport();
            return S_OK;
        } catch (const std::bad_alloc&) {
            return E_OUTOFMEMORY;
        }
    }
    void notify(const TS_TEXTCHANGE* text, bool selection) {
        notifying_ = true;
        auto sink = sink_;
        if (sink && text && (mask_ & TS_AS_TEXT_CHANGE)) sink->OnTextChange(0, text);
        if (sink && selection && (mask_ & TS_AS_SEL_CHANGE)) sink->OnSelectionChange();
        notifying_ = false;
        if (window_) InvalidateRect(window_, nullptr, FALSE);
        flush_layout();
    }
};
