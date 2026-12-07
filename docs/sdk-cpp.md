# C++ SDK (`include/scosdk/`)

The C++20 layer of the sco plugin SDK: header-only, over [`sco_api.h`](api-v1.md), with nothing beyond the C++ standard library. It writes the three exports for you, keeps your handlers' strings and callables alive, and makes sure no C++ exception crosses the C ABI. A plugin built with it is an ordinary `kind = native` plugin; the host can't tell it from a C one.

`sco_api.h` stays the contract. Everything here is a wrapper, so the [API v1 reference](api-v1.md) rules (threads, the reply buffer, `done` callbacks, services, raw handlers) still apply; this page covers what the C++ layer adds.

## Contents

- [Headers](#headers)
- [A plugin](#a-plugin)
- [Plugin](#plugin)
- [Commands](#commands)
- [Services](#services)
- [Raw handlers](#raw-handlers)
- [Storage](#storage)
- [Storage metadata](#storage-metadata)
- [DataCore](#datacore)
- [Renderer-neutral widgets](#renderer-neutral-widgets)
- [UI](#ui)
- [Settings](#settings)
- [Lifetimes](#lifetimes)
- [The exception boundary](#the-exception-boundary)
- [Threads](#threads)
- [Building](#building)

## Headers

| Header | What |
|---|---|
| [`scosdk/plugin.hpp`](../include/scosdk/plugin.hpp) | `sco::sdk::Plugin`, `Subscription`, `MakeArg`, `LoadPlugin` / `UnloadPlugin`, `SCO_PLUGIN` |
| [`scosdk/command.hpp`](../include/scosdk/command.hpp) | `CommandBuilder`, `Args`, `Reply` |
| [`scosdk/service.hpp`](../include/scosdk/service.hpp) | `Provide`, `Release`, `ServiceRef<T>`, `HasMember`, `ServiceVersion` |
| [`scosdk/raw.hpp`](../include/scosdk/raw.hpp) | `RegisterRaw<In, Out>`, `InvokeRaw`, `RegisterRawBytes`, `InvokeRawBytes` |
| [`scosdk/storage.hpp`](../include/scosdk/storage.hpp) | `Storage`, `StorageCursor`, `StorageTransaction`, `SqlInt` / `SqlFloat` / `SqlText` / `SqlBlob` / `SqlNull` (the host service `sco.storage`, [`sco_storage.h`](../include/sco_storage.h)); not in `scosdk.hpp`, include it when you use storage |
| [`scosdk/storage_metadata.hpp`](../include/scosdk/storage_metadata.hpp) | `StorageMetadata`: separate read-only owner metadata service; include explicitly (since SDK 2.4.1) |
| [`scosdk/datacore.hpp`](../include/scosdk/datacore.hpp) | `DataCore`, `DataCorePatch`, `DataCoreInstance`, `DataCoreGuid`, `DataCoreEnum`, `DataCoreRef` (the host service `sco.datacore`, [`sco_datacore.h`](../include/sco_datacore.h)); not in `scosdk.hpp` |
| [`scosdk/net.hpp`](../include/scosdk/net.hpp) | `Net`, `NetChannel`: typed message channels with the other players of a session the product opened, callbacks as lambdas on the game thread (the host service `sco.net`, [`sco_net.h`](../include/sco_net.h); [Multiplayer messages](net.md)) |
| [`scosdk/ipc.hpp`](../include/scosdk/ipc.hpp) | `Ipc`, `IpcChannel`: shared-memory channels to another program on the same PC (the host service `sco.ipc`, [`sco_ipc.h`](../include/sco_ipc.h); [IPC](ipc.md)); `IpcChannel` closes its channel on destruction; not in `scosdk.hpp` |
| [`scosdk/local_endpoint.hpp`](../include/scosdk/local_endpoint.hpp) | `LocalEndpoint`: experimental host-granted UDP to an exact `127.0.0.1` port, separate from `Net` ([API](api-v1.md#scolocal_endpoint-10)); include explicitly |
| [`scosdk/game/vehicles.hpp`](../include/scosdk/game/vehicles.hpp) | `sco::sdk::game::Vehicles`: the ship you're aboard, its seats, `Seat` / `Eject` / `PowerOn` for your own actors and ships (the game service `game.vehicles`, [`sc_vehicles.h`](../include/sc_vehicles.h); [API](api-v1.md#gamevehicles-10-game-pack)); not in `scosdk.hpp` |
| [`scosdk/game/creative.hpp`](../include/scosdk/game/creative.hpp) | `sco::sdk::game::Creative`: `SetGodMode`, `SetFlyMode`, `SetFlySpeed`, `SetInfiniteAmmo`, `SetInfiniteShipAmmo`, `State`, `LastError` (the game service `game.creative`, [`sc_creative.h`](../include/sc_creative.h); [API](api-v1.md#gamecreative-10-game-pack)); toggles you switch on go off when your plugin unloads; not in `scosdk.hpp` |
| [`scosdk/settings.hpp`](../include/scosdk/settings.hpp) | `Settings`, `AsSettingsChanged`: read the typed `[settings]` of your `plugin.ini` (the host service `sco.settings`, [`sco_settings.h`](../include/sco_settings.h)); not in `scosdk.hpp`, include it when you use settings |
| [`scosdk/widgets.hpp`](../include/scosdk/widgets.hpp) | `Widgets`: renderer-neutral retained panels and events (`sco.widgets` 1.0, with the 1.1 subtree/capability routes and, since SDK 2.4.1, the 1.4 `SetPanelTagged` / `UpdateNodesTagged`); include explicitly |
| [`scosdk/menu_builder.hpp`](../include/scosdk/menu_builder.hpp) | `scosdk::PanelBuilder`, `PanelTree`: declarative widgets, 1.0 by default with opt-in 1.1 tooltip, severity and paging; include explicitly |
| [`scosdk/ui_surfaces.hpp`](../include/scosdk/ui_surfaces.hpp) | `UiSurfaces`: show a `sco.widgets` panel as a HUD rectangle, billboard or world quad (the host service `sco.ui.surfaces`, [`sco_ui_surfaces.h`](../include/sco_ui_surfaces.h)); `Hud`, `Billboard`, `Quad` build poses; include explicitly |
| [`scosdk/ui.hpp`](../include/scosdk/ui.hpp) | `Ui`: tabs, overlays, badges and hotkeys (the host service `sco.ui`, [`sco_ui.h`](../include/sco_ui.h)); not in `scosdk.hpp`, include it when you use UI |
| [`scosdk/game/actors.hpp`](../include/scosdk/game/actors.hpp) | `sco::sdk::game::Actors`: `LocalPlayer`, `SpawnNpc`, `Despawn`, `Health`, `State` (game.actors 1.1; `Health`'s `max` is 0, `State` is `SCO_UNAVAILABLE` until `game.actors.state` is ready), `LastError`, `LastReadError` (the game pack's service `game.actors`, [`sc_actors.h`](../include/sc_actors.h); [game services](game-services.md)); not in `scosdk.hpp` |
| [`scosdk/game/world.hpp`](../include/scosdk/game/world.hpp) | `sco::sdk::game::World`: `Raycast(zone, from, dir, maxDist, hit)`, `Camera(pos, rot, zone)` (world frame; no field of view), `LastError` (the game pack's service `game.world`, [`sc_world.h`](../include/sc_world.h); [API](api-v1.md#gameworld-11-game-pack)); not in `scosdk.hpp` |
| [`scosdk/game/input.hpp`](../include/scosdk/game/input.hpp) | `sco::sdk::game::InputRegistry`, `InputAction`: copied static action metadata by id or exact name (`game.input` 1.0; no input dispatch); [contract](game/input.md); not in `scosdk.hpp` |
| [`scosdk/game/events.hpp`](../include/scosdk/game/events.hpp) | `sco::sdk::game::OnPlayerSpawned`, `OnPlayerDied`, `OnActorDied`, `OnZoneChanged`: `Plugin::Subscribe` helpers for the game pack's bus events ([`sc_game_events.h`](../include/sc_game_events.h); [game services](game-services.md#events)) that hand your function a copy of the payload and drop one shorter than the struct; not in `scosdk.hpp` |
| [`scosdk/game/entities.hpp`](../include/scosdk/game/entities.hpp) | `sco::sdk::game::Entities`: `Alive`, `ClassOf`, `GetTransform`, `SetTransform`, `Spawn`, `Despawn`, `Keep` (1.1), `Watch`, `Unwatch`, `QueryRadius`, `LastError`, `LastReadError` (the game service `game.entities`, [`sc_entities.h`](../include/sc_entities.h); [API](api-v1.md#gameentities-12-game-pack)); not in `scosdk.hpp` |
| [`scosdk/content.hpp`](../include/scosdk/content.hpp) | `sco::sdk::Content`: guarded access to the host service `sco.content` ([`sco_content.h`](../include/sco_content.h)); not in `scosdk.hpp` |
| [`scosdk/diagnostics_publisher.hpp`](../include/scosdk/diagnostics_publisher.hpp) | `sco::sdk::DiagnosticsPublisher`: guarded access to `sco.diagnostics.publisher` ([`sco_diagnostics_publisher.h`](../include/sco_diagnostics_publisher.h); [diagnostics sources](diagnostics-sources.md)); not in `scosdk.hpp` |
| [`scosdk/game/asop_selection.hpp`](../include/scosdk/game/asop_selection.hpp) | `sco::sdk::game::AsopSelection`: the game service `game.asop.selection` ([`sc_asop_selection.h`](../include/sc_asop_selection.h); [ASOP selection](game/asop-selection.md)); not in `scosdk.hpp` |
| [`scosdk/game/audio.hpp`](../include/scosdk/game/audio.hpp) | `sco::sdk::game::Audio`: the game service `game.audio` ([`sc_audio.h`](../include/sc_audio.h); [audio](game/audio.md)); not in `scosdk.hpp` |
| [`scosdk/game/container_contents.hpp`](../include/scosdk/game/container_contents.hpp) | `sco::sdk::game::ContainerContents`: the game service `game.inventory.contents` ([`sc_container_contents.h`](../include/sc_container_contents.h); [container contents](game/container-contents.md)); not in `scosdk.hpp` |
| [`scosdk/game/cvars.hpp`](../include/scosdk/game/cvars.hpp), [`cvars_write.hpp`](../include/scosdk/game/cvars_write.hpp) | `scosdk::game::Cvars` and `CvarsWrite` (note the namespace): the game services `game.cvars` and `game.cvars_write` ([`sc_cvars.h`](../include/sc_cvars.h), [`sc_cvars_write.h`](../include/sc_cvars_write.h); [cvars](game/cvars.md)); not in `scosdk.hpp` |
| [`scosdk/game/economy.hpp`](../include/scosdk/game/economy.hpp) | `sco::sdk::game::Economy`: the game service `game.economy` ([`sc_economy.h`](../include/sc_economy.h); [game status](game/status.md)); not in `scosdk.hpp` |
| [`scosdk/game/gamerules.hpp`](../include/scosdk/game/gamerules.hpp) | `sco::sdk::game::GameRules`: read-only copy of the server's game rules (the game service `game.gamerules`, [`sc_gamerules.h`](../include/sc_gamerules.h); [API](api-v1.md#gamegamerules-10-game-pack)); not in `scosdk.hpp` |
| [`scosdk/game/hangar.hpp`](../include/scosdk/game/hangar.hpp) | `sco::sdk::game::Hangar`: lift requests and ATC cancel (the game service `game.hangar`, [`sc_hangar.h`](../include/sc_hangar.h); [hangar](game/hangar.md)); not in `scosdk.hpp` |
| [`scosdk/game/inventory_layout.hpp`](../include/scosdk/game/inventory_layout.hpp) | `sco::sdk::game::InventoryLayout`: the copied logical layout of the 1.2 `game.inventory` table ([`sc_inventory.h`](../include/sc_inventory.h); [inventory](game/inventory.md)); not in `scosdk.hpp` |
| [`scosdk/game/loadout.hpp`](../include/scosdk/game/loadout.hpp) | `sco::sdk::game::Loadout`: synchronous `apply` and async `submit` / `status` / `cancel` (the game service `game.loadout`, [`sc_loadout.h`](../include/sc_loadout.h); [API](api-v1.md#gameloadout-13-game-pack)); not in `scosdk.hpp` |
| [`scosdk/game/missions.hpp`](../include/scosdk/game/missions.hpp) | `sco::sdk::game::Missions`: the game service `game.missions` ([`sc_missions.h`](../include/sc_missions.h); [game status](game/status.md)); not in `scosdk.hpp` |
| [`scosdk/game/prefabs.hpp`](../include/scosdk/game/prefabs.hpp) | `sco::sdk::game::Prefabs`: the game service `game.prefabs` ([`sc_prefabs.h`](../include/sc_prefabs.h); [design](design/prefabs.md)); not in `scosdk.hpp` |
| [`scosdk/game/reputation.hpp`](../include/scosdk/game/reputation.hpp) | `sco::sdk::game::Reputation`: read-only reputation checks (the game service `game.reputation`, [`sc_reputation.h`](../include/sc_reputation.h); [reputation](game/reputation.md)); not in `scosdk.hpp` |
| [`scosdk/game/world_control.hpp`](../include/scosdk/game/world_control.hpp) | `sco::sdk::game::WorldControl`: filtered rays and the camera lease (the game service `game.world.control`, [`sc_world_control.h`](../include/sc_world_control.h); [design](design/world-control.md)); not in `scosdk.hpp` |
| [`scosdk/scosdk.hpp`](../include/scosdk/scosdk.hpp) | Core `plugin.hpp`, `command.hpp`, `service.hpp`, `raw.hpp` only; include the optional headers above explicitly |

Put the SDK's `include/` folder on the include path; the headers find `sco_api.h` there.

## A plugin

```cpp
#include "scosdk/scosdk.hpp"

class Hello : public sco::sdk::Plugin {
public:
    sco_result OnLoad() override {
        using namespace sco::sdk;
        sco_result r = CommandBuilder(*this, "hello.wave")
                           .Title("Wave")
                           .Arg<const char*>("name", "Who to wave at")
                           .Handle([](const Args& args, Reply& reply) {
                               reply.Printf("Hello, %s", args.String(0));
                               return SCO_OK;
                           })
                           .Register();
        if (r != SCO_OK) return r;
        tick_ = Subscribe("tick", [this](const void*) { ++ticks_; });
        Info("loaded on %s", Api()->host_version());
        return tick_ ? SCO_OK : tick_.Result();
    }

private:
    sco::sdk::Subscription tick_;
    unsigned ticks_ = 0;
};

SCO_PLUGIN(Hello, "hello", "1.0.0", "you");
```

[`sdk/examples/cpp_hello`](../sdk/examples/cpp_hello/cpp_hello.cpp) is the complete example: two commands, a subscription to `game.ready` and `tick`, and a service it publishes and looks up.

`SCO_PLUGIN(Class, "id", "version", "author")` emits `sco_plugin_query` (with this header's `SCO_API_MAJOR` / `SCO_API_MINOR`), `sco_plugin_load` (constructs `Class`, runs `OnLoad`) and `sco_plugin_unload` (runs `OnUnload`, releases the SDK's state, destroys the object). Use it once per DLL, at namespace scope; `id` must equal `plugin.ini`'s `id`. To run several `Plugin` objects in one binary (tests do), call `sco::sdk::LoadPlugin(plugin, api, self)` and `sco::sdk::UnloadPlugin(plugin)` yourself.

## Plugin

| Member | Does |
|---|---|
| `virtual sco_result OnLoad()` | Called from `sco_plugin_load`, on the game thread. Anything but `SCO_OK` unloads the plugin; `OnUnload` is not called, but the SDK still releases what was registered |
| `virtual void OnUnload()` | Called from `sco_plugin_unload`, on the game thread, before the SDK releases its state. Stop your own threads here |
| `Api()`, `Self()` | The host's table and this plugin's handle; valid from `OnLoad` until `OnUnload` returns |
| `ApiCovers(offsetof(sco_api, f))` | True when the host's table has function `f` (the `api->size` check) |
| `Log(level, fmt, ...)`, `Info`, `Warn`, `Error`, `Status` | printf formats into a 256-byte buffer (longer is cut). gcc and clang check the format; pass other text as `Info("%s", text)` |
| `Has(capability)` | `api->has(capability) != 0` |
| `RunOnGameThread(std::function<void()>)` | Queues the task; see [Lifetimes](#lifetimes) |
| `Subscribe(event, std::function<void(const void* data)>)` | Returns a `Subscription`; see [Lifetimes](#lifetimes) |
| `Invoke(name, {args...}, &reply)` | Runs a command. From the game thread it runs now and fills `reply`; from another thread it is queued, returns `SCO_OK`, and the reply is lost |
| `InvokeAsync(name, {args...}, done)` | Runs a command with completion on the game thread; see the completion rules below |

`MakeArg(3)`, `MakeArg(2.5)`, `MakeArg("Ada")` and `MakeArg(true)` build the `sco_arg` values for `Invoke`.

On the game thread, a dispatched `InvokeAsync` calls `done(result, reply)` before returning the same command result, including a non-`SCO_OK` result, unless the calling plugin has been released. Pre-dispatch failures (validation, allocation or runtime admission) do not call `done`. From another thread, `SCO_OK` means queued; a non-`SCO_OK` return means nothing was queued and `done` will not run. A queued call dropped when the calling plugin unloads has no completion callback.

## Commands

`CommandBuilder(plugin, "id.name")` collects the command: `.Title`, `.Help`, `.Capability`, `.Arg<T>(name, help)` with `T` one of `int64_t`, `double`, `const char*` or `bool`, and `.Handle(fn)`. `Register()` returns the host's answer. The title defaults to the name.

The handler is `sco_result(const Args&, Reply&)`. `Args` reads by index: `Int(i)`, `Float(i)`, `String(i)`, `Bool(i)` (and `Count()`, `Type(i)`). The host has already checked the count and types against the `Arg<T>` list; a wrong index or type returns the fallback (`0`, `0.0`, `""`, `false`), never throws. `Reply` writes the reply: `Printf(fmt, ...)` or `Set(text)`, cut at the host's buffer (256 bytes with the NUL).

## Services

A service table is a C struct of function pointers that starts with `uint32_t size`; `Provide` and `ServiceRef` refuse to compile for anything else.

```cpp
struct greeter_v1 { uint32_t size; int (*greet)(const char* who, char* out, uint32_t n); };
static const greeter_v1 kGreeter = { sizeof(greeter_v1), Greet };
sco::sdk::Provide(*this, "hello.greeter", sco::sdk::ServiceVersion(1, 0), &kGreeter);

sco::sdk::ServiceRef<greeter_v1> g;                       // in another plugin
if (g.Query(*this, "hello.greeter", sco::sdk::ServiceVersion(1, 0)) == SCO_OK &&
    sco::sdk::HasMember(g, &greeter_v1::greet) && g->greet)
    g->greet(...);
```

- `Query` answers like `query_service` (`SCO_OK`, `SCO_UNAVAILABLE` for another major or an older version, `SCO_NOT_FOUND`) and `SCO_UNAVAILABLE` on a 1.0 host. The ref is empty unless `SCO_OK`; check it (`if (g)`) before `->`.
- `HasMember(ref, &T::field)` checks that the provider's `size` covers `field`; also check the function pointer for null before calling it.
- `Release(plugin, name)` stops new lookup of that service; the host withdraws the rest at unload. It does not revoke cached pointers or wait for calls through them.
- With a host table, `Provide`, `Release`, and `Query` return `SCO_UNAVAILABLE` if it does not cover the corresponding function or the function pointer is null; otherwise they return the host's result. A null host table gives `SCO_BAD_ARG`.
- `ServiceRef` is a borrowed pointer, not a lease. What keeps a provided table valid is in [Lifetimes](#lifetimes) and the [plugin rules](../sdk/docs/plugin-rules.md#native-trust-and-supported-usage).
- Entity ids, never pointers: a service that deals with game objects takes and returns entity and zone ids (opaque `uint64_t` values, as the game's are), resolves them on every call on the game thread, and answers `SCO_NOT_FOUND` or `SCO_UNAVAILABLE` once the entity has streamed out. Never return a pointer into the game: objects stream out and a stored pointer dangles. See [the API rule](api-v1.md#services-11).
- Zone ids (`zone_id`, as in [`teleport.spatial`](api-v1.md#game-pack-services)) are volatile streaming handles: the same place gets another id after it streams out and back in. Anything you persist or send keeps the zone name string plus `double` x, y, z in that zone, never the raw id; resolve the name back to an id when you need it.

`sco::sdk::LocalEndpoint` queries [`sco.local_endpoint` 1.0](api-v1.md#scolocal_endpoint-10)
with `Open(plugin)` or `Open(api, self)`. The wrapper checks each member before
calling it; check each `sco_result`. `Open` does not grant access.
`Attach(port, endpoint)` consumes the trusted host's exact loopback-port grant
on success. `Send(endpoint, bytes)` and `Receive(endpoint, buffer, received)`
take byte spans. A successful send means queued only; a short receive returns
`SCO_TOO_MANY` and the required size in `received` without consuming the datagram.
`Poll(endpoint, receipt)` and `Close(endpoint, receipt)` copy counts on success,
not peer identity, readiness or application acknowledgment. Unlike `Net`, this
wrapper does not use the authenticated private session. There is no RAII
endpoint handle: close explicitly when done. The host also closes on
revocation, owner release or stop. Never retain an endpoint past its owner load.

## Raw handlers

`RegisterRaw<In, Out>(plugin, name, capability, fn)` registers a handler `sco_result(const In&, Out&)` (`sco_result(Out&)` for `In = void`); `InvokeRaw(plugin, name, in, out)` calls one. `In` and `Out` must be trivially copyable. The SDK does the size handshake from [Raw handlers](api-v1.md#raw-handlers-11):

- Input must be exactly `sizeof(In)` bytes (none for `void`); otherwise `SCO_BAD_ARG` and the handler isn't called.
- A caller whose buffer is smaller than `sizeof(Out)`, or who passes none, gets `SCO_TOO_MANY` and the size needed. `InvokeRaw`'s optional `uint32_t* size` reports it.
- `InvokeRaw` writes `out` only on `SCO_OK`, and answers `SCO_BAD_ARG` if the handler wrote a size other than `sizeof(Out)` (the two sides disagree about the struct).

For variable-size data use `RegisterRawBytes` and `InvokeRawBytes` with `std::span<const std::byte>` in and `std::span<std::byte>` out; the handler sets `written` to the bytes written, or to the bytes needed with `SCO_TOO_MANY`. Raw calls run on the game thread only (`SCO_WRONG_THREAD` elsewhere).

Registration and invocation return `SCO_UNAVAILABLE` when the host table does not cover the corresponding function or its pointer is null. `InvokeRawBytes` sets `written` to zero in that case.

## Storage

`sco::sdk::Storage` wraps the host service [`sco.storage`](storage.md): per-plugin key-value and SQL. `Open(*this)` queries it once; a host service outlives every plugin, so keep the `Storage` for the plugin's life.

```cpp
#include "scosdk/storage.hpp"

sco::sdk::Storage store;
if (store.Open(*this) == SCO_OK) {
    store.Put("spots.home", spot);                       // trivially copyable: stored as its bytes
    Spot back{};
    store.Get("spots.home", back);                       // SCO_BAD_ARG if the stored size differs
    std::string name;
    store.Get("player.name", name);                      // any size; the handshake is done here
    sco::sdk::StorageTransaction tx(store);              // rolled back unless committed
    store.Exec("INSERT INTO visits VALUES (?, ?)", { sco::sdk::SqlText("Lorville"), sco::sdk::SqlInt(1) });
    tx.Commit();
    for (auto c = store.Query("SELECT place FROM visits"); c.Next() == SCO_OK;) { std::string p; c.Text(0, p); }
}
```

- Every call is `noexcept` and answers `sco_result` (out of memory is `SCO_TOO_MANY`); `LastError()` has the message of the last failure.
- `StorageCursor` is move-only and closes its cursor on destruction; `Int`, `Float`, `Text`, `Blob` and `Value` read the current row. `Keys(prefix, out)` lists keys in byte order.
- The transaction is the plugin's, not the thread's ([Storage § Threads](storage.md#threads)).

## Storage metadata

Since SDK 2.4.1, `scosdk/storage_metadata.hpp` wraps the separate
[`sco.storage.metadata` 2.0](storage-metadata.md) service. It [`sco.storage.metadata` 2.0](storage-metadata.md)
inspects only this plugin's already opened database; it never opens one.

```cpp
#include "scosdk/storage_metadata.hpp"

sco::sdk::StorageMetadata metadata;
if (metadata.Open(*this) == SCO_OK) {
    sco_storage_owner_info owner{};
    if (metadata.OwnerInfo(owner) == SCO_OK) { /* copied counts and generation */ }
    std::string name;
    sco_storage_table_info table{};
    sco_result r = metadata.NextTable(nullptr, name, table); // first ordinary table
    if (r == SCO_OK) {
        uint64_t rows = 0;
        r = metadata.RowCount(name.c_str(), rows);
    } // SCO_NOT_FOUND from NextTable means end of iteration
    sco_storage_quota_info quota{};
    r = metadata.QuotaInfo(quota);
}
```

`NextTable` accepts the previous name as its cursor and copies the next name and
column count. All four methods return `sco_result`, guard the complete member
extent and non-null pointer, and leave outputs unchanged on failure. `Open` maps a
missing or null table to `SCO_UNAVAILABLE`; a short/null member is also unavailable.
The wrapper borrows the service and plugin handle for the loaded owner; do not use
it after unload. Counts are budget-limited interval observations, not a transaction;
excluded schema objects and quota semantics are described in the linked contract.

## DataCore

`sco::sdk::DataCore` wraps the host service [`sco.datacore`](datacore.md#the-scodatacore-service): DataCore overrides from code. The product must publish it (`Open` answers `SCO_NOT_FOUND` otherwise). After the game's DataCore load (the usual case: plugins load after it), a committed patch is saved and applies from the next launch.

```cpp
#include "scosdk/datacore.hpp"

sco::sdk::DataCore dc;
if (dc.Open(*this) == SCO_OK) {
    sco::sdk::DataCorePatch p = dc.Begin();                     // dc.Begin(SCO_DC_NON_ATOMIC): one by one
    p.Set("ShipA", "speed", 2.5);                                // double, integers (signed: INT, unsigned: UINT), bool,
    p.Set("ShipA", "kind", sco::sdk::DataCoreEnum{ "Small" });   // string, DataCoreGuid, DataCoreEnum, nullptr, an instance
    sco::sdk::DataCoreInstance part = p.AddInstance("Part", "PartX");
    p.Set(part.Ref(), "weight", 3.25);                           // Ref(): "@<id>", the instance's own fields
    p.Append("ShipA", "parts", part);
    sco::sdk::DataCoreInstance c = p.AddRecord("Ship", "ShipC", "ShipA");  // a new record cloned from ShipA (sco.datacore 1.1)
    p.Set("ShipB", "maker", sco::sdk::DataCoreRef{ "ShipC" });   // later operations name it; c.Ref() is its root
    if (p.Commit() == SCO_OK) { /* after datacore.applied: p.Reports() */ }
}
```

- `DataCorePatch` is move-only and discards its patch on destruction unless committed. Keep it to read `Reports()` (one `sco_dc_report` per operation, then the patch's).
- Every call is `noexcept` and answers `sco_result`; `AddInstance` returns a `DataCoreInstance` with its own `Result()`. `AddRecord(type, name, cloneRecord, guid = "", filePath = "")` returns a `DataCoreInstance` too, the new record's root (empty `guid`: a stable one derived from the plugin id and name; empty `filePath`: `libs/foundry/records/sco/<plugin id>/<name>.xml`); its `Result()` is `SCO_UNAVAILABLE` on a sco.datacore 1.0 host, and `dc.AddRecordSupported()` says beforehand. `DataCoreRef{ "Record" }` sets a reference field.
- Results arrive with the event `datacore.applied` (`Subscribe`; data: `sco_dc_applied`).

## Renderer-neutral widgets

`scosdk/widgets.hpp` (include explicitly, not through the umbrella) provides
`sco::sdk::Widgets` over `sco.widgets`. `Open(api, self)` or `Open(plugin)`
discovers it; `SetPanel(id, title, nodes, count, fn, ctx)` atomically replaces a
complete copied tree and `RemovePanel(id)` ends callbacks. Each method checks the
full member extent and NULL function pointer. The object overload borrows an
`OnEvent(const char*, const sco_widget_event&)` receiver and catches exceptions
before they cross the C ABI. All methods/events are game-thread only.
See [widget contract](design/widgets.md) and the
[renderer-free example](../sdk/examples/widgets/widgets.c). This route has no
ImGui types or link requirement.

Since SDK 2.4.1, `SetPanelTagged` and `UpdateNodesTagged` send the 1.4 callback tags. Both
helpers take `sco_widget_node_1_2` arrays and negotiate service 1.4, guard the
complete capabilities and mutation members and their non-null pointers, and
require `SCO_WIDGETS_FEATURE_STABLE_TAGS`, `SCO_WIDGETS_FEATURE_EVENT_TAG` and
a usable maximum tag length before mutation. A missing, short, null or
unsupported provider cannot provide the tagged-event guarantee; check every
returned `sco_result`. Raw `SetPanel` with an extended stride does not perform
this feature check and success alone does not guarantee tagged callbacks.

In tagged-event mode the canonical target tag (or null for an untagged node) appears in the 48-byte `sco_widget_event_1_4`. Before casting the base event reference or pointer, check `event.size >= sizeof(sco_widget_event_1_4)` (or `event->size` in a C callback). The event, tag, text and panel ID are borrowed only during the callback, including reentrant changes; copy anything needed later. Numeric node IDs still route events. When tagged mode turns on and off: [UI: 1.4 callback tags](ui.md#scowidgets-14-canonical-callback-tags). See also the [widget guide](../sdk/docs/widgets.md#canonical-callback-tags-14).

`scosdk/menu_builder.hpp` adds `scosdk::PanelBuilder`: nest `Row` / `Column` bodies,
then `Build()` and `PanelTree::Submit(widgets, id, title)`. A returned `WidgetRef`
supports `.Disabled()`, `.Password()`, `.Tooltip(const char*)`,
`.Severity(uint32_t)` (`SCO_WIDGET_SEVERITY_*`) and `.Paging(first_row, visible_rows)`
(LIST/TABLE only). No extended attribute means unchanged 80-byte 1.0 nodes; any
extended attribute opts into 104-byte 1.1 nodes. `Submit` requires the full
`capabilities` member extent and a non-NULL pointer to send 1.1; otherwise it
falls back to 1.0 nodes, dropping only the extended attributes. `Nodes()` must be
paired with `Count()` and `Stride()` for direct submission; use `Find(id)` rather
than indexing the base pointer when nodes are extended. Keep the tree and bound
variables alive until replacement/removal. See [the builder cookbook](ui.md#cookbook-declarative-c-panels-scosdkmenu_builderhpp).

## UI

The following `Ui` draw-context route remains supported and host-renderer-specific;
it is not the retained `Widgets` API.

`sco::sdk::Ui` wraps the host service [`sco.ui`](ui.md): tabs and overlays the product draws through your draw function, badges, and hotkeys bound to commands. Keep the `Ui` for the plugin's life.

```cpp
#include "scosdk/ui.hpp"

struct Panel { void Draw(void* frame) { /* the product's frame context (sc-offline: ImGui) */ } };
static Panel g_panel;

sco::sdk::Ui ui;
if (ui.Open(*this) == SCO_OK) {
    ui.AddTab("hello.main", "Hello", 100, g_panel);     // or (id, title, order, draw_fn, ctx)
    ui.SetBadge("hello.main", "3");
    if (ui.BindHotkey("ctrl+alt+h", "hello.wave", { sco::sdk::MakeArg("Pilot") }) != SCO_OK)
        Warn("hotkey: %s", ui.LastError().c_str());   // "ctrl+alt+h is bound by 'other' to other.cmd"
}
```

- The object passed to `AddTab` / `AddOverlay` is borrowed until `RemoveTab` / `RemoveOverlay` or unload; an exception from its `Draw` is caught and dropped.
- Draws run on the game thread; registration and hotkeys work from any thread ([UI § Threads](ui.md#threads)).

## Settings

`sco::sdk::Settings` reads the `[settings]` your `plugin.ini` declares ([format](plugins.md#typed-settings-settings)), through the host service [`sco.settings`](api-v1.md#scosettings-10). It is read-only; the player changes values in the product's menu.

```cpp
#include "scosdk/settings.hpp"

sco::sdk::Settings settings;
if (settings.Open(*this) == SCO_OK) {
    int64_t speed = settings.Int("speed", 5);               // the value, or the fallback if the call fails
    std::string mode = settings.String("mode", "normal");   // an enum's choice
    double fov;
    if (settings.GetFloat("fov", fov) != SCO_OK) Warn("fov: %s", settings.LastError().c_str());
}
// React to a change: subscribe to the event "settings.changed" (SCO_SETTINGS_CHANGED_EVENT)
//   if (const sco_settings_changed* c = sco::sdk::AsSettingsChanged(data)) { /* c->plugin, c->name */ }
```

`GetBool` / `GetInt` / `GetFloat` / `GetString` answer `SCO_NOT_FOUND` (not declared) or `SCO_BAD_ARG` (another type) and leave the out value alone; `Bool` / `Int` / `Float` / `String` return a fallback instead. Every call is `noexcept`.

## Lifetimes

The SDK owns every callable you hand it (command and raw handlers, event handlers, tasks, `done` callbacks) and the strings a command keeps. The `ctx` it gives the host for each is an id, not a pointer: the callable sits in a registry, and the trampoline looks the id up on every call. When the plugin unloads, `UnloadPlugin` removes every entry, so a call the host makes later (or never makes) finds nothing instead of freed memory, and nothing leaks.

| What | Lives until |
|---|---|
| A command or raw handler | The plugin unloads |
| A task (`RunOnGameThread`) | It runs, then it is freed. A task still queued at unload is dropped and never runs: don't rely on one to save state |
| A `done` callback (`InvokeAsync`) | It runs. A call still queued at unload is dropped and `done` is not called |
| An event handler | Its `Subscription` is destroyed or `Reset`, or the plugin unloads |
| A service table | Yours: keep the table and backing state valid until provider-coordinated quiescence; absent that, retain them for the admitted host session. `Release` only stops new lookup (see [Services](#services)) |

`Subscription` is a move-only handle. The SDK keeps one host subscription per event and multiplexes your handlers over it (the host keys a subscription by plugin, event and function, so it can't hold two for one event). Destroying the handle or calling `Reset()` removes the handler; when the last handler for an event goes, the host subscription goes too.

- From the game thread (a tick, a command, a task, or the handler itself), the handler never runs again once `Reset` returns.
- From another thread a call already running on the game thread may still finish. It keeps its own reference to the handler, so the SDK frees nothing under it, but anything your handler captured by reference must outlive that call: this is the [Freeing ctx](api-v1.md#freeing-ctx) rule.
- A handle still alive when the plugin unloads is detached by the unload and does nothing afterwards, from any thread. A `Subscription` member of your plugin class is the normal way to hold one.

## The exception boundary

Every function in `scosdk/` is `noexcept`. An exception that escapes your code is caught where the host called in and logged as `[<id>] error: exception in <where>: <what>` (`unknown exception` for a non-`std::exception`):

| Escapes from | Becomes |
|---|---|
| The plugin's constructor or `OnLoad` | `sco_plugin_load` returns `SCO_FAILED`; the SDK releases what `OnLoad` registered and the host unloads the plugin |
| A command handler | `SCO_FAILED`, with `<name> failed: <what>` as the reply |
| A raw handler | `SCO_FAILED`, no output |
| An event handler, a task, a `done` callback, `OnUnload` | Logged; the dispatch goes on with the next handler |

An allocation failure inside the SDK answers `SCO_TOO_MANY`. A crash (an access violation) is not an exception: the host's crash guard handles it as for any native plugin.

## Threads

The [threading rules](api-v1.md#threading) are the host's. `RunOnGameThread`, `Subscribe`, `Subscription::Reset`, `Invoke`, `InvokeAsync`, `CommandBuilder::Register`, `Provide`, `Release`, `ServiceRef::Query` and `RegisterRaw` work from any thread; handlers, tasks and `done` callbacks run on the game thread; `InvokeRaw` is game thread only. `OnLoad` and `OnUnload` run on the game thread, and once `OnUnload` has returned no thread may call into the plugin object.

## Building

`sco_add_plugin` in `cmake/sco-plugin.cmake` builds `.cpp` sources as C++20 with hidden visibility (only the three exports are visible), the static C runtime, and `/W4 /WX` on MSVC or `-Wall -Wextra -Wpedantic -Werror` elsewhere. Enable C++ in your project:

```cmake
project(my_plugin CXX)
include("${SCO_SDK}/cmake/sco-plugin.cmake")
sco_add_plugin(my_plugin SOURCES plugin.cpp INI plugin.ini)
```

Visual Studio 2019 16.11 or newer (`/std:c++20`), clang 14 or gcc 11 or newer. `sco-plugin-check` checks a C++ plugin like a C one. sco-core's own tests: [`tests/test_sdk.cpp`](../tests/test_sdk.cpp) loads two SDK plugins through the real host table under ASan+UBSan and ThreadSanitizer, and the SDK zip's CI builds and checks `cpp_hello` with MSVC on Windows and with gcc on Linux.
