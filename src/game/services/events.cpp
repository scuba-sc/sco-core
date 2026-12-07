// The game.* bus events (sc_game_events.h) from the game pack: game.player.spawned, game.player.died,
// game.actors.died and game.zone.changed, and the log-only seat probe behind
// game.vehicle.boarded / exited (docs/design/game-world-spikes.md B5, B6, B7, B8).
//
// The death hook is owned here and only here. It is the game's own death path, so every actor's
// death passes through it, and one hook is turned into two events on the tick: game.actors.died for
// the death itself (any actor) and game.player.died when the actor was your player. A consumer that
// needs every death subscribes to game.actors.died instead of detouring this function, which is what
// a second detour on the same target would have needed (sco::hook allows one per target).
//
// The hooks never run plugin code and never wait on the game: a detour calls the game's own
// function first, then writes one small record (which hook, the pointers the game passed, and for a
// death the dying entity's id read before the game ran) into a
// fixed ring under a mutex held for a handful of stores (no allocation, no calls out while it is
// held). Everything else happens on the game thread, in the host's tick: it takes the records out,
// identifies your player and dispatches through the kernel event bus. Only the death detour
// captures a stable entity ID through a guarded game-memory read before the original runs;
// plugin callbacks always run later on the game thread.
//
// game.zone.changed has no hook: the tick polls your player's zone id every kPollMs.
//
// Every hook is installed only when its capability's rows are OK. game.events.vehicle_seat stays
// off: its hooks (the seat state's Enter and Exit) install and only log (SeatProbe), until an
// in-game run confirms which actor a transition belongs to and that the link is a vehicle seat.
#include "events.h"
#include "actors.h"
#include "death_events.h"
#include "mission_events.h"
#include "offline_missions.h"
#include "../../retained_static.h"
#include "sco/caps.h"
#include "sco/game/actors.h"
#include "sco/game/events.h"
#include "sco/game/reads.h"
#include "sco/hook.h"
#include "sco/host.h"
#include "sco/log.h"
#include "sco/scan.h"
#include "sco/signatures.h"
#include "sco/signature_registry.h"
#include <sc_game_events.h>
#include <atomic>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <iterator>
#include <mutex>
#include <string>
#include <vector>
#include <windows.h>

namespace sco::game::services {

namespace {

using HandleToIdFn = uint64_t*(__fastcall*)(const void* handleField, uint64_t* entityId);
using Detour3      = void(__fastcall*)(void*, void*, void*);

constexpr uint64_t kPtrMask      = 0xFFFFFFFFFFFFull;
constexpr uint32_t kPollMs       = 100;     // zone poll, and the cache of your actor
constexpr uint32_t kSpawnWaitMs  = 10000;   // a spawn record waits this long for your player to be readable
constexpr size_t   kRing         = 32;      // records between two ticks; more are dropped and counted
constexpr size_t   kWaitMax      = 8;
constexpr int      kSeatProbeMax = 100;     // log lines of the seat probe per session

constexpr const char* kCapSpawned = "game.events.player_spawned";
constexpr const char* kCapDied    = "game.events.player_died";
constexpr const char* kCapActorDied = "game.events.actor_died";
constexpr const char* kCapZone    = "game.events.zone_changed";
constexpr const char* kCapSeat    = "game.events.vehicle_seat";
constexpr const char* kCapMission = "game.events.mission_changed";
constexpr const char* kTeleportRows[] = {   // the reads (sco/game/teleport.h)
    "teleport.to_camera", "teleport.client_mgr", "teleport.handle_from_id", "teleport.entity_system",
};
constexpr const char* kIdRows[] = { "spawn.find_seat", "spawn.handle_to_id" };   // an actor's entity id

// Record (kind, a, b, id) is declared once, in death_events.h, so the tests and this file agree on
// what one hook occurrence holds; `kind` there is the plain int this file's Kind casts to.
enum class Kind : int { Spawn = 1, Death, SeatEnter, SeatExit };
using Record = sco::game::services::Record;

bool g_started = false;
std::atomic<bool> g_active{ false };   // the detours record only while this is set

// The ring: any thread writes (a hook), the game thread takes everything out.
// Installed native detours can record while the process tears down retained state.
struct RingLock { std::mutex lock; };
std::mutex& g_ringLock = sco::detail::Held<RingLock, __LINE__>().lock;
Record     g_ring[kRing];
size_t     g_head = 0, g_count = 0;
uint32_t   g_dropped = 0;

// Game thread only.
bool         g_capSpawned = false, g_capDied = false, g_capActorDied = false, g_capZone = false, g_capSeat = false;
HandleToIdFn g_handleToId = nullptr;
struct Local { uintptr_t actor; uint64_t entityId; uint64_t zoneId; };
Local        g_cache = {};            // your player as of the last poll
bool         g_haveCache = false;
uint64_t     g_zone = 0;              // your zone as of the last poll with a zone
uint32_t     g_lastPoll = 0;
bool         g_capMission = false;
MissionEvents g_missions;
struct Wait { uintptr_t actor; uint32_t since; };
Wait         g_wait[kWaitMax];
size_t       g_nwait = 0;
int          g_seatLogged = 0;

// The four hooks.
struct Hook { const char* row; void* detour; void** orig; uint8_t* at; bool removalFailed = false; };
void* g_origSpawn = nullptr;
void* g_origDeath = nullptr;
void* g_origEnter = nullptr;
void* g_origExit  = nullptr;

template <typename R, typename... A> R VCall(uintptr_t obj, size_t off, A... a) {
    using Fn = R(__fastcall*)(uintptr_t, A...);
    return reinterpret_cast<Fn>(*reinterpret_cast<const uintptr_t*>(*reinterpret_cast<const uintptr_t*>(obj) + off))(obj, a...);
}

bool RowsOk(const std::vector<const char*>& ids) {
    const auto signatures = AcquireHostSignatureSnapshot();
    if (!signatures) return false;
    for (const char* id : ids) {
        const SigResult* s = (signatures ? signatures->Lookup(id) : nullptr);
        if (!s || s->state != SigState::Ok) return false;
    }
    return true;
}

template <class C> void AddRows(const C* caps, size_t n, const char* name, std::vector<const char*>& out) {
    for (size_t i = 0; i < n; ++i)
        if (strcmp(caps[i].name, name) == 0) out.insert(out.end(), caps[i].rows, caps[i].rows + caps[i].count);
}

// Sets capability name from rows (and the reads); true when it's ready. why: the first row that
// isn't OK.
bool SetCap(const char* name, const std::vector<const char*>& rows, char* why, size_t n) {
    const auto signatures = AcquireHostSignatureSnapshot();
    why[0] = 0;
    if (!signatures) {
        snprintf(why, n, "signature snapshot unavailable");
        caps::Set(name, false, "signature snapshot unavailable");
        return false;
    }
    for (const char* id : rows) {
        const SigResult* s = (signatures ? signatures->Lookup(id) : nullptr);
        if (!s) { snprintf(why, n, "unknown signature %s", id); break; }
        if (s->state != SigState::Ok) { snprintf(why, n, "needs %s (%s)", id, SigStateName(s->state)); break; }
    }
    caps::SetFromSignatures(name, rows.data(), rows.size(), *signatures);
    const bool ready = caps::Has(name) && reads::Ready();
    if (!ready && !why[0]) snprintf(why, n, "the teleport.* reads aren't ready");
    return ready;
}

// ---- the hooks: record and return --------------------------------------------------------------

void Push(Kind kind, void* a, void* b) noexcept {
    if (!g_active.load(std::memory_order_acquire)) return;
    std::lock_guard<std::mutex> hold(g_ringLock);
    if (g_count == kRing) { ++g_dropped; return; }
    g_ring[(g_head + g_count) % kRing] = { static_cast<int>(kind), reinterpret_cast<uintptr_t>(a), reinterpret_cast<uintptr_t>(b), 0 };
    ++g_count;
}

void Push(Kind kind, void* a, void* b, uint64_t id) noexcept {
    if (!g_active.load(std::memory_order_acquire)) return;
    std::lock_guard<std::mutex> hold(g_ringLock);
    if (g_count == kRing) { ++g_dropped; return; }
    g_ring[(g_head + g_count) % kRing] = { static_cast<int>(kind), reinterpret_cast<uintptr_t>(a), reinterpret_cast<uintptr_t>(b), id };
    ++g_count;
}

// The dying entity's id from an actor component pointer, the same read ReadLocal makes for your
// player's id (the handle at component+8, through the game's handle_to_id). 0 when it can't be had.
// Callers guard it with __try: it dereferences game memory.
uint64_t DeathIdOfActor(void* actor) noexcept {
    if (!g_handleToId || !actor) return 0;
    uint64_t id = 0;
    g_handleToId(reinterpret_cast<const void*>(reinterpret_cast<uintptr_t>(actor) + 8), &id);
    return id;
}

// SCigEventDispatcher::QueueEvent<SPI_Player_OnSpawn>(actor*, bool, void*): the game's own queue
// first, then the record. The bool arrives in dl; the register is passed on untouched.
void __fastcall SpawnDetour(void* a, void* b, void* c) noexcept {
    reinterpret_cast<Detour3>(g_origSpawn)(a, b, c);
    Push(Kind::Spawn, a, nullptr);
}
// Death path containing the inline QueueEvent<SPI_Player_OnDeath> label (actor*, hit_info*, void*).
//
// The dying entity's id is read here, before the game's own code runs: this is the only moment the
// actor's handle is known good, and a tick later the actor may already be gone (game.actors.died
// exists so a consumer can name which entity died without detouring this function itself). The read
// is a call into the game through the spawn.handle_to_id row, so it runs under __try like every
// other read of game memory and costs 0 when the rows aren't OK; a failure leaves the id 0 and the
// record still lands, so an occurrence is never lost for want of its name.
//
// The function takes three arguments (actor in rcx, hit info in rdx, a third in r8): the prologue
// saves rdx and r8 into the shadow space, the hit-info value is re-materialised into a local, and no
// fourth or fifth argument is ever read from the caller's stack. Detour3 forwards exactly those
// three, which is what the game's own code expects.
void __fastcall DeathDetour(void* a, void* b, void* c) noexcept {
    uint64_t id = 0;
    if (g_handleToId) {
        __try { id = DeathIdOfActor(a); } __except (EXCEPTION_EXECUTE_HANDLER) { id = 0; }
    }
    reinterpret_cast<Detour3>(g_origDeath)(a, b, c);
    Push(Kind::Death, a, nullptr, id);
}
// CSCActorResultStateLinked::Enter / Exit (state*, host*, const SData*)
void __fastcall EnterDetour(void* a, void* b, void* c) noexcept {
    reinterpret_cast<Detour3>(g_origEnter)(a, b, c);
    Push(Kind::SeatEnter, a, b);
}
void __fastcall ExitDetour(void* a, void* b, void* c) noexcept {
    reinterpret_cast<Detour3>(g_origExit)(a, b, c);
    Push(Kind::SeatExit, a, b);
}

template <class F> void* Code(F f) {
    static_assert(sizeof(F) == sizeof(void*), "function pointer size");
    void* p;
    memcpy(&p, &f, sizeof p);
    return p;
}

Hook g_hooks[] = {
    { "event.player_spawn", Code(&SpawnDetour), &g_origSpawn, nullptr },
    { "event.player_death", Code(&DeathDetour), &g_origDeath, nullptr },
    { "event.seat_enter",   Code(&EnterDetour), &g_origEnter, nullptr },
    { "event.seat_exit",    Code(&ExitDetour),  &g_origExit,  nullptr },
};

// Installs a hook; its row must be OK. False (and why) when the patch is refused.
bool InstallHook(Hook& h, char* why, size_t n) {
    h.at = Sig(h.row);
    const hook::Error e = hook::InstallDetour(h.at, 0, h.detour, h.orig);
    if (e == hook::Error::None) return true;
    snprintf(why, n, "hook %s refused: %s", h.row, hook::ErrorName(e));
    h.at = nullptr;
    return false;
}

bool RemoveHook(Hook& h) {
    if (!h.at) return true;
    // An uncertain removal is retained until process exit; don't lose its target or retry it.
    if (h.removalFailed) return false;
    const hook::Error e = hook::RemoveDetour(h.at);
    if (e != hook::Error::None) {
        Log("[game] events: removing the %s hook: %s", h.row, hook::ErrorName(e));
        h.removalFailed = true;
        return false;
    }
    h.at = nullptr;
    return true;
}

bool RemoveHooks() {
    bool removed = true;
    for (Hook& h : g_hooks) {
        if (!RemoveHook(h)) removed = false;
    }
    return removed;
}

// ---- game reads, under SEH ---------------------------------------------------------------------
//
// No C++ object with a destructor lives in these frames (MSVC C2712).

bool ReadLocal(Local& l) {
    __try {
        uintptr_t actor, entity;
        if (!reads::LocalPlayer(actor, entity)) return false;
        l.actor = actor;
        l.entityId = 0;
        if (g_handleToId) {
            uint64_t id = 0;
            g_handleToId(reinterpret_cast<const void*>(actor + 8), &id);
            l.entityId = id;
        }
        l.zoneId = 0;
        const uintptr_t zone = reads::EntityZone(entity);
        if (zone) {
            const uint64_t zid = reads::ZoneId(zone);
            if (zid && reads::ZoneFromId(zid) == zone) l.zoneId = zid;
        }
        return true;
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        return false;
    }
}

uint64_t ParentIdRaw(uintptr_t entity) {   // the item port an entity is attached to, and its owner
    uint64_t port = 0;
    VCall<void>(entity, actors::kEntityParentPort, &port, 0ull);
    if (!(port & kPtrMask)) return 0;
    uint64_t id = 0;
    const uint64_t* owner = VCall<const uint64_t*>(port & kPtrMask, actors::kPortOwnerId, &id);
    return owner ? *owner : 0;
}

struct SeatInfo { uintptr_t actor; int n; uint64_t id[4]; char name[4][48]; };

// Your player's chain of parent entities (the ship and seat it is in), for the seat probe.
bool ReadSeatInfo(SeatInfo& s) {
    __try {
        uintptr_t actor, entity;
        if (!reads::LocalPlayer(actor, entity)) return false;
        s.actor = actor;
        s.n = 0;
        uint64_t id = ParentIdRaw(entity);
        for (; id && s.n < 4; ++s.n) {
            s.id[s.n] = id;
            const uintptr_t e = reads::EntityFromId(id);
            const char* name = e ? VCall<const char*>(e, actors::kEntityName) : nullptr;
            snprintf(s.name[s.n], sizeof(s.name[s.n]), "%s", name ? name : "");
            id = e ? ParentIdRaw(e) : 0;
        }
        return true;
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        return false;
    }
}

// ---- the tick: drain, decide, dispatch ---------------------------------------------------------

// An event nobody subscribed to (zone changes, usually) would otherwise log a line every time it
// fires: the "0 subscribers" line is logged once per event name per session. A dispatch the bus
// refused, and any delivery to a subscriber, still log every time.
std::vector<std::string> g_loggedNoSubscribers;

void Publish(const char* event, const void* payload) {
    size_t called = 0;
    const Result r = Dispatch(event, payload, &called);
    if (r == Result::Ok && called == 0) {
        for (const std::string& seen : g_loggedNoSubscribers) if (seen == event) return;
        g_loggedNoSubscribers.emplace_back(event);
    }
    Log("[game] event %s: %zu subscriber%s%s", event, called, called == 1 ? "" : "s", r == Result::Ok ? "" : " (dispatch refused)");
}

void PublishSpawned(const Local& l) {
    sc_game_player_spawned p = { sizeof(p), 0, l.entityId, l.zoneId };
    if (l.zoneId) g_zone = l.zoneId;   // the baseline: a spawn is not a zone change
    Publish(SC_GAME_EVENT_PLAYER_SPAWNED, &p);
}

// One death record, turned into the events it means. Both views come from this one record, so they
// can never disagree about the occurrence: game.actors.died for the death itself (any actor), and
// game.player.died when the actor that died is your player.
//
// `mine` is the caller's answer to "is this actor your player": the cached one (g_haveCache &&
// r.a == g_cache.actor) or the fresh poll's (have && r.a == cur.actor). `entityId` is the id that
// belongs with that answer. game.actors.died is published for the death either way, and it is
// published even when the id couldn't be read (0): an occurrence is never dropped for want of a
// name, and a subscriber that needs to know checks the id rather than assuming the event implies it.
//
// This is a pure function of its arguments (plus Publish), which is what the tests drive: the whole
// rule "every death publishes game.actors.died; only mine also publishes game.player.died; a dead
// capability publishes nothing" is decided here and nowhere else.
void PublishDied(const Record& r, bool mine, uint64_t entityId) {
    DeathDispatch(r, mine, entityId, g_capActorDied, g_capDied);
    // The state probe is game-thread work over the actor the game handed us, so it stays here beside
    // the read it needs; only your own death is worth a probe line.
    if (mine && g_capDied) ProbeActorState(r.a, "died");
}

// Is the actor that died your player, and with which id? The cache is the last poll's answer and is
// preferred: it is the read that was current when the death happened. False when your player can't
// be identified at all (never spawned, or not readable this tick).
bool MineDied(const Record& r, bool have, const Local& cur, uint64_t& entityId) {
    const bool cached = g_haveCache && r.a == g_cache.actor;
    if (cached) { entityId = g_cache.entityId; return true; }
    if (have && r.a == cur.actor) { entityId = cur.entityId; return true; }
    entityId = 0;
    return false;
}

void SeatProbe(const Record& r) {
    if (g_seatLogged >= kSeatProbeMax) return;
    if (++g_seatLogged == kSeatProbeMax) Log("[game] vehicle_seat probe: %d lines logged; no more this session", kSeatProbeMax);
    SeatInfo s = {};
    const bool ok = ReadSeatInfo(s);
    char chain[256] = "";
    for (int i = 0; ok && i < s.n; ++i) {
        const size_t used = strlen(chain);
        snprintf(chain + used, sizeof(chain) - used, "%s%llu '%s'", i ? " > " : "", static_cast<unsigned long long>(s.id[i]), s.name[i]);
    }
    Log("[game] vehicle_seat probe: %s: state=%p host=%p localActor=%p parents: %s", static_cast<Kind>(r.kind) == Kind::SeatEnter ? "Enter" : "Exit",
        reinterpret_cast<void*>(r.a), reinterpret_cast<void*>(r.b), ok ? reinterpret_cast<void*>(s.actor) : nullptr,
        !ok ? "(your player couldn't be read)" : s.n ? chain : "(none)");
}

// game.mission.changed: poll the service's accepted missions and publish state/phase/objective
// changes. No rows: the gate is the first poll that sees active missions (a bound, admitted
// game.missions backend). First sighting seeds and reports old_state == new_state; missions that
// leave the watch list drop silently (their terminal transition was already published).
void TickMissions() {
    sc_mission_status cur[SC_MISSIONS_MAX_ACTIVE];
    const uint32_t n = offline::PollStatuses(cur, SC_MISSIONS_MAX_ACTIVE);
    if (n == 0) return;
    if (!g_capMission) { g_capMission = true; caps::Set(kCapMission, true, ""); }
    g_missions.Observe(cur, n, [](const sc_game_mission_changed& event) {
        Publish(SC_GAME_EVENT_MISSION_CHANGED, &event);
    });
}

void OnTick(const char*, const void* data, void*) {
    const uint32_t now = data ? *static_cast<const uint32_t*>(data) : 0;
    TickMissions();

    Record batch[kRing];
    size_t n = 0;
    uint32_t dropped = 0;
    {
        std::lock_guard<std::mutex> hold(g_ringLock);
        for (; n < g_count; ++n) batch[n] = g_ring[(g_head + n) % kRing];
        g_head = g_count = 0;
        dropped = g_dropped;
        g_dropped = 0;
    }
    if (dropped) Log("[game] events: %u hook records dropped (more than %zu in one tick)", dropped, kRing);

    const bool wantLocal = g_capSpawned || g_capDied || g_capZone;
    const bool poll = wantLocal && (n || g_nwait || static_cast<uint32_t>(now - g_lastPoll) >= kPollMs);
    Local cur = {};
    bool have = false;
    if (poll) {
        g_lastPoll = now;
        have = ReadLocal(cur);
    }

    for (size_t i = 0; i < n; ++i) {
        const Record& r = batch[i];
        switch (static_cast<Kind>(r.kind)) {
        case Kind::Spawn:
            if (!g_capSpawned) break;
            if (have && r.a == cur.actor) PublishSpawned(cur);
            else if (!have && g_nwait < kWaitMax) g_wait[g_nwait++] = { r.a, now };   // not readable yet: try again
            break;   // have, and another actor (an NPC, another player): not yours
        case Kind::Death: {
            if (!g_capActorDied && !g_capDied) break;
            uint64_t entityId = 0;
            const bool mine = MineDied(r, have, cur, entityId);
            PublishDied(r, mine, entityId);
            break;
        }
        case Kind::SeatEnter:
        case Kind::SeatExit:
            SeatProbe(r);
            break;
        }
    }

    for (size_t i = 0; i < g_nwait;) {   // spawn records that couldn't be matched yet
        bool done = false;
        if (have) {
            if (g_wait[i].actor == cur.actor) PublishSpawned(cur);
            done = true;
        } else if (static_cast<uint32_t>(now - g_wait[i].since) >= kSpawnWaitMs) {
            Log("[game] events: your player wasn't readable within %u s of a spawn record; game.player.spawned dropped", kSpawnWaitMs / 1000);
            done = true;
        }
        if (done) g_wait[i] = g_wait[--g_nwait];
        else ++i;
    }

    if (have) {
        g_cache = cur;
        g_haveCache = true;
        if (g_capZone && cur.zoneId) {
            if (g_zone && g_zone != cur.zoneId) {
                sc_game_zone_changed p = { sizeof(p), 0, g_zone, cur.zoneId };
                g_zone = cur.zoneId;
                Publish(SC_GAME_EVENT_ZONE_CHANGED, &p);
            }
            g_zone = cur.zoneId;
        }
    }
}

}  // namespace

Result StartEvents() {
    if (g_started) return Result::Ok;
    for (const Hook& h : g_hooks) if (h.at || h.removalFailed) return Result::Failed;
    const std::vector<const char*> teleport(std::begin(kTeleportRows), std::end(kTeleportRows));
    std::vector<const char*> spawned = teleport, died = teleport, actorDied = teleport, zone = teleport, seat = teleport;
    for (const char* id : kIdRows) { spawned.push_back(id); died.push_back(id); actorDied.push_back(id); }
    size_t ne = 0;
    const events::Capability* ec = events::Capabilities(ne);
    AddRows(ec, ne, kCapSpawned, spawned);
    AddRows(ec, ne, kCapDied, died);
    AddRows(ec, ne, kCapActorDied, actorDied);
    AddRows(ec, ne, kCapSeat, seat);

    g_handleToId = RowsOk({ "spawn.find_seat", "spawn.handle_to_id" }) ? reinterpret_cast<HandleToIdFn>(Sig("spawn.handle_to_id")) : nullptr;
    char whySpawned[128], whyDied[128], whyActorDied[128], whyZone[128], whySeat[128];
    g_capSpawned = SetCap(kCapSpawned, spawned, whySpawned, sizeof(whySpawned));
    g_capDied    = SetCap(kCapDied, died, whyDied, sizeof(whyDied));
    g_capActorDied = SetCap(kCapActorDied, actorDied, whyActorDied, sizeof(whyActorDied));
    g_capZone    = SetCap(kCapZone, zone, whyZone, sizeof(whyZone));
    const bool seatRows = SetCap(kCapSeat, seat, whySeat, sizeof(whySeat));

    g_active.store(true, std::memory_order_release);
    if (g_capSpawned && !InstallHook(g_hooks[0], whySpawned, sizeof(whySpawned))) g_capSpawned = false;
    // One detour, two events: the death hook is installed when either view of it is ready, and
    // whichever capability failed is what turns off, so a build with only one of the two rows OK
    // still gets the event it can.
    if ((g_capDied || g_capActorDied) && !InstallHook(g_hooks[1], whyDied, sizeof(whyDied))) {
        g_capDied = false;
        g_capActorDied = false;
        if (!whyActorDied[0]) snprintf(whyActorDied, sizeof(whyActorDied), "%s", whyDied);
    }
    // The seat hooks install for the probe (log only) when both rows are OK, and the capability
    // stays off whatever they say.
    if (seatRows && InstallHook(g_hooks[2], whySeat, sizeof(whySeat)) && !InstallHook(g_hooks[3], whySeat, sizeof(whySeat))) {
        if (!RemoveHook(g_hooks[2])) {
            g_active.store(false, std::memory_order_release);
            RemoveHooks();
            for (const char* cap : { kCapSpawned, kCapDied, kCapActorDied, kCapZone, kCapSeat, kCapMission })
                caps::Set(cap, false, "game events hook cleanup failed");
            return Result::Failed;
        }
    }
    g_capSeat = false;

    const Result r = Subscribe(host::GameOwner(), "tick", OnTick, nullptr);
    if (r != Result::Ok) {
        g_active.store(false, std::memory_order_release);
        RemoveHooks();
        for (const char* cap : { kCapSpawned, kCapDied, kCapActorDied, kCapZone, kCapSeat, kCapMission }) caps::Set(cap, false, "game events not started");
        g_capSpawned = g_capDied = g_capActorDied = g_capZone = false;
        return r;
    }
    if (!g_capSpawned) caps::Set(kCapSpawned, false, whySpawned);
    if (!g_capDied) caps::Set(kCapDied, false, whyDied);
    if (!g_capActorDied) caps::Set(kCapActorDied, false, whyActorDied);
    if (!g_capZone) caps::Set(kCapZone, false, whyZone);
    caps::Set(kCapSeat, false, "which actor a seat transition belongs to, and whether it is a vehicle seat, needs an in-game run");
    if (!g_capSpawned) Log("[game] %s not ready: %s", kCapSpawned, whySpawned);
    if (!g_capDied) Log("[game] %s not ready: %s", kCapDied, whyDied);
    if (!g_capActorDied) Log("[game] %s not ready: %s", kCapActorDied, whyActorDied);
    if (!g_capZone) Log("[game] %s not ready: %s", kCapZone, whyZone);
    Log("[game] game.events.vehicle_seat is off until an in-game run confirms its payload; %s",
        g_hooks[2].at && g_hooks[3].at ? "the seat probe logs Enter and Exit" : "the seat hooks aren't installed (rows not OK)");
    g_started = true;
    return Result::Ok;
}

Result StopEvents() {
    if (!g_started) {
        bool hasHook = false;
        for (const Hook& h : g_hooks) if (h.at || h.removalFailed) hasHook = true;
        if (!hasHook) return Result::Ok;
    }
    g_active.store(false, std::memory_order_release);
    if (g_started) Unsubscribe(host::GameOwner(), "tick", OnTick);
    const bool removed = RemoveHooks();
    for (const char* cap : { kCapSpawned, kCapDied, kCapActorDied, kCapZone, kCapSeat, kCapMission }) caps::Set(cap, false, "stopped");
    g_started = false;
    if (!removed) return Result::Failed;
    {
        std::lock_guard<std::mutex> hold(g_ringLock);
        g_head = g_count = 0;
        g_dropped = 0;
    }
    g_capSpawned = g_capDied = g_capActorDied = g_capZone = g_capSeat = false;
    g_handleToId = nullptr;
    g_cache = {};
    g_haveCache = false;
    g_zone = 0;
    g_lastPoll = 0;
    g_missions.Reset();
    g_capMission = false;
    g_nwait = 0;
    g_seatLogged = 0;
    g_loggedNoSubscribers.clear();
    return Result::Ok;
}

}  // namespace sco::game::services
