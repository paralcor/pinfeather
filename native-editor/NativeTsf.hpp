#pragma once

#include "TextStore.hpp"

#include <cstdio>
#include <functional>
#include <stdexcept>

inline void check(HRESULT actual, const char* operation, HRESULT expected = S_OK) {
    if (actual == expected) return;
    char message[160]{};
    std::snprintf(message, sizeof(message), "%s returned 0x%08lX, expected 0x%08lX",
                  operation, static_cast<unsigned long>(actual), static_cast<unsigned long>(expected));
    throw std::runtime_error(message);
}

inline void require(bool condition, const char* message) {
    if (!condition) throw std::runtime_error(message);
}

struct Apartment {
    Apartment() { check(CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED), "CoInitializeEx"); }
    ~Apartment() { CoUninitialize(); }
};

struct ThreadManager {
    ComPtr<ITfThreadMgr> value;
    ComPtr<ITfKeystrokeMgr> keys;
    TfClientId client{};

    ThreadManager() {
        constexpr CLSID class_id{
            0x529A9E6B, 0x6587, 0x4F23, {0xAB, 0x9E, 0x9C, 0x7D, 0x68, 0x3E, 0x3C, 0x50},
        };
        check(CoCreateInstance(class_id, nullptr, CLSCTX_INPROC_SERVER,
                               IID_PPV_ARGS(value.GetAddressOf())), "CoCreateInstance");
        check(value.As(&keys), "ITfKeystrokeMgr");
        check(value->Activate(&client), "TSF Activate");
    }
    ~ThreadManager() { value->Deactivate(); }
};

class EditSession final : public Microsoft::WRL::RuntimeClass<
    Microsoft::WRL::RuntimeClassFlags<Microsoft::WRL::ClassicCom>, ITfEditSession> {
public:
    HRESULT RuntimeClassInitialize(std::function<HRESULT(TfEditCookie)> action) {
        action_ = std::move(action);
        return S_OK;
    }
    STDMETHODIMP DoEditSession(TfEditCookie cookie) override {
        try {
            return action_(cookie);
        } catch (const std::exception& error) {
            std::fprintf(stderr, "%s\n", error.what());
            return E_FAIL;
        }
    }
private:
    std::function<HRESULT(TfEditCookie)> action_;
};

struct Binding {
    ComPtr<ITfContext> context;
    uint64_t version = 0;
};

class Editor {
public:
    Editor(const ThreadManager& tsf, std::wstring text) : tsf_(tsf) {
        check(Microsoft::WRL::MakeAndInitialize<TextStore>(&store, std::move(text)), "Text store");
        check(tsf_.value->CreateDocumentMgr(manager.GetAddressOf()), "CreateDocumentMgr");
        TfEditCookie owner_cookie{};
        check(manager->CreateContext(tsf_.client, 0, static_cast<ITextStoreACP*>(store.Get()),
                                     context.GetAddressOf(), &owner_cookie), "CreateContext");
        check(context.As(&compositions), "ITfContextComposition");
        check(manager->Push(context.Get()), "Push");
        if (!store->has_sink()) {
            manager->Pop(TF_POPF_ALL);
            throw std::runtime_error("TSF did not subscribe to the application text store");
        }
    }

    Editor(const Editor&) = delete;
    Editor& operator=(const Editor&) = delete;
    ~Editor() { manager->Pop(TF_POPF_ALL); }

    HRESULT request(DWORD flags, std::function<HRESULT(TfEditCookie)> action) const {
        ComPtr<EditSession> session;
        HRESULT result = Microsoft::WRL::MakeAndInitialize<EditSession>(&session, std::move(action));
        if (result != S_OK) return result;
        HRESULT session_result = E_UNEXPECTED;
        result = context->RequestEditSession(tsf_.client, session.Get(), flags, &session_result);
        return result == S_OK ? session_result : result;
    }

    HRESULT idle() const {
        ComPtr<IEnumITfCompositionView> entries;
        HRESULT result = compositions->EnumCompositions(entries.GetAddressOf());
        if (result != S_OK || !entries) return FAILED(result) ? result : E_UNEXPECTED;
        ComPtr<ITfCompositionView> entry;
        ULONG fetched = 0;
        result = entries->Next(1, entry.GetAddressOf(), &fetched);
        if (result == S_FALSE && fetched == 0 && !entry) return S_OK;
        if (result == S_OK && fetched == 1 && entry) return S_FALSE;
        return FAILED(result) ? result : E_UNEXPECTED;
    }

    Binding capture() const { return {context, store->version()}; }

    bool matches(const Binding& binding) const {
        return binding.context.Get() == context.Get() && binding.version == store->version();
    }

    // Called only inside the editor's edit-session callback.
    HRESULT eligible(const Binding& binding) const {
        if (!matches(binding)) return S_FALSE;
        return idle();
    }

    HRESULT replace_locked(const Binding& binding, TfEditCookie cookie, std::wstring_view payload) {
        ComPtr<ITfRange> range;
        const HRESULT result = prepare_replace(binding, cookie, payload, range);
        if (result != S_OK) return result;
        const auto write = store->replace_from_edit_session(*range.Get(), cookie, payload);
        return write.callbacks_valid ? write.status : E_UNEXPECTED;
    }

    HRESULT prepare_replace(const Binding& binding, TfEditCookie cookie, std::wstring_view payload, ComPtr<ITfRange>& range) {
        if (!store->writable_lock()) return TS_E_NOLOCK;
        HRESULT result = eligible(binding);
        if (result != S_OK || !store->can_replace_selection(payload))
            return result == S_OK ? S_FALSE : result;
        const Selection selection = store->selection();
        if (std::wstring_view(store->text()).substr(selection.start(), selection.end() - selection.start()) == payload)
            return S_FALSE;
        TF_SELECTION tsf_selection{};
        ULONG obtained = 0;
        result = context->GetSelection(cookie, TF_DEFAULT_SELECTION, 1, &tsf_selection, &obtained);
        range.Attach(tsf_selection.range);
        if (result != S_OK) return result;
        if (obtained != 1 || !range) return E_UNEXPECTED;
        ComPtr<ITfRangeACP> acp;
        result = range.As(&acp);
        if (result != S_OK) return result;
        LONG start = 0, count = 0;
        result = acp->GetExtent(&start, &count);
        if (result != S_OK) return result;
        if (start != selection.start() || count != selection.end() - selection.start()) return S_FALSE;
        return S_OK;
    }

    ComPtr<TextStore> store;
    ComPtr<ITfDocumentMgr> manager;
    ComPtr<ITfContext> context;
    ComPtr<ITfContextComposition> compositions;

private:
    const ThreadManager& tsf_;
};
