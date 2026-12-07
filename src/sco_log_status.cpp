#include "sco/log.h"
#include "sco/status.h"
#include "reserved_legacy_gate.h"
#include "retained_static.h"
#include <atomic>
#include <cstdarg>
#include <cstdio>
#include <mutex>

namespace sco {

static std::atomic<LogSink> g_sink{ nullptr };

void SetLogSink(LogSink sink) { detail::LegacyEntry entry; if (entry) g_sink.store(sink); }

static void Emit(const char* line) {
    if (LogSink sink = g_sink.load()) sink(line);
}

void Log(const char* fmt, ...) {
    detail::LegacyEntry entry;
    if (!entry) return;
    char buf[512];
    va_list ap; va_start(ap, fmt);
    vsnprintf(buf, sizeof(buf), fmt, ap);
    va_end(ap);
    Emit(buf);
}

// The plugin table can still write status at exit; keep its lock with the status buffer. Standalone
// sco_core consumers may also read status before this file's dynamic initialization, so the retained
// lock is reached through a first-use accessor that caches its address: a late call never re-enters
// the Held sentinel.
namespace { struct StatusLockState { std::mutex lock; }; }
static std::mutex& StatusLock() {
    static std::mutex& lock = sco::detail::Held<StatusLockState, __LINE__>().lock;
    return lock;
}
static char       g_status[256] = "";
static bool       g_statusSet = false;

void Status(const char* fmt, ...) {
    detail::LegacyEntry entry;
    if (!entry) return;
    char buf[sizeof(g_status)];
    va_list ap; va_start(ap, fmt);
    vsnprintf(buf, sizeof(buf), fmt, ap);
    va_end(ap);
    {
        std::lock_guard<std::mutex> hold(StatusLock());
        snprintf(g_status, sizeof(g_status), "%s", buf);
        g_statusSet = true;
    }
    Log("[status] %s", buf);
}

bool GetStatus(char* out, size_t n) {
    detail::LegacyEntry entry(false);
    if (!entry) return false;
    if (!out || n == 0) return false;
    std::lock_guard<std::mutex> hold(StatusLock());
    snprintf(out, n, "%s", g_status);
    return g_statusSet;
}

}  // namespace sco
