#pragma once
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#include <msctf.h>
#include <cstdint>

namespace pf_tsf {
enum class Candidate : std::uint32_t { Unknown, Composing, NoComposition };
enum class Phase : std::uint32_t { Constructed, Starting, Observing, Stopping, Stopped, RetainedBlocked };
struct Stack {
    std::uint64_t document, contexts[2], base, top;
    std::uint32_t count, valid;
};
struct Item {
    std::uint64_t identity;
    std::int32_t hresult;
    std::uint32_t fetched, object_present, reserved;
};
struct Snapshot {
    std::uint64_t version_before, version_after;
    Stack before, after;
    Item reads[2];
    std::uint32_t read_count, subscriptions_ready, candidate, reserved;
};
static_assert(sizeof(Stack)==48 && sizeof(Item)==24 && sizeof(Snapshot)==176);
using GetThreadMgr = HRESULT (WINAPI *)(ITfThreadMgr**);

// Implementations own their aligned storage/view and never wait or call COM here.
class Revocation {
public:
    virtual void retain() noexcept=0;
    virtual void release() noexcept=0;
    virtual std::uint64_t version() const noexcept=0;
    virtual std::uint64_t context() const noexcept=0;
    virtual void dirty(bool structure) noexcept=0;
    virtual void notify() noexcept=0;
    virtual void stop() noexcept=0;
#ifdef PF_TEST_FIXTURES
    virtual void test_version(std::uint64_t value) noexcept=0;
#endif
protected:
    virtual ~Revocation()=default;
};

// Except reference counting and version(), calls belong to the creating actor thread.
// The caller retains the function's module until all resources retire.
// Metadata candidates do not establish logical target identity or grant paste permission.
class Reader {
public:
    static Reader* create(GetThreadMgr getter,Revocation* shared=nullptr) noexcept;
    virtual ULONG add_ref() noexcept = 0;
    virtual ULONG release() noexcept = 0;
    virtual bool start() noexcept = 0;
    virtual Snapshot read() noexcept = 0;
    virtual bool stop() noexcept = 0;
    virtual Phase phase() const noexcept = 0;
    virtual std::uint64_t version() const noexcept = 0;
    virtual std::uint64_t context() const noexcept = 0;
#ifdef PF_TEST_FIXTURES
    virtual void test_version(std::uint64_t value) noexcept = 0;
#endif
protected:
    virtual ~Reader() = default;
};

#ifdef PF_TEST_FIXTURES
struct TestReport {
    Snapshot sample;
    std::uint32_t checks_failed, started, stopped, forbidden;
    std::uint32_t active_subscriptions, extra_refs, getter_calls, callbacks;
};
static_assert(sizeof(TestReport)==208);
#endif
}
