// Game-thread identity, callout depth, the bounded task queue and Release().
#include "sco/runtime.h"
#include "internal.h"
#include "managed_service_gate.h"
#include "owned_publication.h"
#include "../retained_static.h"
#include <algorithm>
#include <atomic>
#include <iterator>
#include <list>
#include <mutex>
#include <new>
#include <thread>
#include <vector>

namespace sco {

const char* ResultName(Result r) {
    switch (r) {
    case Result::Ok:          return "OK";
    case Result::Unavailable: return "UNAVAILABLE";
    case Result::NotFound:    return "NOT_FOUND";
    case Result::BadArg:      return "BAD_ARG";
    case Result::Crashed:     return "CRASHED";
    case Result::WrongThread: return "WRONG_THREAD";
    case Result::TooMany:     return "TOO_MANY";
    case Result::Failed:      return "FAILED";
    }
    return "?";
}

static std::atomic<std::thread::id> g_gameThread{};   // default id = no thread

void SetGameThread() {
    detail::RuntimeLease admission;
    if (!admission || admission.owned()) return;
    g_gameThread.store(std::this_thread::get_id());
}
void detail::SetGameThreadOwned(const StartupPublish* cap) {
    if (!cap) { SetGameThread(); return; }
    if (cap->valid()) g_gameThread.store(std::this_thread::get_id());
}

bool OnGameThread() {
    // Only a scalar identity observation, but it still participates in the
    // virgin-runtime census before an owner binds.
    detail::RuntimeLease admission;
    if (!admission.ingress_admitted()) return false;
    const std::thread::id id = g_gameThread.load();
    return id != std::thread::id() && id == std::this_thread::get_id();
}

namespace detail {
static int g_callDepth = 0;   // touched by the game thread only
bool InCallout() { return g_callDepth > 0; }
CallScope::CallScope() { ++g_callDepth; }
CallScope::~CallScope() { --g_callDepth; }
}  // namespace detail

static std::atomic<CalloutGuard> g_calloutGuard{ nullptr };

void SetCalloutGuard(CalloutGuard guard) {
    detail::RuntimeLease admission;
    if (!admission || admission.owned()) return;
    g_calloutGuard.store(guard);
}
void detail::SetCalloutGuardOwned(const StartupPublish* cap, CalloutGuard guard) {
    if (!cap) { SetCalloutGuard(guard); return; }
    if (cap->valid()) g_calloutGuard.store(guard);
}

static bool CalloutAdmitted(const void* owner, const char* where, TaskFn thunk, void* ctx) {
    detail::CallScope scope;
    if (detail::Released(owner)) return false;
    const CalloutGuard guard = owner ? g_calloutGuard.load() : nullptr;
    if (guard) return guard(owner, where, thunk, ctx);
    thunk(ctx);
    return true;
}
bool detail::Callout(const void* owner, const char* where, TaskFn thunk, void* ctx) {
    detail::RuntimeLease admission;
    if (!admission || admission.startup() || detail::RuntimeStopping()) return false;
    return CalloutAdmitted(owner, where, thunk, ctx);
}

// Owners that Release() or fault quarantine has started on; grows for the process lifetime.
// Lock order is module lock -> g_ownerLock; marking takes g_ownerLock alone.
enum class OwnerPhase { Releasing, Hooks, Complete, Quarantined, QuarantinedDuringRelease };
struct OwnerRecord { const void* owner; OwnerPhase phase; };
// Held (retained_static.h), like the task queue and the release-hook lock below: under the
// process-retained composition the runtime's threads and plugin threads can still use them while
// the process runs static destructors, so their storage is never destroyed there; otherwise it is
// destroyed at exit as plain statics are. Each holder type is local to this file.
namespace { struct OwnerRegistry { std::mutex lock; std::vector<OwnerRecord> released; }; }
static OwnerRegistry&            g_owners = sco::detail::Held<OwnerRegistry, __LINE__>();
static std::mutex&               g_ownerLock = g_owners.lock;
static std::vector<OwnerRecord>& g_released = g_owners.released;

static auto FindOwner(const void* owner) {
    return std::find_if(g_released.begin(), g_released.end(),
                        [owner](const OwnerRecord& record) { return record.owner == owner; });
}
bool detail::Released(const void* owner) {
    if (!owner) return false;
    std::lock_guard<std::mutex> hold(g_ownerLock);
    return FindOwner(owner) != g_released.end();
}
bool detail::OwnerReleaseWasStarted(const void* owner) {
    std::lock_guard<std::mutex> hold(g_ownerLock);
    const auto it = FindOwner(owner);
    return it != g_released.end() && it->phase != OwnerPhase::Quarantined;
}
Result detail::OwnerReleaseStatus(const void* owner) {
    std::lock_guard<std::mutex> hold(g_ownerLock);
    const auto it = FindOwner(owner);
    if (it == g_released.end()) return Result::Failed;
    if (it->phase == OwnerPhase::Complete) return Result::BadArg;
    if (it->phase == OwnerPhase::Quarantined || it->phase == OwnerPhase::QuarantinedDuringRelease) return Result::Crashed;
    return Result::Failed;
}

// Two stages, both under g_queueLock, so posting is safe from any thread at any time:
//   - a fixed ring of kMaxQueuedTasks: the fast path, posting never allocates;
//   - an overflow list, used only while the ring is full or the list is non-empty (so the ring
//     always holds older tasks than the list and FIFO holds across both). Posting there allocates
//     one node; out of memory, or kMaxQueuedTasksHard tasks waiting in all, is TooMany.
// A list rather than a deque: Release splices an owner's nodes out without allocating, so
// dropping tasks can't fail. Each drain moves what fits back into the ring, so once the burst is
// over posting is allocation-free again.
// guarded: a task from Post(), run through the callout guard; runtime-internal tasks aren't.
struct Task { TaskFn fn; TaskFn drop; void* ctx; const void* owner; uint64_t seq; bool guarded; };
namespace { struct TaskQueue { std::mutex lock; std::list<Task> overflow; }; }   // Held: see g_owners
static TaskQueue&       g_queue = sco::detail::Held<TaskQueue, __LINE__>();
static std::mutex&      g_queueLock = g_queue.lock;
static Task            g_ring[kMaxQueuedTasks];
static size_t          g_head = 0, g_count = 0;
static std::list<Task>& g_overflow = g_queue.overflow;   // posted after everything in the ring
static uint64_t        g_nextSeq = 0;   // post order; a drain runs only tasks posted before it began

static Result Push(TaskFn fn, TaskFn drop, void* ctx, const void* owner, bool guarded) {
    if (!fn) return Result::BadArg;
    detail::RuntimeLease admission;
    if (!admission || admission.startup()) return Result::Unavailable;
    std::lock_guard<std::mutex> hold(g_queueLock);
    if (detail::RuntimeStopping()) return Result::Unavailable;
    if (detail::Released(owner)) return Result::BadArg;
    const Task t{ fn, drop, ctx, owner, g_nextSeq, guarded };
    if (g_count < kMaxQueuedTasks && g_overflow.empty()) {
        g_ring[(g_head + g_count) % kMaxQueuedTasks] = t;
        ++g_count;
    } else {
        if (g_count + g_overflow.size() >= kMaxQueuedTasksHard) return Result::TooMany;
        try {
            g_overflow.push_back(t);
        } catch (const std::bad_alloc&) {   // nothing queued
            return Result::TooMany;
        }
    }
    ++g_nextSeq;
    return Result::Ok;
}

// Refills the ring from the front of the overflow list (keeps order: the ring is older).
// Caller holds g_queueLock.
static void Refill() {
    while (!g_overflow.empty() && g_count < kMaxQueuedTasks) {
        g_ring[(g_head + g_count) % kMaxQueuedTasks] = g_overflow.front();
        ++g_count;
        g_overflow.pop_front();
    }
}

Result detail::PostOwned(TaskFn fn, TaskFn drop, void* ctx, const void* owner) {
    return Push(fn, drop, ctx, owner, false);
}

Result Post(TaskFn fn, void* ctx, const void* owner) { return Push(fn, nullptr, ctx, owner, true); }

size_t QueuedTasks() {
    // This scalar observation does not expose task contexts or execute them.
    // Still acquire a lease so a virgin-runtime bind observes an active entry.
    detail::RuntimeLease admission;
    if (!admission.ingress_admitted()) return 0;
    std::lock_guard<std::mutex> hold(g_queueLock);
    return g_count + g_overflow.size();
}

size_t DrainTasks() {
    // Never nested: a drain inside a callout would run tasks while an outer dispatch is still on
    // the stack, which breaks the "post a task, free ctx there" rule in runtime.h. It would
    // also pop tasks the outer drain counted.
    detail::RuntimeLease entry;
    if (!entry || entry.startup() || !OnGameThread() || detail::InCallout() || detail::RuntimeStopping()) return 0;
    uint64_t end;
    {
        std::lock_guard<std::mutex> hold(g_queueLock);
        end = g_nextSeq;   // tasks posted while draining wait for the next drain
    }
    size_t ran = 0;
    for (;;) {
        Task t;
        detail::RuntimeLease admission;
        if (!admission) break;
        {
            std::lock_guard<std::mutex> hold(g_queueLock);
            if (detail::RuntimeStopping()) break;
            // Empty, or only newer tasks left (a task may Release() others mid-drain). The ring
            // is older than the overflow list; when the ring empties, refill it from the list.
            if (g_count == 0) Refill();
            if (g_count == 0 || g_ring[g_head].seq >= end) {
                Refill();   // what's left waits in the ring when it fits
                break;
            }
            t = g_ring[g_head];
            g_head = (g_head + 1) % kMaxQueuedTasks;
            --g_count;
        }
        // Outside the lock: a task may Post().
        if (t.guarded) {
            CalloutAdmitted(t.owner, "task", t.fn, t.ctx);
        } else {
            detail::CallScope scope;
            t.fn(t.ctx);
        }
        ++ran;
    }
    return ran;
}

long detail::ReleaseTasks(const void* owner) {
    // Never allocates: ring entries are copied to a fixed array, overflow nodes are spliced.
    Task dropped[kMaxQueuedTasks];
    size_t nDropped = 0;
    std::list<Task> droppedOverflow;
    {
        std::lock_guard<std::mutex> hold(g_queueLock);
        size_t kept = 0;
        for (size_t i = 0; i < g_count; ++i) {
            const Task t = g_ring[(g_head + i) % kMaxQueuedTasks];
            if (t.owner == owner) dropped[nDropped++] = t;
            else g_ring[(g_head + kept++) % kMaxQueuedTasks] = t;   // keeps order
        }
        g_count = kept;
        for (auto it = g_overflow.begin(); it != g_overflow.end();) {
            const auto next = std::next(it);
            if (it->owner == owner) droppedOverflow.splice(droppedOverflow.end(), g_overflow, it);
            it = next;
        }
        Refill();
    }
    // Outside the lock, in posting order: a drop callback may Post().
    for (size_t i = 0; i < nDropped; ++i)
        if (dropped[i].drop) dropped[i].drop(dropped[i].ctx);
    for (const Task& t : droppedOverflow)
        if (t.drop) t.drop(t.ctx);
    return static_cast<long>(nDropped + droppedOverflow.size());
}

void detail::StopRuntime() {
    detail::SetRuntimeStopping(true);
    // Fixed ring snapshot plus list splice: cancellation cannot allocate or fail.
    Task dropped[kMaxQueuedTasks];
    size_t nDropped;
    std::list<Task> overflow;
    {
        std::lock_guard<std::mutex> hold(g_queueLock);
        nDropped = g_count;
        for (size_t i = 0; i < nDropped; ++i) dropped[i] = g_ring[(g_head + i) % kMaxQueuedTasks];
        g_head = g_count = 0;
        overflow.splice(overflow.end(), g_overflow);
    }
    // Drop functions own runtime cleanup, not plugin callouts. No lock is held.
    for (size_t i = 0; i < nDropped; ++i)
        if (dropped[i].drop) dropped[i].drop(dropped[i].ctx);
    for (const Task& t : overflow)
        if (t.drop) t.drop(t.ctx);
}

namespace { struct HookLock { std::mutex lock; }; }   // Held: see g_owners
static std::mutex& g_hookLock = sco::detail::Held<HookLock, __LINE__>().lock;
static ReleaseHook g_hooks[kMaxReleaseHooks];
static size_t      g_hookCount = 0;

static Result AddReleaseHookImpl(ReleaseHook hook) {
    if (!hook) return Result::BadArg;
    std::lock_guard<std::mutex> hold(g_hookLock);
    for (size_t i = 0; i < g_hookCount; ++i)
        if (g_hooks[i] == hook) return Result::Ok;
    if (g_hookCount == kMaxReleaseHooks) return Result::TooMany;
    g_hooks[g_hookCount++] = hook;
    return Result::Ok;
}

Result AddReleaseHook(ReleaseHook hook) {
    if (!hook) return Result::BadArg;
    detail::RuntimeLease admission;
    if (!admission || admission.startup() || (admission.owned() && detail::RuntimeStopping())) return Result::Unavailable;
    return AddReleaseHookImpl(hook);
}

Result detail::AddReleaseHookOwned(const StartupPublish* cap, ReleaseHook hook) {
    if (!cap) return AddReleaseHook(hook);
    if (!hook) return Result::BadArg;
    if (!cap->valid()) return Result::Unavailable;
    return AddReleaseHookImpl(hook);
}

static Result RemoveReleaseHookImpl(ReleaseHook hook) {
    std::lock_guard<std::mutex> hold(g_hookLock);
    for (size_t i = 0; i < g_hookCount; ++i)
        if (g_hooks[i] == hook) {
            for (size_t j = i + 1; j < g_hookCount; ++j) g_hooks[j - 1] = g_hooks[j];
            --g_hookCount;
            return Result::Ok;
        }
    return Result::NotFound;
}

Result RemoveReleaseHook(ReleaseHook hook) {
    detail::RuntimeLease admission;
    if (!admission || admission.owned()) return Result::Unavailable;
    return RemoveReleaseHookImpl(hook);
}

Result detail::RemoveReleaseHookOwned(const StartupPublish* cap, ReleaseHook hook) {
    if (!cap) return RemoveReleaseHook(hook);
    if (!cap->valid()) return Result::Unavailable;
    return RemoveReleaseHookImpl(hook);
}

Result detail::QuarantineOwner(const void* owner) {
    if (!owner) return Result::BadArg;
    {
        std::lock_guard<std::mutex> hold(g_ownerLock);
        const auto it = FindOwner(owner);
        if (it == g_released.end()) {
            try { g_released.push_back({owner, OwnerPhase::Quarantined}); }
            catch (...) { return Result::TooMany; }
        } else if (it->phase == OwnerPhase::Releasing) {
            it->phase = OwnerPhase::QuarantinedDuringRelease;
        } else if (it->phase == OwnerPhase::Hooks || it->phase == OwnerPhase::Complete) {
            // Destruction has started; containment can no longer be guaranteed.
            return Result::Crashed;
        }
    }
    // After withdrawal, the hand-out mark includes every table returned before it.
    // New registration is already blocked; raw-table calls are not mediated here.
    // Keep any loader withdrawal reservation: quarantine is terminal, and cancellation
    // must not reopen an owner while its game-thread fault verdict is still queued.
    detail::QuarantineServices(owner);
    const long subs = detail::ReleaseSubscriptions(owner);
    detail::ReleaseCommands(owner);
    detail::ReleaseTasks(owner);
    detail::ReleaseRaw(owner);
    // No release hooks: they destroy backing resources that held tables can still refer to.
    // If subscription removal couldn't allocate, Released and the callout guard still skip it.
    return subs < 0 ? Result::TooMany : Result::Ok;
}

#ifdef SCO_MANAGED_TESTING
static thread_local bool g_inReleaseSubscriptionsForTest = false;
bool detail::InReleaseSubscriptionsForTest() noexcept { return g_inReleaseSubscriptionsForTest; }
#endif

static Result ReleaseImpl(const void* owner, size_t* removed, bool terminal) {
    if (removed) *removed = 0;
    if (!owner) return Result::BadArg;
    if (!OnGameThread()) return Result::WrongThread;
    detail::RuntimeLease admission;
    // Arbitrary release hooks are not failure-atomic against owner fault.
    // Owned sessions keep the entire graph until an explicit safe commit exists.
    if (!admission || admission.owned()) return Result::Unavailable;
    bool reservationCreated = false;
    const Result reservation = detail::ReserveOwnerRelease(owner, reservationCreated, terminal);
    if (reservation != Result::Ok) return reservation;
    Result marked = Result::Ok;
    {
        // Registry reservation precedes this lock; never hold the two in reverse order.
        std::lock_guard<std::mutex> hold(g_ownerLock);
        const auto it = FindOwner(owner);
        if (it != g_released.end()) {
            marked = it->phase == OwnerPhase::Complete ? Result::BadArg : Result::Crashed;
        } else {
            try { g_released.push_back({owner, OwnerPhase::Releasing}); }
            catch (...) { marked = Result::TooMany; }
        }
    }
    if (marked != Result::Ok) {
        detail::CancelOwnerRelease(owner, reservationCreated);
        return marked;
    }
#ifdef SCO_MANAGED_TESTING
    g_inReleaseSubscriptionsForTest = true;
#endif
    const long subs = detail::ReleaseSubscriptions(owner);
#ifdef SCO_MANAGED_TESTING
    g_inReleaseSubscriptionsForTest = false;
#endif
    if (subs < 0) {
        bool quarantine = false;
        {
            std::lock_guard<std::mutex> hold(g_ownerLock);
            const auto it = FindOwner(owner);
            quarantine = it == g_released.end() || it->phase != OwnerPhase::Releasing;
            if (!quarantine) g_released.erase(it);
        }
        if (!quarantine) detail::CancelOwnerRelease(owner, reservationCreated);
        return quarantine ? Result::Crashed : Result::TooMany;
    }
    const long cmds = detail::ReleaseCommands(owner);
    const long tasks = detail::ReleaseTasks(owner);
    const long services = detail::ReleaseServices(owner);
    const long raw = detail::ReleaseRaw(owner);
    {
        std::lock_guard<std::mutex> hold(g_ownerLock);
        const auto it = FindOwner(owner);
        if (it == g_released.end() || it->phase != OwnerPhase::Releasing) return Result::Crashed;
        it->phase = OwnerPhase::Hooks;
    }
    detail::ReleaseFaultResources(owner);
    {
        std::lock_guard<std::mutex> hold(g_ownerLock);
        const auto it = FindOwner(owner);
        if (it == g_released.end() || it->phase != OwnerPhase::Hooks) return Result::Crashed;
        it->phase = OwnerPhase::Complete;
    }
    detail::ForgetManagedOwner(owner);
    if (removed) *removed = static_cast<size_t>(subs + cmds + tasks + services + raw);
    return Result::Ok;
}

Result Release(const void* owner, size_t* removed) { return ReleaseImpl(owner, removed, false); }
Result detail::ReleaseTerminalOwner(const void* owner) { return ReleaseImpl(owner, nullptr, true); }

void detail::ReleaseFaultResources(const void* owner) {
    // Hooks run outside g_hookLock (a hook may add or remove hooks), from a copy.
    ReleaseHook hooks[kMaxReleaseHooks];
    size_t nHooks;
    {
        std::lock_guard<std::mutex> hold(g_hookLock);
        nHooks = g_hookCount;
        for (size_t i = 0; i < nHooks; ++i) hooks[i] = g_hooks[i];
    }
    for (size_t i = 0; i < nHooks; ++i) hooks[i](owner);
}

Result GameThreadTick(uint32_t nowMs) {
    if (!OnGameThread() || detail::InCallout()) return Result::WrongThread;
    DrainTasks();
    return Dispatch("tick", &nowMs);
}

}  // namespace sco
