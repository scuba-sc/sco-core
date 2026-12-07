# Plugin API v1 reference (`sco_api.h`)

Version 1.1, released in `sdk-v1.1.0`. This is the plain-C interface a plugin uses to talk to its host (sc-offline). It is the only header a plugin includes; the C++ headers in `include/sco/` are internal and are not part of it.

**Status: stable.** Since `sdk-v1.1.0` the header, this page and [`tests/abi_v1.c`](../tests/abi_v1.c) only grow: version 1 adds fields and functions at the end of structs and never changes what was released (see [Compatibility](#compatibility)). sco-core implements the table ([`sco::host::BuildApi`](api.md#scohosth-the-hosts-sco_api-table)) and the loader ([Plugins](plugins.md)); sc-offline hosts it.

Plugins are native DLLs and run with the game's full rights. Only install plugins you trust. sco-core is GPL-3.0-only; the project expects plugins that include its headers or compile its SDK sources to be distributed under GPL-3.0-compatible terms. Whether the GPL applies to a particular plugin depends on how it is built and on applicable law. No linking exception is granted.

## Contents

- [Service contract catalogue](contracts.md) — every public table method and plugin entrypoint, with sizes, ownership, threading, failures and cancellation
- [Rules](#rules)
- [Versions and export macro](#versions-and-export-macro)
- [Results and log levels](#results-and-log-levels)
- [The plugin's exports](#the-plugins-exports)
- [The host's table: `sco_api`](#the-hosts-table-sco_api)
- [Commands](#commands)
- [Events](#events)
- [Capabilities](#capabilities)
- [Services (1.1)](#services-11)
- [Host-owned services](#host-owned-services), including [`sco.settings` 1.0](#scosettings-10), [`sco.local_endpoint` 1.0](#scolocal_endpoint-10) and [Host commands](#host-commands)
- [Game pack services](#game-pack-services): [`teleport.spatial`](#teleportspatial-10-game-pack), [`spawn.entities`](#spawnentities-12-game-pack), [`game.actors`](#gameactors-11-game-pack), [`game.vehicles`](#gamevehicles-10-game-pack), [`game.creative`](#gamecreative-10-game-pack), [`game.world`](#gameworld-11-game-pack), [spatial and relocation](#spatial-and-relocation-tables-game-pack), [`game.*` events](#game-events-game-pack), [prefabs, world control and owned removal](#prefabs-world-control-and-owned-removal), [`game.entities`](#gameentities-12-game-pack), [`game.gamerules`](#gamegamerules-10-game-pack), [`game.build`](#gamebuild-10-game-pack), [`game.inventory`](#gameinventory-10-game-pack), [`game.loadout`](#gameloadout-13-game-pack)
- [Raw handlers (1.1)](#raw-handlers-11)
- [Threading](#threading)
- [Compatibility](#compatibility)
- [Renderer-neutral widget service](#renderer-neutral-widget-service)
- [ABI freeze](#abi-freeze)
- [Layout](#layout)

## Rules

- Plain C with `extern "C"`. No C++ types, no exceptions and no varargs cross the boundary; each side formats its own strings.
- `sco_api`, `sco_command` and `sco_plugin_info` start with `uint32_t size`, set to `sizeof` of the struct as that side was built. The host reads only the fields the plugin's `size` covers; a plugin calls only the functions the host's `size` covers.
- `sco_arg_def` arrays are read with the stride in `sco_command.arg_def_size`, so `sco_arg_def` can grow in a later minor. `sco_arg` is frozen for major 1: its 8-byte union already holds every argument type.
- Every enum is 4 bytes. Each has a `_FORCE32` member that pins the size; never pass it.
- Pointers handed to a plugin are valid for the duration of the call unless this page says otherwise.
- Strings are UTF-8 and NUL-terminated.
- Calls that can fail return `sco_result`. Nothing throws. A fault in game code reached from a call comes back as `SCO_CRASHED`.
- 64-bit only. The target is x64 Windows (MSVC or clang-cl); the host tests build the same layout on 64-bit macOS and Linux.

## Versions and export macro

| Name | Value | Meaning |
|---|---|---|
| `SCO_API_MAJOR` | `1` | Changes only for a break. The host refuses a plugin with a different major |
| `SCO_API_MINOR` | `1` | Grows when functions or fields are added at the end. The host refuses a plugin built for a newer minor than its own |
| `SCO_PLUGIN_TARGET_API_MINOR` | `SCO_API_MINOR` by default | The minimum minor a native plugin declares. Define it before including the SDK headers; a value above `SCO_API_MINOR` is a compile-time error |
| `SCO_EXPORT` | `__declspec(dllexport)` on Windows, default visibility on gcc/clang | Put on the three plugin exports |

## Results and log levels

```c
typedef enum sco_result {
    SCO_OK = 0, SCO_UNAVAILABLE = 1, SCO_NOT_FOUND = 2, SCO_BAD_ARG = 3,
    SCO_CRASHED = 4, SCO_WRONG_THREAD = 5, SCO_TOO_MANY = 6,
    SCO_FAILED = 7   /* 1.1 */
} sco_result;

typedef enum sco_log_level { SCO_LOG_INFO = 0, SCO_LOG_WARN = 1, SCO_LOG_ERROR = 2 } sco_log_level;
```

| Result | Means |
|---|---|
| `SCO_OK` | Done |
| `SCO_UNAVAILABLE` | The capability the call needs is missing on this game build |
| `SCO_NOT_FOUND` | Unknown command, or nothing to unsubscribe |
| `SCO_BAD_ARG` | A NULL where a value is needed, a bad name, or arguments that don't match the command's definition |
| `SCO_CRASHED` | The call faulted inside game or plugin code; the host survived |
| `SCO_WRONG_THREAD` | Called from a thread the function doesn't allow |
| `SCO_TOO_MANY` | A queue or table is full |
| `SCO_FAILED` | 1.1. The command or service ran but couldn't do its job (no saved spot, a file it couldn't write); the reply says why. A command built for 1.0 answers `SCO_UNAVAILABLE` for this, so treat both as "didn't happen" |

## The plugin's exports

```c
typedef struct sco_plugin_info {
    uint32_t size;
    uint16_t api_major, api_minor;
    const char* name;
    const char* version;
    const char* author;
} sco_plugin_info;

SCO_EXPORT const sco_plugin_info* sco_plugin_query(void);
SCO_EXPORT sco_result sco_plugin_load(const sco_api* api, sco_plugin* self);
SCO_EXPORT void       sco_plugin_unload(void);
```

| Field | Set to |
|---|---|
| `size` | `sizeof(sco_plugin_info)` |
| `api_major`, `api_minor` | `SCO_API_MAJOR`, `SCO_PLUGIN_TARGET_API_MINOR`. Use the target macro when writing your own native export; C++ `SCO_PLUGIN` stamps it automatically |
| `name` | Short lowercase name, `"hello"`. It prefixes the plugin's log lines, status messages and command names |
| `version` | `"1.0.0"` |
| `author` | Free text |

| Export | Called | Does |
|---|---|---|
| `sco_plugin_query` | First, before anything else | Returns the plugin's info. The pointer must stay valid until the DLL unloads; use a `static` |
| `sco_plugin_load` | Once, after the version check, on the game thread | `api` and `self` stay valid until `sco_plugin_unload`; keep both. Return `SCO_OK` to stay loaded; any other result rejects load. Ordinary rejection releases the owner; if a nested consumer obtained its table during load, backing state is retained without unload/resource hooks |
| `sco_plugin_unload` | Once, as the game shuts down | Last call into the plugin |

`sco_plugin` is opaque: the host's handle for one plugin. Pass `self` back to every call that takes it.

The header also declares `sco_plugin_query_fn`, `sco_plugin_load_fn` and `sco_plugin_unload_fn`, the pointer types a host loader casts `GetProcAddress` results to.

A minimal plugin:

```c
#include "sco_api.h"

static const sco_api* api;
static sco_plugin*    me;

static const sco_plugin_info info = {
    sizeof(sco_plugin_info), SCO_API_MAJOR, SCO_PLUGIN_TARGET_API_MINOR, "hello", "1.0.0", "you"
};

SCO_EXPORT const sco_plugin_info* sco_plugin_query(void) { return &info; }

SCO_EXPORT sco_result sco_plugin_load(const sco_api* a, sco_plugin* self) {
    api = a; me = self;
    api->status(me, "Hello from a plugin");
    return SCO_OK;
}

SCO_EXPORT void sco_plugin_unload(void) {}
```

## The host's table: `sco_api`

```c
typedef struct sco_api {
    uint32_t size;
    uint16_t major, minor;
    const char* (*host_version)(void);
    int        (*has)(const char* capability);
    sco_result (*run_on_game_thread)(sco_plugin* self, sco_task_fn fn, void* ctx);
    sco_result (*subscribe)(sco_plugin* self, const char* event, sco_event_fn fn, void* ctx);
    sco_result (*unsubscribe)(sco_plugin* self, const char* event, sco_event_fn fn);
    void       (*status)(sco_plugin* self, const char* message);
    void       (*log)(sco_plugin* self, sco_log_level level, const char* message);
    sco_result (*register_command)(sco_plugin* self, const sco_command* cmd);
    sco_result (*invoke)(sco_plugin* self, const char* name, const sco_arg* args, uint32_t nargs,
                         sco_invoke_done done, void* ctx);
    uint32_t   (*list_commands)(const sco_command** out, uint32_t max);
    /* 1.1 */
    sco_result (*provide_service)(sco_plugin* self, const char* name, uint32_t version, const void* vtable);
    sco_result (*query_service)(const char* name, uint32_t min_version, const void** out_vtable);
    sco_result (*release_service)(sco_plugin* self, const char* name);
    sco_result (*invoke_raw)(sco_plugin* self, const char* name, const void* in_bytes, uint32_t in_size,
                             void* out_bytes, uint32_t* inout_out_size);
    sco_result (*register_raw)(sco_plugin* self, const char* name, const char* capability,
                               sco_raw_fn fn, void* ctx);
} sco_api;

typedef sco_result (*sco_raw_fn)(const void* in, uint32_t in_size, void* out,
                                 uint32_t* inout_out_size, void* ctx);   /* 1.1 */

typedef void (*sco_task_fn)(void* ctx);
typedef void (*sco_event_fn)(const char* event, const void* data, void* ctx);
```

| Member | Thread | Does |
|---|---|---|
| `size` | | `sizeof(sco_api)` as the host was built. Check it before calling a function added after 1.0 |
| `major`, `minor` | | The host's API version |
| `host_version()` | Any | The host's name and version, `"sc-offline 0.8.0"`. Static string |
| `has(capability)` | Any | 1 if the capability is available on this game build, else 0 (unknown names too). See [Capabilities](#capabilities) |
| `run_on_game_thread(self, fn, ctx)` | Any | Queues `fn(ctx)` to run on the game thread at the next tick, in the order queued. Posting never fails for lack of room in a normal burst: the first 256 waiting tasks go into a fixed ring (no allocation), the rest into an overflow that keeps the same order. `SCO_TOO_MANY` only when 65,536 tasks are already waiting (a cap so a plugin posting in a loop can't use up the game's memory) or memory runs out; nothing is queued then |
| `subscribe(self, event, fn, ctx)` | Any | Calls `fn(event, data, ctx)` for each dispatch of `event`. Applies from the next dispatch |
| `unsubscribe(self, event, fn)` | Any | Removes the subscription for that `event` and `fn`; `SCO_NOT_FOUND` if there is none. Applies at once: a dispatch in progress won't call `fn` again. See [Freeing ctx](#freeing-ctx) |
| `status(self, message)` | Any | Shows `hello: message` on the status line |
| `log(self, level, message)` | Any | Writes `[hello] message` to `mod.log`, on one line: CR and LF in `message` become spaces (so do they in `status`) |
| `register_command(self, cmd)` | Any | Adds a command; see [Commands](#commands) |
| `invoke(self, name, args, nargs, done, ctx)` | Any | Runs a command; see [Commands](#commands) |
| `provide_service(self, name, version, vtable)` | Any | 1.1. Publishes a function table for other plugins; see [Services](#services-11) |
| `query_service(name, min_version, out_vtable)` | Any | 1.1. Finds a published table; see [Services](#services-11) |
| `release_service(self, name)` | Any | 1.1. Withdraws one of this plugin's services |
| `register_raw(self, name, capability, fn, ctx)` | Any | 1.1. Registers a raw handler: bytes in, bytes out; see [Raw handlers](#raw-handlers-11) |
| `invoke_raw(self, name, in, in_size, out, inout_out_size)` | Game | 1.1. Calls a raw handler now; see [Raw handlers](#raw-handlers-11) |
| `list_commands(out, max)` | Any | Writes up to `max` command pointers to `out` and returns the number of live commands. Call with `max = 0` to get the count. The pointers stay valid until their owner unloads (the host then reuses the slot, so keep the command name, not the pointer) |

## Commands

Features expose actions as named commands, sc-offline's own and plugins' alike.
Plugins can call `invoke`; a host or plugin may provide controls that invoke
commands, but registration alone does not create a product menu or command-entry
UI. The host decides which user-facing surfaces it provides.

```c
typedef enum sco_arg_type { SCO_ARG_INT = 0, SCO_ARG_FLOAT = 1, SCO_ARG_STRING = 2, SCO_ARG_BOOL = 3 } sco_arg_type;

typedef struct sco_arg {
    uint32_t type; uint32_t _pad;
    union { int64_t i; double f; const char* s; } v;
} sco_arg;

typedef struct sco_arg_def { const char* name; uint32_t type; uint32_t _pad; const char* help; } sco_arg_def;

typedef sco_result (*sco_command_fn)(const sco_arg* args, uint32_t nargs, void* ctx,
                                     char* reply, uint32_t reply_size);
typedef void       (*sco_invoke_done)(sco_result r, const char* reply, void* ctx);

typedef struct sco_command {
    uint32_t size; uint32_t _pad0;
    const char* name;
    const char* title;
    const char* help;
    const char* capability;
    const sco_arg_def* args; uint32_t nargs; uint32_t arg_def_size;
    sco_command_fn fn; void* ctx;
} sco_command;
```

`sco_arg.type` and `sco_arg_def.type` hold a `sco_arg_type`. Read the union member that matches: `i` for `SCO_ARG_INT` and `SCO_ARG_BOOL` (0 or 1; anything else is `SCO_BAD_ARG`), `f` for `SCO_ARG_FLOAT`, `s` for `SCO_ARG_STRING`. Set `_pad` fields to 0.

| `sco_command` field | Set to |
|---|---|
| `size` | `sizeof(sco_command)` |
| `name` | `<owner>.<action>`: `"spawn.ship"`, `"teleport.save"`, `"hello.wave"`. A plugin may only register names that start with its own `name` and a dot |
| `title` | A human-readable label, `"Spawn ship"` |
| `help` | One line of help, or NULL |
| `capability` | The `has()` name this command needs, or NULL for always available |
| `args`, `nargs` | The argument definitions, in order (at most 16) |
| `arg_def_size` | `sizeof(sco_arg_def)` |
| `fn`, `ctx` | Called as `fn(args, nargs, ctx, reply, reply_size)` |

Behavior:

- `register_command` copies `name` (63 bytes at most), `title` (63), `help` (255), `capability` (63) and the arg defs with their `name` (31) and `help` (127). Only `fn` and `ctx` must stay valid until the plugin unloads. `SCO_BAD_ARG` for a longer string, a duplicate name, a name outside the plugin's prefix, a reserved prefix (`sco`, `host`, `menu`, `game`) or a prefix another plugin or a host feature already uses. `SCO_TOO_MANY` when 512 commands are live (all plugins and host features together) or the host is out of memory; unloading a plugin frees its commands' slots, so any number of loads and unloads never runs out. The prefix is the plugin's `name`, which may not contain a dot.
- Commands run on the game thread. `invoke` from the game thread runs the command at once, calls `done` once before returning and returns the same result.
- From any other thread `invoke` copies the name and arguments, queues the call and returns `SCO_OK`; `done` then runs exactly once, on the game thread. Any other return (`SCO_BAD_ARG`, or `SCO_TOO_MANY` when the queue is full or memory runs out) means nothing was queued and `done` is never called. A call still queued when the calling plugin unloads is dropped, and `done` isn't called.
- Before calling `fn` the host checks the argument count and types (`SCO_BAD_ARG`) and the capability (`SCO_UNAVAILABLE`); `done` receives that result and `fn` isn't called.
- `fn` writes a short human message into `reply`, at most `reply_size` bytes including the NUL: `"Spawned Cutlass Black"`. A product may show it on a status line; `done` gets it as `reply`, valid only during the call.
- `done` may be NULL when the caller doesn't need the result.

There is no list query: a command reply is at most 255 characters, so return lists through a service or a raw handler.

## Events

| Event | When | `data` |
|---|---|---|
| `game.ready` | After the offline patches and the signature report, before the first tick | `NULL` |
| `tick` | Every main-thread tick (about 10 per second), on the game thread | `const uint32_t*`: milliseconds now |
| `game.exit` | When the game quits, before plugins unload. Best effort: a crash or a killed process never sends it, so don't rely on it to save data | `NULL` |

`data` is valid only during the callback.

### Freeing ctx

After `unsubscribe` the host never calls `fn(…, ctx)` again, but a call may already be running:

- On the game thread (in a tick callback, a task or a command, or inside `fn` itself), nothing else is running. Free `ctx` as soon as `unsubscribe` returns.
- On another thread, the game thread may be inside `fn(ctx)` right now. Call `run_on_game_thread` after `unsubscribe` returns and free `ctx` in that task. Tasks never run while a dispatch is in progress, so by then `fn` has returned.

## Capabilities

`has()` answers from sco-core's signature registry and sc-offline's feature readiness: one name per feature that logs `[+] ... ready` today, such as `"teleport"`, `"spawn.ship"`, `"console"`, `"outfits"` and `"contracts"`. Unknown names return 0. Plugins reach features through commands and, for game data, through the game pack's service tables ([below](#game-pack-services)); `has()` lets a plugin grey out its own UI and say why.

## Services (1.1)

A service is a C function table one plugin publishes for others to call directly, without
parsing a reply string. Before reading or calling each table method, check the table is
non-null, its size covers that entire member (`size >= offsetof(type, member) +
sizeof(table->member)`), and the method is non-null. A capability check does not replace
these checks; covering one member does not cover a later one. The table's layout is
the provider's contract; start it with a
`uint32_t size` like every struct here, so it can grow. Include `<stddef.h>` for
`offsetof` in the C examples below.

```c
static const my_spatial_v1 kTable = { sizeof(my_spatial_v1), get_position, set_position };
if (api->size >= offsetof(sco_api, provide_service) + sizeof(api->provide_service) && api->provide_service)
    api->provide_service(self, "nav.spatial", 0x00010000, &kTable);

const my_spatial_v1* s = NULL;   /* in another plugin */
if (api->size >= offsetof(sco_api, query_service) + sizeof(api->query_service) &&
    api->query_service &&
    api->query_service("nav.spatial", 0x00010000, (const void**)&s) == SCO_OK) { ... }
```

- **Names** are `[a-z0-9_.]`, 1-63 characters, with no leading, trailing or doubled `.`, and must be the plugin's id or start with `<id>.`, like command names. A name already published is `SCO_BAD_ARG`. Because of that prefix, a plugin that needs your service can name it in `plugin.ini` (`requires = <id>.<name>`) and the host loads it after you; see [Load order](plugins.md#load-order-and-requires).
- **Versions** are `(major << 16) | minor`. `query_service` answers `SCO_OK` when the service has the same major as `min_version` and is at least as new; `SCO_UNAVAILABLE` when the major differs or it is older; `SCO_NOT_FOUND` when nothing is published under that name. `out_vtable` is `NULL` unless `SCO_OK`.
- **Withdrawing:** `release_service(self, name)` withdraws one of your services from future lookup (`SCO_NOT_FOUND` if it isn't yours). It does not revoke pointers a caller already holds. It answers `SCO_UNAVAILABLE` in an owned session or after runtime admission has closed, and `SCO_FAILED` while the service has a live managed pin.
- **Lifetime:** the host keeps the name, version and pointer, never the table's contents, and never calls into it. Once a native provider's table has been handed out, administrative unload/reload is refused for the live session. A fault withdraws lookup and scheduling but does not revoke cached tables or make them safe (see Faults below). Terminal host shutdown is refused while a managed service pin is live and, once it proceeds, closes managed acquisition, publication and loader entry until the next app start; it closes runtime admission before teardown; built-ins-last ordering is not permission to call cached peer tables during unload. See [native service use](../sdk/docs/plugin-rules.md).
- **Faults:** a call into another plugin's table runs inside the caller's callout, but a fault is blamed on the code that faulted. The host walks the faulting thread's frames (Windows, at most 32) and finds the first one inside a plugin DLL: if that is another plugin (the provider), the provider is quarantined and its services withdrawn, and the caller is not: its callout did not complete (a command answers `SCO_CRASHED`) but the caller stays loaded. An exposed provider (one whose table was handed out) becomes terminal `faulted`: it keeps its code and backing state, skips unload and resource-release hooks, and needs a game restart; `mod.log` reports the retention and the restart requirement, not safe recovery. A non-retained owner becomes `crashed` and releases its resources. A fault in the caller's own code, in game or host code, or in a built-in (which shares the product's module, so the walk can't tell it from the product) is still the callout owner's. A stack overflow is not walked and is the owner's. A provider that can't be told apart from its caller (a bad pointer the caller passed in) is blamed too: validate arguments in the provider.
- Threads: both functions work from any thread; what thread the table's own functions may be called from is part of the provider's contract.
- **Entity ids, never pointers.** A service that deals with game objects takes and returns entity and zone ids: opaque `uint64_t` values, as the game's own are. It resolves the id on every call, on the game thread, and answers `SCO_NOT_FOUND` (or `SCO_UNAVAILABLE`) when the entity has streamed out. It never hands out a pointer into the game: Star Citizen streams objects in and out (object container streaming), so a pointer a caller stores dangles once its object goes, and the next call through it crashes the caller, not the provider. Treat an id as a value to pass back, not a number to decode: the player's id in the sc-offline spawn test is `0xCAE11A7400000000`, a tagged value, not a small index. See [Framework § Lessons](framework.md#6-services-hand-out-ids-never-pointers).

## Host-owned services

Some services are published by the host itself rather than by a plugin. They live under the reserved plugin id `sco`, so their names are `sco.<name>`, and plugins find them with the same `query_service`; `sco_api.h` doesn't change for them. No plugin can publish under `sco`: the id is reserved (`plugin.ini` and the host refuse it, and discovery refuses a folder named `sco`), and `provide_service` only takes names under the caller's own id.

- **Lifetime:** host services are published before any plugin loads and withdrawn at host shutdown, after every plugin has unloaded. So unlike another plugin's table, a host service's table may be kept for the plugin's whole life.
- **Optional:** a host or a game build that doesn't offer one doesn't publish it, and `query_service` answers `SCO_NOT_FOUND`.
- **Versioned on their own**, `(major << 16) | minor` like any service, each with its own plain-C header beside `sco_api.h` and its own layout pin.

| Service | Version | Header | What |
|---|---|---|---|
| `sco.storage` | 1.1 (1.0 prefix) | [`sco_storage.h`](../include/sco_storage.h) | Per-plugin key-value and SQL storage; 1.1 adds schema introspection. [Storage](storage.md) |
| `sco.storage.metadata` | 2.0 | [`sco_storage_v2.h`](../include/sco_storage_v2.h) | Separate, optional caller-owned database metadata service; it does not replace or extend the `sco.storage` table. [Storage metadata](storage-metadata.md) |
| `sco.widgets` | 1.0–1.4 | [`sco_widgets.h`](../include/sco_widgets.h) | Optional renderer-neutral panels; later versions add features described [below](#renderer-neutral-widget-service). |
| `sco.datacore` | 1.1 | [`sco_datacore.h`](../include/sco_datacore.h) | DataCore overrides from code: the operations of a data pack's `.toml` files, queued call by call (`add_record` needs 1.1); after the game's DataCore load they are saved and apply from the next launch. A game-pack service published under `sco` only when the product enables it (`sco::app::Platform::dataCore`). [The sco.datacore service](datacore.md#the-scodatacore-service) |
| `sco.ipc` | 1.0 | [`sco_ipc.h`](../include/sco_ipc.h) | Local shared-memory channels to another program on the same PC (a bridge): `Local\SCO_<plugin id>.<name>`, a current-user-only DACL on new Windows mappings (reuse checks owner/size, not the existing DACL), rings and seqlock blocks laid out with the MIT wire [`sc_ipc.h`](../include/sc_ipc.h), which the other program includes alone. [IPC](ipc.md) |
| `sco.net` | 1.0 | [`sco_net.h`](../include/sco_net.h) | Typed message channels between authenticated peers in a private session managed by the product (`<plugin id>.<name>`, unreliable or reliable, per-plugin send quotas); callbacks on the game thread, `net.state` / `net.peer` events. Published with the capability `sco.net` (`requires = sco.net`); its data table can't open or join sessions. [Multiplayer messages](net.md) |
| `sco.local_endpoint` | 1.0 | [`sco_local_endpoint.h`](../include/sco_local_endpoint.h) | Raw UDP to one exact port on `127.0.0.1` that trusted host code granted to the plugin load. No peer authentication; off by default and experimental. [Below](#scolocal_endpoint-10) |
| `sco.settings` | 1.0 | [`sco_settings.h`](../include/sco_settings.h) | The typed `[settings]` of the plugin's `plugin.ini`, read-only: `get_bool` / `get_int` / `get_float` / `get_string`, and the event `settings.changed`. [Below](#scosettings-10), [plugin.ini](plugins.md#typed-settings-settings) |
| `sco.ui` | 1.0 | [`sco_ui.h`](../include/sco_ui.h) | Tabs, overlays and badges in the product's menu, drawn by the product through the plugin's draw function, and hotkeys: key chords bound to commands. [UI](ui.md) |
| `sco.ui.surfaces` | 1.0 | [`sco_ui_surfaces.h`](../include/sco_ui_surfaces.h) | Where a `sco.widgets` panel is shown: a 2D HUD rectangle, a camera-facing 3D billboard or a world-anchored 3D quad; the host validates and stores the poses, the product's renderer projects them. Published while `sco.ui` runs. [UI: Surfaces](ui.md#surfaces) |

The host side is `sco::host::ProvideHostService` ([API: sco/host.h](api.md#scohosth-the-hosts-sco_api-table)).

### `sco.settings` 1.0

[`sco_settings.h`](../include/sco_settings.h), layout pinned by [`tests/abi_settings.c`](../tests/abi_settings.c) (48 bytes). A plugin declares typed settings in `plugin.ini` ([grammar](plugins.md#typed-settings-settings)); the host keeps the values, the player changes them in the product's menu ([UI](ui.md#settings)), and the plugin reads. `sco_api.h` is unchanged: the table comes from `query_service("sco.settings", 0x00010000, ...)`.

```c
const sco_settings_v1* st = NULL;
if (api->size >= offsetof(sco_api, query_service) + sizeof(api->query_service) &&
    api->query_service &&
    api->query_service(SCO_SETTINGS_NAME, SCO_SETTINGS_VERSION_1_0, (const void**)&st) == SCO_OK) {
    int64_t speed = 5;
    if (st && st->size >= offsetof(sco_settings_v1, get_int) + sizeof(st->get_int) && st->get_int)
        st->get_int(self, "speed", &speed);    /* the declared default until the player changes it */
}
```

| Function | Does |
|---|---|
| `get_bool(self, name, &out)` | `*out` is 0 or 1 |
| `get_int(self, name, &out)` | An `int` setting, 64 bits |
| `get_float(self, name, &out)` | A `float` setting |
| `get_string(self, name, out, &size)` | A `string` setting's text or an `enum` setting's choice, with the size handshake (`SCO_TOO_MANY` and the bytes needed; the NUL counts; at most 255 bytes of text) |
| `last_error(self, out, &size)` | Why the last call failed (`setting 'speed' is int, not a bool`) |

- A plugin reads only its own settings. `SCO_NOT_FOUND`: it declares none by that name. `SCO_BAD_ARG`: the setting has another type, a NULL name or out, or a bad or released `self`. `*out` is untouched on any failure. `SCO_UNAVAILABLE` after the host stopped the service.
- A read returns a value the declaration allows (type, range, choice, length): the host checks every value before it keeps it, and a kept value that no longer fits is replaced by the default at start.
- Reads copy from memory and work from any thread. There is no setter in the table.
- **Event `settings.changed`**, on the game thread, once per change and after the new value is stored: the data is a `const sco_settings_changed*` (the plugin id and the setting name, valid during the callback; `size` first). Setting a value to what it already is, or a refused value, dispatches nothing. Every subscriber hears every plugin's changes; read the new value with the getters.
- Values persist in the plugin's `sco.storage` namespace (keys `sco.settings.<name>`), in memory without storage. A write joins the plugin's open storage transaction if it has one, so a plugin that leaves a transaction open can lose a setting on rollback: commit or roll back before returning to the game loop.
- Ordinary unload and non-retained crash cleanup withdraw the plugin's settings; retained-provider faults keep them until terminal shutdown. The table stays valid for the life of the host.
- Wrappers: C++ [`scosdk/settings.hpp`](sdk-cpp.md#settings), C# [`Settings`](sdk-csharp.md#host-services-and-game-classes), Lua [`sco.settings.get`](../sdk/docs/lua.md#scosettings).

### `sco.local_endpoint` 1.0

This experimental service is available in development kits built from source
containing it. It has a native C table and a C++ wrapper, but no C# or Lua binding.
Query `SCO_LOCAL_ENDPOINT_NAME` at `SCO_LOCAL_ENDPOINT_VERSION_1_0` and check
the full extent and non-null pointer of each member before calling it. This
separate 48-byte x64 table does not change `sco_api` 1.1.

A product opts in with `sco::app::Platform::localEndpoint` (default off).
Publication opens no socket, gives no grant and exposes no separate capability
bit. Trusted host code decides admission and calls
[`sco::local_endpoint::Grant`](../include/sco/local_endpoint.h) for a live plugin
load's `self` and one exact numeric UDP port (1–65535). The service itself does
not check product admission or prompt for consent. `attach` must name that port;
success consumes the grant and opens a host-owned socket on an ephemeral
loopback port distinct from the selected peer port. The target and accepted
reply source are exactly `127.0.0.1` at the selected port. There is no plugin
address selection, hostname, wildcard or remote endpoint. A handle belongs to
that load only; a later attach needs a new host grant.

- `send` copies one nonempty datagram of at most 8192 bytes. `SCO_OK` means
  queued, not sent, delivered or acknowledged. A full outbound queue returns
  `SCO_TOO_MANY`.
- `receive` copies one datagram. `SCO_NOT_FOUND` can mean an empty queue; a
  short buffer returns `SCO_TOO_MANY` with the required size without consuming
  the datagram. There are 16 datagrams per direction, per endpoint. The host
  pumps nonblocking UDP and does not call back into the plugin.
- Initialize a `sco_local_endpoint_receipt`'s `size` to `sizeof` the record
  before `poll` or `close`. `poll` reports local socket state and queue and
  drop counts, not peer readiness or kernel UDP loss. `close` discards both
  queues and returns a final closed receipt with zero queued counts; the
  discarded datagrams are included in its drop counts. Host revocation, owner
  release and host stop also discard, not flush. They return no terminal
  receipt; the old handle is invalid. Do not store handles across unload.

On process-retained stop the host closes the socket and discards the queues
without withdrawing the table; cached calls refuse. This does not show that
the plugin's unload export ran or that its code was unmapped.

See the [method contracts](contracts.md#scolocal_endpoint-sco_local_endpoint_v1).
The [layout pins](../tests/abi_local_endpoint.c) and
[no-game loopback fixture](../tests/test_local_endpoint.cpp) cover the C ABI,
grant and owner checks, queue limits and receipts, and teardown. There is no
loaded STAR Rules consumer qualification. Not run in game.

#### Local grants, private sessions and STAR Rules

A loopback grant authorizes transport to a port, not a peer process or
identity. `attach`, `OPEN` and `SCO_OK` from `send` do not prove a peer is
present, authenticated or ready, or that it received a datagram.

[`sco.net`](net.md) is a separate typed-message service for private multiplayer
sessions. The [private-session broker](game/private-session.md) defaults to
loopback. Remote peers require host-configured exact private addresses, fresh
local Host/Join consent and the session passphrase. The backend authenticates
joins and integrity-checks frames; it does not encrypt messages. Neither
service changes the offline networking rule: remote peers do not gate
offline admission, and the game remains limited to LAN and private/VPN
ranges. Neither a local grant nor private-session authentication permits
public game endpoints or access to official servers.

Core does not interpret STAR v1 datagrams. This service does not change the
STAR bridge or either Rules host, and its receipts do not replace the Rules
admission, membership, role or lease checks, or the HELLO/ACK handshake.

### Host commands

The host also registers commands of its own, under the reserved prefix `sco`, with no capability. A plugin runs one with `invoke` like any other and sees it in `list_commands`; `sco_api.h` does not change.

| Command | Arguments | What |
|---|---|---|
| `sco.reload` | `plugin` (string): a plugin's id | Reloads the target and all transitively loaded dependents after whole-group preflight: unload in reverse dependency order, then load forward (a native from a fresh copy of its DLL, a Lua plugin by running its script again). An unsafe or non-reloadable member refuses the whole group before teardown. The reply is `reloaded <id>`, or why not. `NOT_FOUND` for an unknown id, `BAD_ARG` for a built-in or a data pack, `UNAVAILABLE` before the host kit starts, `FAILED` for anything else, including **busy**: a command that reloads its own plugin is refused because its code is on the stack; and a native plugin whose service table was handed out (`query_service`): it is session-lifetime, refused with `provides a service in use; restart the game to reload it` before anything is torn down, its services keep resolving, and only a game restart reloads it. Everything the plugin registered goes away and is registered again by the new instance, so don't keep a service table or a command pointer across a reload (a provider whose table was handed out cannot be reloaded at all, which is what keeps a held table valid). [Plugins: hot reload](plugins.md#hot-reload) |

## Game pack services

These are contracts for services the Star Citizen game pack may publish under the reserved owner `game` (`sco::host::ProvideGameService`, when the product sets `Platform::gameServices`; [game services](game-services.md)). Their headers ship with the SDK and sco-core implements them in the game pack (`SCO_GAME_SC`).

**Current HOLD:** production native game-service startup is unavailable. `app::Start` with `Platform::gameServices` and public `game::services::Start()` refuse before mutation, so the contracts below are not published in production.

Not run in game. [Game capability status](game/status.md) lists every `game.*` table and, per capability, what is on by default and how far it has been checked. On a host without the game pack, or a game build whose rows don't resolve, `query_service` answers `SCO_NOT_FOUND` or a function answers `SCO_UNAVAILABLE`.

| Service | Version | Header | Pin | Capabilities |
|---|---|---|---|---|
| `teleport.spatial` | 1.0 | [`sc_spatial.h`](../include/sc_spatial.h) | `abi_spatial.c` | the product's `teleport` |
| `spawn.entities` | 1.2 | [`sc_spawn.h`](../include/sc_spawn.h) | `abi_spawn.c` | the product's `spawn.ship` |
| `game.actors` | 1.1 | [`sc_actors.h`](../include/sc_actors.h) | `abi_game_actors.c` | `game.actors.local_player`, `.spawn_npc`, `.despawn`, `.health`, `.state` (off) |
| `game.vehicles` | 1.0 | [`sc_vehicles.h`](../include/sc_vehicles.h) | `abi_game_vehicles.c` | `game.vehicles.seats`, `.seat`, `.flight_ready` |
| `game.prefabs` | 1.0 | [`sc_prefabs.h`](../include/sc_prefabs.h) | `abi_prefabs.c` | `game.entities.prefabs` (on by default) |
| `game.world.control` | 1.0 | [`sc_world_control.h`](../include/sc_world_control.h) | `abi_world_control.c` | filtered rays/free camera (off) |
| `game.owned` | 1.0 | [`sc_owned.h`](../include/sc_owned.h) | `abi_game_owned.c` | existing entity/actor removal and seat reads |
| `game.world` | 1.1 | [`sc_world.h`](../include/sc_world.h) | `abi_game_world.c` | `game.world.raycast`, `.camera`, `.free_camera_flag` (off) |
| `game.entities` | 1.2 | [`sc_entities.h`](../include/sc_entities.h) | `abi_game_entities.c` | `game.entities.transform`, `.spawn`, `.class_of`, `.query_radius` (off), `.watch` (off), `.lookup` (off) |
| `game.loadout` | 1.3 | [`sc_loadout.h`](../include/sc_loadout.h) | `abi_game_loadout.c` | `game.loadout.apply`, `.weapons`, `.async`, `.outfit` (all off); no production table under the current HOLD |
| `game.*` events | bus | [`sc_game_events.h`](../include/sc_game_events.h) | `abi_game_events.c` | `game.events.player_spawned`, `.player_died`, `.actor_died`, `.zone_changed`, `.mission_changed`, `.vehicle_seat` (off), `.loadout_respawn_completed` (off) |

The other `game.*` tables, and every capability's default, are in [game/status.md](game/status.md).

### `teleport.spatial` 1.0 (game pack)

[`sc_spatial.h`](../include/sc_spatial.h), pinned by [`tests/abi_spatial.c`](../tests/abi_spatial.c): where you are, and positions converted between the game's zones. The Star Citizen game pack publishes it under the owner `game` before any plugin loads (since game pack 0.1.0, when the product sets `Platform::gameServices`; before that sc-offline's `teleport` built-in published the same table; [game services](game-services.md)); whether it can answer there is the capability `"teleport"` (`has("teleport")`, the same gate as `teleport.save` / `teleport.go`). Without it every function returns 0. So check both:

```c
const sc_spatial_v1* sp = NULL;
if (api->size >= offsetof(sco_api, query_service) + sizeof(api->query_service) &&
    api->query_service &&
    api->query_service(SC_SPATIAL_SERVICE_NAME, SC_SPATIAL_SERVICE_VERSION, (const void**)&sp) == SCO_OK &&
    api->has && api->has("teleport")) { ... }
```

Every function returns 1 when it answered and 0 when it can't (wrong thread, not spawned, an id that isn't streamed in, a null pointer, teleport unavailable); outputs are written only on 1. Game thread only. Positions are metres as doubles; zone id 0 is the world frame.

| Function | What |
|---|---|
| `player_pose(pos[3], rot_xyzw[4], &zone_id)` | Your position and orientation (unit quaternion, x y z w) in the zone you're in, and that zone's id |
| `zone_of_entity(entity_id, &zone_id)` | The zone an entity is in |
| `local_to_world(zone_id, local[3], world[3])` | A position in a zone to the world frame |
| `world_to_local(zone_id, world[3], local[3])` | A world position to a zone's frame |
| `zone_to_zone(from, to, in[3], out[3])` | A position in one zone to another, through their common ancestor (more precise than going through the world) |
| `zone_name(zone_id, out, cap)` | The zone's name (`"OOC_Stanton_2b_Daymar"`), NUL-terminated and cut to fit `cap` |

Zone ids are volatile streaming handles: to save or send a place, keep the zone name and the double coordinates, never the id ([C++ SDK § Services](sdk-cpp.md#services)).

### `spawn.entities` 1.2 (game pack)

[`sc_spawn.h`](../include/sc_spawn.h), pinned by [`tests/abi_spawn.c`](../tests/abi_spawn.c): spawn entities near you, look up your entity and ship ids, and move the entities you spawned. The Star Citizen game pack publishes it under the owner `game` before any plugin loads, next to `teleport.spatial` (when the product sets `Platform::gameServices`; before that sc-offline's `spawn` built-in published the same table; [game services](game-services.md)). It answers only when the spawner's rows (`spawn.helpers`, [actors](game/actors.md)) are OK; in sc-offline that is the capability `"spawn.ship"`. Frames, units and ids are `teleport.spatial`'s.

```c
const sc_spawn_service_v1* sp = NULL;
if (api->size >= offsetof(sco_api, query_service) + sizeof(api->query_service) &&
    api->query_service &&
    api->query_service(SC_SPAWN_SERVICE_NAME, SC_SPAWN_SERVICE_VERSION, (const void**)&sp) == SCO_OK &&
    api->has && api->has("spawn.ship")) { ... }
```

To also run on an older sc-offline, ask for `0x00010000` and check `sp && sp->size >= offsetof(sc_spawn_service_v1, <function>) + sizeof(sp-><function>) && sp-><function>` before calling a function a later minor added (a 1.0 table is 40 bytes, 1.1 is 48, 1.2 is 64). Game thread only.

| Function | Since | What |
|---|---|---|
| `spawn_near_player(class, offset[3], &id)` | 1.0 | Spawns an entity class at `offset` metres from you in your zone's frame; `NULL` and the id, or the reason. The entity belongs to no plugin |
| `class_exists(class)` | 1.0 | 1 if the class is spawnable on this game build |
| `local_player_id()`, `player_ship_id()` | 1.0 | Your entity id, the ship you're aboard; 0 when there is none |
| `entity_alive(id)` | 1.1 | 1 while the id resolves in the game |
| `set_entity_transform(self, id, zone_id, pos[3], rot[4])` | 1.2 | Moves and turns an entity to `pos` / `rot` (unit quaternion, x y z w) in zone `zone_id`'s frame, 0 = the world; the entity stays in its zone. 1 on success, 0 on failure |
| `spawn_as(self, class, offset[3], &id)` | 1.2 | `spawn_near_player`, recorded as the calling plugin's (`self` as `sco_plugin_load` received it) |

`set_entity_transform` moves only an entity spawned through `spawn_as` with the same `self` while that plugin is loaded (unloading forgets them; `spawn_near_player` and the `spawn.ship` command count for nobody), or the player's own vehicle once the product has registered it as retrieved or delivered by ATC (`sco::game::services::RegisterPlayerVehicle`). Anything else answers 0. A spawn's id is final at once, but the entity streams in seconds later (up to a minute for a big ship), and until then `set_entity_transform` answers 0: check `entity_alive(id)` first, and try again on a later tick. The game pack logs why a call answered 0 (`[game] warning: set_entity_transform(<id>) -> 0: <reason>`), once per id and reason.

### `game.actors` 1.1 (game pack)

[`sc_actors.h`](../include/sc_actors.h), pinned by [`tests/abi_game_actors.c`](../tests/abi_game_actors.c): your player, and NPCs a plugin spawns and despawns. The game pack publishes it under the owner `game` next to `spawn.entities` (when the product sets `Platform::gameServices`; [game services](game-services.md)). Each function has a capability set from its rows at start: `game.actors.local_player`, `game.actors.spawn_npc`, `game.actors.despawn`; a function whose capability isn't ready answers `SCO_UNAVAILABLE`. Frames, units and ids are `teleport.spatial`'s; ids are session handles, never keys to store.

```c
const sc_actors_v1* actors = NULL;
if (api->size >= offsetof(sco_api, query_service) + sizeof(api->query_service) &&
    api->query_service &&
    api->query_service(SC_ACTORS_NAME, SC_ACTORS_VERSION_1_0, (const void**)&actors) == SCO_OK &&
    api->has && api->has("game.actors.spawn_npc")) { ... }
```

Every function answers `sco_result` and is game thread only: from another thread it answers `SCO_WRONG_THREAD` without touching the game (`last_error` works from any thread). Every failure leaves a reason for `last_error`.

| Function | What |
|---|---|
| `local_player(&actor_id, &entity_id)` | Your actor id (as the game's client player record names it) and entity id (as `spawn.entities`' `local_player_id`); `SCO_NOT_FOUND` before you've spawned. Read-only: no `self`; its reason is `last_error(NULL, ...)` |
| `spawn_npc(self, archetype_class, zone_id, pos[3], &id)` | Spawns an NPC (an entity class name, as in sc-offline's `npcs.txt`) at `pos` in zone `zone_id`'s frame; the NPC is yours. `SCO_NOT_FOUND`: the zone isn't streamed in or the class doesn't exist; `SCO_TOO_MANY`: `SC_ACTORS_MAX_NPCS` (1024) are alive or being removed |
| `despawn(self, id)` | Removes an NPC you spawned; it leaves the world within a few seconds (once it has streamed in). `SCO_NOT_FOUND`: not yours, or despawned already |
| `health(id, &cur, &max)` (1.1) | The HealthPool stat of the actor whose entity id is `id` (yours, or an NPC's once streamed in); `*max` is 0: the maximum isn't read yet. Read-only: no `self`, reason in `last_error(NULL, ...)`. `SCO_NOT_FOUND`: not streamed in, or not an actor. Capability `game.actors.health` |
| `state(id, &state)` (1.1) | alive, incapacitated or dead (`sc_actor_state`). `SCO_UNAVAILABLE` until `game.actors.state` is ready, which needs an in-game run (the game's two "not fully alive" checks are found, but which is dead and which incapacitated is not pinned; the game pack logs both, see [game services](game-services.md)) |
| `last_error(self, out, &size)` | The reason for `self`'s last failure, with the size handshake |

**1.1** (`SC_ACTORS_VERSION_1_1`, `0x00010001`) appends `health` and `state` at the end of the table (56 bytes; `tests/abi_game_actors.c` pins both sizes' offsets): a 1.0 caller asked for 1.0, still gets the table, and never reads past `last_error`. Check `actors && actors->size >= offsetof(sc_actors_v1, health) + sizeof(actors->health) && actors->health` before calling `health` against a host that may only have 1.0. Check the full extent and non-null pointer of `state` separately before calling `state`; covering `health` does not cover that later member.

Ownership: only the plugin that spawned an NPC may despawn it, and the host removes every NPC a plugin still owns on ordinary unload or non-retained crash cleanup (a fault that needs a restart skips this; see [Faults](#services-11)). A `self` that isn't a loaded plugin's handle is `SCO_BAD_ARG`. Removal is sc-offline's Clear NPCs: the entity system's RemoveEntity, checked 1.5 s later; if the NPC is still there, the internal remove it ends in (`npc.direct_remove`), then a move about 17,000 km away, far out of streaming range.

### `game.vehicles` 1.0 (game pack)

[`sc_vehicles.h`](../include/sc_vehicles.h), pinned by [`tests/abi_game_vehicles.c`](../tests/abi_game_vehicles.c): the ship you're aboard, a ship's seats and who sits in them, seating and unseating your own actors, and Flight Ready. The Star Citizen game pack publishes it under the owner `game` before any plugin loads (when the product sets `Platform::gameServices`; [game services](game-services.md)). Each system has its own capability, set from the rows it reads ([actors](game/actors.md)), so a game patch that breaks one leaves the others:

| Capability | Functions | Rows |
|---|---|---|
| `game.vehicles.seats` | `player_ship`, `seats`, `seat_occupant` | `teleport.entity_system`, `spawn.landing_helper`, `spawn.find_seat`, `spawn.seat_callback`, `spawn.for_each_seat`, `spawn.seat_priority`, `spawn.handle_to_id` (and the `teleport.*` reads) |
| `game.vehicles.seat` | `seat`, `eject` | the seats rows, `spawn.seat_interactable`, `spawn.is_linked`, `spawn.force_delink`, `spawn.actor_of_user`, `spawn.actor_link`, `spawn.force_link` |
| `game.vehicles.flight_ready` | `power_on` | the seats rows, `spawn.toggle_flight_ready` |

```c
const sc_vehicles_v1* veh = NULL;
if (api->size >= offsetof(sco_api, query_service) + sizeof(api->query_service) &&
    api->query_service &&
    api->query_service(SC_VEHICLES_SERVICE_NAME, SC_VEHICLES_SERVICE_VERSION, (const void**)&veh) == SCO_OK &&
    api->has && api->has("game.vehicles.seats")) { ... }
```

Every function returns `sco_result` and is game thread only: from another thread it answers `SCO_WRONG_THREAD` without touching the game. A function whose capability isn't ready answers `SCO_UNAVAILABLE`. Every failure leaves its reason for `last_error`. The functions that change the game take `self` first, and the game pack logs each of them with your plugin id (`[game] vehicles: <plugin>: ...`). An accepted `seat` logs `seat request sent (actor ..., seat ...); the game links it on its next update`; `isLinked` is logged only when it already reads 1.

| Function | What |
|---|---|
| `player_ship(&ship)` | The ship you're aboard. `SCO_NOT_FOUND`: in no ship; `SCO_UNAVAILABLE`: not spawned yet |
| `seats(ship, out, max, &count, &more)` | Writes up to `max` `sc_vehicle_seat`s (96 bytes each) into your array: `index`, the seat item's `seat_id`, `occupant_id` (0: empty or unknown), `priority`, `name` (64 bytes, NUL-terminated) and `flags`; `more` is 1 when the ship has more seats than were written. `out` may be `NULL` with `max` 0 |
| `seat_occupant(ship, seat_index, &actor)` | The actor in a seat, 0 when it's empty. `SCO_FAILED` when it's occupied by something the game pack can't decode |
| `seat(self, actor, ship, seat_index)` | Links `actor` into the seat, out of any seat it was in. `SCO_OK` = the game accepted the link request; the game applies it on its next update, so check `seat_occupant` on a later tick |
| `eject(self, actor)` | Takes `actor` out of its seat. `SCO_FAILED` when it isn't seated |
| `power_on(self, ship)` | Sends the game's Flight Ready event to the pilot seat's dashboard (as R in the pilot seat). `SCO_FAILED` while no dashboard is streamed in yet: try again on a later tick |
| `last_error(self, out, &size)` | The reason for the last failure, with `sco.storage`'s size handshake: on the game thread the newer of your own last failed call and the last failed query (queries carry no `self`), so ask right after the call; on another thread the refusal on that thread |

Seat flags: `SC_SEAT_USABLE` (the game's own seat picker takes the seat: its owner has a live `IInteractableComponent`), `SC_SEAT_USABLE_KNOWN` (the game pack could check that on this build; without it usability is unknown, not "no"), `SC_SEAT_OCCUPIED` (the occupant field isn't 0), `SC_SEAT_PILOT` (the highest-priority seat). Ships list turret items and remote-operated parts as seats too; the game never puts anyone in them, and `seat` refuses any seat without `SC_SEAT_USABLE` (`SCO_FAILED`, "isn't interactable"). It never evicts: a seat someone else is in is `SCO_FAILED`.

Whose actors and ships: `seat` and `eject` take your player's own actor, or an actor your plugin spawned through `spawn.entities`' `spawn_as` or `game.actors`' `spawn_npc` while your plugin is loaded. `power_on` takes the ship you're aboard, the player's registered vehicles (`RegisterPlayerVehicle`) and ships your plugin spawned through `spawn_as`. Anything else is `SCO_BAD_ARG`. Seat indexes are positions in the list `seats` returns; they hold while the ship stays streamed in, and `seat` / `seat_occupant` read the list afresh each call. Ids are session handles: never store one.

### `game.creative` 1.0 (game pack)

[`sc_creative.h`](../include/sc_creative.h), pinned by [`tests/abi_game_creative.c`](../tests/abi_game_creative.c): the local player's god mode, fly (noclip) and its speed, and infinite ammo for the weapons you carry and for the ship you're aboard. The Star Citizen game pack publishes it under the owner `game` before any plugin loads (when the product sets `Platform::gameServices`; [game services](game-services.md)). Each feature has its own capability, set from the rows it reads ([creative rows](game/creative.md)), so a game patch that breaks one leaves the others:

| Capability | Functions | Rows |
|---|---|---|
| `game.creative.god_mode` | `set_god_mode` | `teleport.entity_system`, `spawn.landing_helper`, `spawn.god_mode_call`, `spawn.set_god_mode` (and the `teleport.*` reads) |
| `game.creative.fly` | `set_fly_mode`, `set_fly_speed` | `teleport.entity_system`, `spawn.landing_helper`, `spawn.request_fly_mode`, `spawn.actor_link`; `set_fly_speed` also `spawn.game_cvars` and `spawn.fly_speed_scaler` |
| `game.creative.ammo` | `set_infinite_ammo` | `teleport.entity_system`, `spawn.handle_to_id`, `ammo.set_ammo` |
| `game.creative.ship_ammo` | `set_infinite_ship_ammo` | the ammo rows and `spawn.landing_helper` |

```c
const sc_creative_v1* cr = NULL;
if (api->size >= offsetof(sco_api, query_service) + sizeof(api->query_service) &&
    api->query_service &&
    api->query_service(SC_CREATIVE_SERVICE_NAME, SC_CREATIVE_SERVICE_VERSION, (const void**)&cr) == SCO_OK &&
    api->has && api->has("game.creative.god_mode")) { ... }
```

Every function returns `sco_result`, takes `self` first, and is game thread only: from another thread it answers `SCO_WRONG_THREAD` without touching the game. A function whose capability isn't ready answers `SCO_UNAVAILABLE`. Every failure leaves its reason for `last_error`, and the game pack logs each change with your plugin id (`[game] creative: <plugin>: ...`). A failed call is logged once per function, result and reason; repeats are not logged.

| Function | What |
|---|---|
| `set_god_mode(self, on)` | God mode on or off. `SCO_OK` also before you've spawned: it is held on every half second, so it applies once you spawn and again after a respawn |
| `set_fly_mode(self, on)` | Fly (noclip) on or off. `SCO_FAILED` before you've spawned or without a fly handler on your actor. Off when it isn't on is `SCO_OK` and does nothing |
| `set_fly_speed(self, mps)` | Metres per second: finite, above 0, at most `SC_CREATIVE_FLY_SPEED_MAX` (10000), else `SCO_BAD_ARG`. `SCO_UNAVAILABLE` when the game's fly speed field wasn't found on this build |
| `set_infinite_ammo(self, on)` | A magazine of a weapon you carry that you fire from is topped up to its maximum |
| `set_infinite_ship_ammo(self, on)` | The same for every weapon on the ship you're aboard; weapons that drain without the magazine setter are topped up twice a second |
| `state(self, &flags)` | The `sc_creative_flag` bits that are on (`SC_CREATIVE_GOD_MODE`, `_FLY`, `_INFINITE_AMMO`, `_INFINITE_SHIP_AMMO`), whoever switched them on. `SCO_UNAVAILABLE` only when no capability is ready |
| `last_error(self, out, &size)` | The reason for your last failed call, with `sco.storage`'s size handshake; on another thread the refusal on that thread |

Whose toggle: a toggle belongs to the plugin that last switched it on. On ordinary unload or non-retained crash cleanup, the host switches it off (god mode off, fly off, the fly speed back to the game's, ammo as the game left it). A fault that needs a restart skips this (see [Faults](#services-11)). Another plugin may switch a toggle off or on again and then owns it. When the host has no release hook left, switching anything on answers `SCO_FAILED` ("couldn't switch this off when your plugin unloads"). The ammo toggles install one `sco::hook` detour on the magazine setter the first time either is switched on; it stays in place (passing calls through when both are off) until the game services stop.

### `game.world` 1.1 (game pack)

[`sc_world.h`](../include/sc_world.h), pinned by [`tests/abi_game_world.c`](../tests/abi_game_world.c): ray casts into the game's physics and the camera you see through. Published by the game pack under the owner `game` (when the product sets `Platform::gameServices`; [game services](game-services.md)). The queries are read-only: no `self`, no change to the game. 1.1 appends `free_camera_flag(&set)` (table 40 bytes; capability `game.world.free_camera_flag`, off by default; `SCO_UNAVAILABLE` until ready). Game thread only (`SCO_WRONG_THREAD` elsewhere, without touching the game; `last_error` works from any thread), every failure leaves a reason for `last_error`. Capabilities `game.world.raycast` (`build.ground_ray` rows plus the `teleport.*` reads) and `game.world.camera` (`build.camera` rows plus the reads); a function whose capability isn't ready answers `SCO_UNAVAILABLE`.

```c
const sc_world_v1* world = NULL;
if (api->size >= offsetof(sco_api, query_service) + sizeof(api->query_service) &&
    api->query_service &&
    api->query_service(SC_WORLD_NAME, SC_WORLD_VERSION_1_0, (const void**)&world) == SCO_OK &&
    api->has && api->has("game.world.raycast")) {
    sc_world_hit hit = { sizeof(hit) };
    if (world && world->size >= offsetof(sc_world_v1, raycast) + sizeof(world->raycast) &&
        world->raycast && world->raycast(zone_id, from, dir, 100.0, &hit) == SCO_OK) { /* hit.pos, hit.distance */ }
}
```

| Function | What |
|---|---|
| `raycast(zone_id, from[3], dir[3], max_dist, &hit)` | A ray from `from` (metres, in zone `zone_id`'s local frame) along `dir` (normalised) for at most `max_dist` metres, clamped to `SC_WORLD_RAY_MAX_DISTANCE` (20,000). The cast is sc-offline's build-mode ground ray moved over: the zone and up to two parents (never the world's root zone), nothing skipped. `hit` (`sc_world_hit`, 72 bytes; set `hit.size`) gets `pos` in `zone_id`'s frame and `distance`; `entity_id` and `normal` stay 0 (`hit.flags` says which fields are filled: neither bit is set in 1.0, because the game's hit record doesn't pin them). `SCO_NOT_FOUND`: no hit within `max_dist` (`last_error`: "no hit"), zone not streamed in, or you haven't spawned; `SCO_BAD_ARG`: NULL, zone 0, a non-finite or zero direction, a bad `max_dist` or a too-small `hit.size` |
| `camera(&pos, &rot_xyzw, &zone_id)` | The camera you see through: `pos` (metres) and `rot_xyzw` in the **world** frame, and the zone your player is in (hand `pos` and `zone_id` to `teleport.spatial`'s `world_to_local` for a local position). **No field of view**: the game computes one per view and nothing pins which is on screen, so there is no `fov` field, not even a guess. `SCO_NOT_FOUND` before you've spawned |
| `last_error(self, out, &size)` | The reason for the last failed call of any plugin ("" if none), with the size handshake. The queries keep no per-plugin state, so `self` is only checked (NULL or a loaded plugin's handle) |

On the first cast the game pack compares a live entity's vtable slots `0x208` and `0x430` with the `build.entity_ray_proxy` and `build.entity_skip_add` rows (sc-offline's `RaySlotsOk`): a patched game that moved them answers `SCO_UNAVAILABLE` rather than casting through the wrong functions.

### Spatial and relocation tables (game pack)

[`game.spatial` 1.0](../include/sc_game_spatial.h) converts full positions and quaternions between zones. It also copies bounded observed-zone metadata, finds a zone by exact unique observed name and pages through zones pinned to an epoch ([contract](contracts.md)). System identity is unknown: the observed root is not a system.

[`game.relocation`](../include/sc_relocation.h) takes owner-scoped request, cancel and status calls and completes them with streaming in mind. The game pack's provider is fail-closed: the capability is on only while the host certifies offline admission and the engine rows resolve ([details](game-services.md#relocation-gamerelocation-10)). Version 1.1 adds position requests under the capability `game.relocation.position` (off by default).

Both are game-pack tables for native C and raw C++ callers; check the size, the full member extent and null pointers. The frozen base ABI and `teleport.spatial` 1.0 are unchanged.

### `game.*` events (game pack)

[`sc_game_events.h`](../include/sc_game_events.h), pinned by [`tests/abi_game_events.c`](../tests/abi_game_events.c): payload structs for the events the game pack puts on the kernel event bus. No service table: subscribe by name. Each payload starts with `uint32_t size` (check it before reading a field past the struct you were built against); the pointer is valid during the callback only; handlers run on the game thread from the host's tick, never from a game hook. Capabilities: `game.events.player_spawned`, `game.events.player_died`, `game.events.actor_died`, `game.events.zone_changed`, `game.events.mission_changed`, `game.events.vehicle_seat` (off: waiting for an in-game probe) and `game.events.loadout_respawn_completed` (off). The table of events, hooks and the vehicle-seat probe is in [game services](game-services.md#events).

```c
static void on_died(const char* event, const void* data, void* ctx) {
    const sc_game_player_died* d = (const sc_game_player_died*)data;
    if (d->size >= sizeof(*d)) { /* d->entity_id */ }
}
api->subscribe(self, SC_GAME_EVENT_PLAYER_DIED, on_died, NULL);
```

### Prefabs, world control and owned removal

Three independent size-prefixed tables leave `sco_api` 1.1 and existing table
layouts unchanged. Native callers check complete pointer extent and non-null
members; service publication does not establish an operation capability.

* [`game.prefabs` 1.0](../include/sc_prefabs.h): one owner-attributed canonical
  content-relative object-container spawn, 511-byte path and shared/per-owner
  quotas, finite zone-local pose. ID is final before streaming; existing
  game.entities move/despawn and game.owned retention apply. Pending prefab IDs
  do not expire because alive=0. Capability `game.entities.prefabs` is enabled
  by default; readiness and fault refusals remain. [Design](design/prefabs.md).
* [`game.world.control` 1.0](../include/sc_world_control.h): at most 32 unique
  current own skip IDs for filtered rays; exclusive owner/token camera lease,
  bounded world deltas and restoration on ordinary owner release/service stop.
  Surface entity/normal remain unknown. Provider failure refuses further camera
  mutation and requires restart. Both capabilities remain OFF: engine adapter
  absent. [Design](design/world-control.md).
* [`game.owned` 1.0](../include/sc_owned.h): retain own game.entities placements
  for undo/clear while loaded; retained keep is refused, ordinary unload removes
  them. Removal receipts mean REQUESTED, never disappearance. NPC removal uses
  actors-owned authority; seat removal additionally verifies the expected current
  occupant, refuses foreign/player/unknown occupants and never grants arbitrary
  delete or RegisterPlayerVehicle. [Policy](design/owned-removal.md).

C and C++ routes are supported; C# and sandboxed Lua are not. A retained native
provider fault follows the restart-required rules ([Faults](#services-11)), with
no guaranteed camera recovery or safe unloading. These contracts do not keep
removable placements across a plugin reload.

### `game.entities` 1.2 (game pack)

[`sc_entities.h`](../include/sc_entities.h), pinned by [`tests/abi_game_entities.c`](../tests/abi_game_entities.c) (128 bytes; 1.0 was the first 88, 1.1 added `keep`, 1.2 appends `list_classes`, `find_class`, `find_by_name` and `component`: copied class records and component presence behind the capability `game.entities.lookup`, off by default): ask about any entity, spawn and despawn entities of your own anywhere, move what you may move, and watch entities stream in and out. The game pack publishes it under the owner `game` before any plugin loads (when the product sets `Platform::gameServices`; [game services](game-services.md)). Positions are `teleport.spatial`'s: metres as doubles in a zone's local frame, rotations `x, y, z, w`.

| Capability | Functions | Rows (besides the `teleport.*` reads) |
|---|---|---|
| `game.entities.transform` | `get_transform`, `set_transform`, `alive` | none |
| `game.entities.spawn` | `spawn`, `despawn` | `spawn.helpers`, `npc.clear` (and `game.actors`' removal, and the release hook) |
| `game.entities.class_of` | `class_of` | `entities.dump`, `entities.class_site` |
| `game.entities.query_radius` | `query_radius` | `entities.dump`, `.index`, `.for_each`, `.class_site`; **off until an in-game check** |
| `game.entities.watch` | `watch`, `unwatch` | `entities.spawn_sinks`, `.delete_entity`, `.class_site`; **off until an in-game check** |

A function whose capability isn't ready answers `SCO_UNAVAILABLE`, and `last_error` says why.

**1.1** (`SC_ENTITIES_VERSION_1_1`, `0x00010001`) appends `keep` at the end of the table (offset 88; `tests/abi_game_entities.c` pins every offset): a 1.0 caller asked for 1.0, still gets the table, and never reads past `last_error`. Check `ent && ent->size >= offsetof(sc_entities_v1, keep) + sizeof(ent->keep) && ent->keep` before calling `keep` against a host that may only have 1.0. `keep` is the one way an entity outlives its spawner (build-mode props).

| Function | What |
|---|---|
| `alive(id)` | 1 when the entity is streamed in, else 0 |
| `class_of(id, out, &size)` | The class name (the name `spawn` takes), with the size handshake. `SCO_NOT_FOUND`: not streamed in |
| `get_transform(id, pos[3], rot[4], &zone)` | Position and rotation in the entity's zone's frame, and the zone's id. Any out pointer may be `NULL`, not all |
| `set_transform(self, id, zone, pos, rot)` | Moves and turns an entity you may move: what you spawned (here, `spawn_as` or `game.actors`) and the player's own vehicles (any plugin, once sc-offline registered them). Anything else is `SCO_FAILED` ("not yours") |
| `spawn(self, class, zone, pos, rot, &id)` | Spawns anywhere, in any streamed-in zone. The entity is yours: removed when your plugin unloads or crashes, but not after a fault that needs a restart (see [Faults](#services-11)). `SCO_TOO_MANY` at 1024 alive |
| `despawn(self, id)` | Removes an entity you spawned here (the removal `game.actors` uses) |
| `watch(self, what, type, fn, ctx, &watch_id)` | `fn(ctx, what, id, class)` on the game thread for each entity of `type` (a class name, or `PREFIX*`) that streams in or out. Refused: empty, a lone `*`, `A*B`, `**`, overlong, non-ASCII. The host matches first. Ends at `unwatch` or unload |
| `unwatch(self, watch_id)` | Ends a watch (from inside its callback too) |
| `query_radius(zone, pos, radius, class_filter, ids, max, &count, &more)` | Ids of streamed-in entities within `radius` metres of `pos` in the zone's frame, optionally of one class or prefix |
| `last_error(self, out, &size)` | The reason for `self`'s last failure (`self` `NULL`: the last read failure: `class_of`, `get_transform`, `query_radius`), with the size handshake. Any thread |
| `keep(self, id)` (1.1) | Releases your ownership of an entity you spawned here: it stays when you unload or crash, and `set_transform` and `despawn` by you are refused afterwards, as for any entity you don't own. It stops counting against the 1024. `SCO_NOT_FOUND` (a reason for `last_error`): not an entity you spawned here and still own (kept or despawned already). Call it right after `spawn` succeeds; the entity needn't have streamed in. `SCO_UNAVAILABLE` without `game.entities.spawn` |

```c
const sc_entities_v1* ent = NULL;
if (api->size >= offsetof(sco_api, query_service) + sizeof(api->query_service) &&
    api->query_service &&
    api->query_service(SC_ENTITIES_NAME, SC_ENTITIES_VERSION_1_0, (const void**)&ent) == SCO_OK &&
    api->has && api->has("game.entities.spawn")) { ... }
```

Rows are in [entities rows](game/entities.md). Wrappers: C++ [`scosdk/game/entities.hpp`](../include/scosdk/game/entities.hpp), C# `Sco.Sdk.Game.Entities`, Lua `sco.game.entities` (read-only: `alive`, `class_of`, `get_transform`).

### `game.gamerules` 1.0 (game pack)

[`sc_gamerules.h`](../include/sc_gamerules.h), pinned by [`tests/abi_game_gamerules.c`](../tests/abi_game_gamerules.c) (1.1 table 24 bytes, frozen read prefix 16 bytes, `sc_gamerules_state` 56 bytes):
`read` copies the server GameRules parameters the client received: quantum travel and boost allowed, group-QT enforcement, travel-target and target-lock thresholds, `generation`, and `valid` (check it first). Read-only. Capability `game.gamerules.read` defaults OFF; with no backend bound `read` answers `SCO_UNAVAILABLE`. Language routes and evidence: [game.gamerules](game/gamerules.md).

The additive 1.1 `list_params` tail copies static parameter definitions (name,
group, type), not values. It remains available without a live-read backend.
The declared `game.input` 1.0 service ([`sc_input.h`](../include/sc_input.h))
provides static action metadata through count/id/name lookups; its 1,297 ids are scoped to build
4.10.197.2878. See [input](game/input.md). Neither registry dispatches input
or writes game state.

### `game.build` 1.0 (game pack)

[`sc_game_build.h`](../include/sc_game_build.h), pinned by [`tests/abi_game_build.c`](../tests/abi_game_build.c) (table 16 bytes, `sc_game_build_info` 48 bytes):
`read` copies the running exe's PE timestamp and size of image, the game pack's version triple, the build the pack verified and its PE timestamp, and `pin_matches`. Capability `game.build.info` is on whenever the pack publishes the service. No drift error: gate on `pin_matches`. C# and Lua routes are unsupported in 1.0 ([game.build](game/build.md)).

### `game.inventory` 1.0 (game pack)

[`sc_inventory.h`](../include/sc_inventory.h), pinned by [`tests/abi_game_inventory.c`](../tests/abi_game_inventory.c) (1.0 table 16 bytes, `sc_inventory_port` 24 bytes, 1.0 snapshot prefix 3088 bytes):
`snapshot` copies the local player's item ports (up to 128) with `valid`, `item_class_id` (a coarse category) and `entity_id` per port, and a `generation` counter. Version 1.1 adds size-gated completeness details and has C# and Lua wrappers. The separately queried 1.2 table adds a copied logical layout and C++, C# and Lua wrappers; its capability `game.inventory.layout` is OFF without a production producer. `game.inventory.read` also defaults OFF. See [game.inventory](game/inventory.md).

### `game.loadout` 1.3 (game pack)

[`sc_loadout.h`](../include/sc_loadout.h), pinned by [`tests/abi_game_loadout.c`](../tests/abi_game_loadout.c) (the 1.0 table is 16 bytes, the 1.2 table 40 bytes, the job report 160 bytes). This separate size-prefixed contract leaves frozen `sco_api` 1.1 unchanged. Query `SC_LOADOUT_VERSION_1_3` when you need the outfit slots and `SC_LOADOUT_VERSION_1_2` for the async tail alone, then check the full member extent and a non-null pointer before using any 1.2 member.

The table keeps synchronous `apply` and appends owner-scoped async `submit`, `status` and `cancel`. A job that `submit` admits is not yet an equip: read `status` on later ticks.

Slots:

- 1 to 7: body slots.
- 8 to 21: weapon and multitool slots (1.1), under the capability `game.loadout.weapons`.
- 22 to 31: outfit slots (1.3): clothing (torso 0 to 2, legs, feet, hands), hat, head accessory, head horn and jewellery. Only async `submit` takes them. `apply` reports them `UNSUPPORTED`, and `submit` refuses a request that holds one while `game.loadout.outfit` is off.

Hair, hair colour, eyebrow, teeth, eyes, head and body have no slot, because this version cannot undo them.

Capabilities, all off by default:

- `game.loadout.apply` and `game.loadout.weapons` have no production backend.
- `game.loadout.async` needs the Windows adapter, which is opt-in with `SCO_LOADOUT_ASYNC=1`, and all its signature rows resolved.
- `game.loadout.outfit` is on only with the async route installed and `SCO_LOADOUT_OUTFIT=1` set as well.

Under the HOLD above, production does not publish this table. C++ provides [`Loadout`](../include/scosdk/game/loadout.hpp); C# and Lua mutation are unsupported. See the [loadout API details](game/loadout.md).

## Raw handlers (1.1)

A raw handler is a call that takes and returns bytes: for data that doesn't fit a command's typed arguments and 256-byte reply (a list of entities, a transform, a buffer). The bytes' layout is the handler's contract, as a service table's is; put a size or version field first.

```c
static sco_result get_pose(const void* in, uint32_t in_size, void* out, uint32_t* out_size, void* ctx) {
    if (*out_size < sizeof(my_pose)) { *out_size = sizeof(my_pose); return SCO_TOO_MANY; }
    fill_pose((my_pose*)out);
    *out_size = sizeof(my_pose);
    return SCO_OK;
}
if (api->size >= offsetof(sco_api, register_raw) + sizeof(api->register_raw) && api->register_raw)
    api->register_raw(self, "nav.pose", "teleport", get_pose, NULL);

my_pose pose; uint32_t size = sizeof(pose);   /* in another plugin, on the game thread */
if (api->size >= offsetof(sco_api, invoke_raw) + sizeof(api->invoke_raw) &&
    api->invoke_raw && api->invoke_raw(self, "nav.pose", NULL, 0, &pose, &size) == SCO_OK) { ... }
```

- **Names** follow the command rule (`<plugin id>.<name>`) in their own namespace; a raw handler and a command may share a name.
- **Output:** `*inout_out_size` is the buffer's capacity on the way in and the bytes written on the way out. A handler that needs more sets it to the size it needs and answers `SCO_TOO_MANY`; pass `out = NULL` with `*inout_out_size = 0` to ask the size first. Pass `inout_out_size = NULL` when you want no output.
- **Calls** run now, on the game thread only (`SCO_WRONG_THREAD` elsewhere), after the capability check (`SCO_UNAVAILABLE`), under the handler's crash guard: a fault quarantines the handler's plugin (see [Faults](#services-11)) and the call answers `SCO_CRASHED` with no output.
- **Lifetime:** a plugin's handlers go when it unloads or crashes. The host keeps fn and ctx, never the bytes.

## Threading

- `tick` callbacks, `run_on_game_thread` tasks and commands run on the game's main thread, from sc-offline's `WH_GETMESSAGE` hook.
- `run_on_game_thread`, `subscribe`, `unsubscribe`, `status`, `log`, `register_command`, `invoke` and `list_commands` may be called from any thread.
- Ordinary unload and failed-load cleanup remove subscriptions, commands, queued tasks and queued `invoke` calls, and refuse later registration with the released handle. A failed load after a nested consumer obtained its table instead becomes `refused` with backing state retained and no owner release.
- What a fault does to a plugin is in [Services: Faults](#services-11). The guard contains faults in callouts, not arbitrary memory corruption; it is not a sandbox, and a fault that corrupts the stack may not be caught.

## Compatibility

Within major version 1:

- New functions go at the end of `sco_api`, new fields at the end of their struct, and `SCO_API_MINOR` goes up by one.
- Nothing is removed, renamed, retyped or reordered. Enum values keep their numbers; new values are added after the last.
- Declare the oldest minor your plugin **requires**, not necessarily the minor of its build
  headers. For a plugin that can run on ABI 1.0, build C/C++ with
  `-DSCO_PLUGIN_TARGET_API_MINOR=0` (MSVC: `/DSCO_PLUGIN_TARGET_API_MINOR=0`).
  Set `api = 1.0` in `plugin.ini` too: native manifests and native exports are checked
  separately. The host still refuses any declared minor above its own. C# can set the target
  in [`PluginExports.Query`](sdk-csharp.md#a-plugin); Lua uses the manifest alone.
- A lower target promises the plugin can run without newer functions. For an optional call,
  check that the host table covers the **whole** pointer before reading it, then check that
  it is non-null. For example, a 1.0 plugin can use service lookup when a newer host offers it:

  ```c
  if (api->size >= offsetof(sco_api, query_service) + sizeof(api->query_service) &&
      api->query_service) {
      /* Query the service version needed by the optional feature. */
  }
  ```

  C++ plugins can use `ApiCovers(offsetof(sco_api, query_service))`; C# uses
  `ApiCovers(ApiOffset.query_service)`. In either case check the pointer before calling it.
  For an optional C++ service-table member, use `sco::sdk::HasMember` on the returned
  `ServiceRef` and check the member pointer. Root ABI admission does not guarantee any service
  version, capability or member extent.

- The host reads only the fields the plugin's `size` covers in `sco_plugin_info` and `sco_command`, and reads `sco_arg_def` arrays with the plugin's `arg_def_size`.

[`tests/abi_v1.c`](../tests/abi_v1.c) enforces this. It pins, with static asserts, every struct's size and field offsets, every enum value and size, both version numbers, and the parameter types of every function and callback. `tools/test.sh` compiles it with `-Werror` as C11 and C++20 for the host, again with `-fshort-enums`, and for `x86_64-pc-windows-msvc`, so CI fails on any change. Since `sdk-v1.1.0` the file is append-only: an addition gets new lines, and an existing line never changes.

## Renderer-neutral widget service

`sco.widgets` is an optional, separate size-prefixed host service declared in
[`sco_widgets.h`](../include/sco_widgets.h). Its 1.0 base copies retained panels
and dispatches guarded game-thread events without exposing renderer types. The
source contract adds 1.1 subtree updates, capabilities and presentation tails;
1.2 stable node tags; 1.3 numeric slider presentation; and 1.4 canonical callback
event tags. The 1.4 extension changes neither the service table nor node layout.
Frozen `sco_api` 1.1 is unchanged.

Query the version required, check the complete extent and non-null pointer of each
service member, and use `capabilities` feature bits before relying on an extension.
For 1.4 tagged events, require both `SCO_WIDGETS_FEATURE_STABLE_TAGS` and
`SCO_WIDGETS_FEATURE_EVENT_TAG`; check `event->size` covers
`sco_widget_event_1_4` before reading its borrowed tag. A successful set/update
with a nonempty tag enables tagged events for that panel until complete replacement;
subtree removal does not reset it. Older hosts can accept node tags yet deliver
numeric-only events. Tag-free panels retain 1.0/1.1 event layouts.

See the [widget design](design/widgets.md), [UI guide](ui.md) and
[SDK widget guide](../sdk/docs/widgets.md) for the contract, language routes and
1.1–1.3 guidance. These describe source contracts; query the selected host and
use the bindings and documentation from the selected kit. SDK 2.4.1 adds widgets 1.4
(SDK 2.4.0 has 1.3), and source features do not establish runtime
or game support.

## ABI freeze

Version 1.1 is frozen: no change that would break a plugin built against the released header can land unnoticed. Three things hold it, all run by `tools/test.sh` and by CTest (`abi_v1`, `abi_freeze`, `test_plugins`), on Linux, macOS and Windows, in kernel-only builds too:

- **The layout pins** (`tests/abi_v1.c`, above): compile-time, so a broken build is the failure.
- **The golden surface** (`tests/abi/sco_api-v1.1.golden`): [`tools/abi_snapshot.py`](../tools/abi_snapshot.py) compiles a probe against `include/sco_api.h` and compares its `sizeof`, `_Alignof`, `offsetof`, enum-value and macro output with the golden — 96 lines covering every struct's size, alignment and field offsets, every enum value, both version macros, and the `sco_api` function pointer order. The golden also records the sha256 of `include/sco_api.h` **as released at tag `sdk-v1.1.0`**, which the tool checks on every run.
  Because the header's *bytes* have changed since that release (comments only — its licence note), the pin is the semantic surface, not the raw file: what is pinned byte for byte is the released header, by that sha256.
  **There is no auto-update.** The tool has no mode that writes the golden; on a difference it prints the diff and fails. A deliberate 1.x addition — a new field or function at the end of a struct, a new enum value after the last, `SCO_API_MINOR` up by one — gets its new lines hand-added to the golden in the same PR, with the reason in the PR body. That is what stops a PR from editing `tests/abi_v1.c` and the header together and calling it stable.
- **The old binary** ([`tests/fixtures/plugins/native/frozen_v11_plugin.c`](../tests/fixtures/plugins/native/frozen_v11_plugin.c)): at test time the header as released at `sdk-v1.1.0` is extracted from the tag and this plugin is compiled against *that* copy — never against the working tree — and laid out under `tests/out/frozen_v11/`. `tests/test_plugins.cpp` then loads it into the current host: it must load, take a tick through `subscribe`, answer its command, and unload once. Nothing binary is committed; the build makes it.

Within major version 1, growth means **appending a tail with a size check**: new fields and functions go at the end of their struct, and both sides check `size` (or `arg_def_size`) before reaching past what they were built against. Anything else — a removed or renamed field, a reordered function pointer, a changed offset or enum value, a struct that shrank — is a break, and the freeze is what makes it visible.

## Layout

On x64 (all sizes in bytes). `tests/abi_v1.c` is the source of truth.

| Type | Size | Fields (offset) |
|---|---|---|
| `sco_result`, `sco_log_level`, `sco_arg_type` | 4 | |
| `sco_arg` | 16 | `type` 0, `_pad` 4, `v` 8 |
| `sco_arg_def` | 24 | `name` 0, `type` 8, `_pad` 12, `help` 16 |
| `sco_command` | 72 | `size` 0, `_pad0` 4, `name` 8, `title` 16, `help` 24, `capability` 32, `args` 40, `nargs` 48, `arg_def_size` 52, `fn` 56, `ctx` 64 |
| `sco_api` | 128 | `size` 0, `major` 4, `minor` 6, `host_version` 8, `has` 16, `run_on_game_thread` 24, `subscribe` 32, `unsubscribe` 40, `status` 48, `log` 56, `register_command` 64, `invoke` 72, `list_commands` 80, `provide_service` 88, `query_service` 96, `release_service` 104, `invoke_raw` 112, `register_raw` 120 (1.0 hosts: 88) |
| `sco_plugin_info` | 32 | `size` 0, `api_major` 4, `api_minor` 6, `name` 8, `version` 16, `author` 24 |
