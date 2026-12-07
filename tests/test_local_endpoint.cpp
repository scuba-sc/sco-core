// SPDX-License-Identifier: GPL-3.0-only
// Real app, owner lifetime and UDP sockets; no Rules host or game required.
#include "sco/app.h"
#include "sco/host.h"
#include "sco/local_endpoint.h"
#include "sco/log.h"
#include "sco/net/udp.h"
#include "scosdk/local_endpoint.hpp"
#include <array>
#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <iterator>
#include <span>
#ifndef _WIN32
#include <sys/wait.h>
#include <unistd.h>
#endif

namespace {
namespace app = sco::app;
namespace local = sco::local_endpoint;
namespace P = sco::plugins;
using sco::Result;
using sco::net::Endpoint;
using sco::net::udp::Socket;
using sco::sdk::LocalEndpoint;

#define CHECK(expr) do { \
    if (!(expr)) { std::fprintf(stderr, "FAIL %s:%d: %s\n", __FILE__, __LINE__, #expr); return false; } \
} while (0)

constexpr char kService[] = "sco.local_endpoint";
constexpr uint32_t kDepth = SCO_LOCAL_ENDPOINT_QUEUE_DEPTH;
constexpr uint32_t kMax = SCO_LOCAL_ENDPOINT_MAX_DATAGRAM;
const sco_api* g_api;

template <unsigned N>
const sco_plugin_info* Query() {
    static const sco_plugin_info info{
        sizeof(info), SCO_API_MAJOR, SCO_API_MINOR,
        N == 0 ? "endpoint_owner" : N == 1 ? "endpoint_other" : "endpoint_release", "1.0.0", "tests"};
    return &info;
}

sco_result Load(const sco_api* api, sco_plugin*) { g_api = api; return SCO_OK; }
void Unload() {}

constexpr P::Builtin kBuiltins[] = {
    {"endpoint_owner", Query<0>, Load, Unload},
    {"endpoint_other", Query<1>, Load, Unload},
};
constexpr P::Builtin kReleaseProbe{"endpoint_release", Query<2>, Load, Unload};

app::Platform Platform() {
    app::Platform pf;
    pf.hostVersion = "test-local-endpoint";
    pf.pluginsEnabled = false;
    pf.builtins = kBuiltins;
    pf.nBuiltins = std::size(kBuiltins);
    return pf;
}

void Tick() {
    static uint32_t ms = 0;
    app::Tick(++ms);
}

Endpoint Loopback(uint16_t port) { return {Endpoint::kIpv4, 0, port, {127, 0, 0, 1}}; }

// The service socket is intentionally not exposed. Drive its receive pump up to
// a deadline instead of assuming the OS completes delivery before send returns.
bool PumpUntil(LocalEndpoint& endpoint, uint64_t id, uint32_t queued, uint64_t dropped) {
    using Clock = std::chrono::steady_clock;
    const auto deadline = Clock::now() + std::chrono::milliseconds(500);
    do {
        Tick();
        sco_local_endpoint_receipt r{};
        CHECK(endpoint.Poll(id, r) == SCO_OK);
        if (r.rx_queued == queued && r.rx_dropped == dropped) return true;
        if (r.rx_queued > queued || r.rx_dropped > dropped) break;
    } while (Clock::now() < deadline);
    return false;
}

bool TestDefaultAbsent() {
    CHECK(app::Start(Platform()));
    CHECK(g_api && g_api->query_service);
    const void* raw = nullptr;
    CHECK(g_api->query_service(kService, SCO_LOCAL_ENDPOINT_VERSION_1_0, &raw) == SCO_NOT_FOUND && !raw);
    CHECK(app::Stop() == Result::Ok);
    return true;
}

bool TestDatagrams(Socket& peer, Socket& foreign, const sco_local_endpoint_v1& table, sco_plugin* self,
                   LocalEndpoint& endpoint, uint64_t id, Endpoint& source) {
    std::array<uint8_t, kMax + 1> oversized{};
    CHECK(table.send(self, id, oversized.data(), kMax + 1) == SCO_BAD_ARG);
    CHECK(table.send(self, id, oversized.data(), 0) == SCO_BAD_ARG);
    CHECK(table.send(self, id, nullptr, 1) == SCO_BAD_ARG);

    std::array<uint8_t, kMax> payload{};
    payload.front() = 0x61;
    payload.back() = 0x7a;
    const auto expected = payload;
    CHECK(endpoint.Send(id, std::as_bytes(std::span{payload})) == SCO_OK);
    payload.fill(0xff);
    for (uint8_t i = 1; i < kDepth; ++i) CHECK(table.send(self, id, &i, 1) == SCO_OK);
    CHECK(table.send(self, id, payload.data(), 1) == SCO_TOO_MANY);
    sco_local_endpoint_receipt r{};
    CHECK(endpoint.Poll(id, r) == SCO_OK && r.state == SCO_LOCAL_ENDPOINT_OPEN && r.tx_queued == kDepth);
    CHECK(!peer.Wait(0)); // a successful Send has only queued a copy

    Tick();
    CHECK(peer.Wait(500));
    size_t len = 0;
    CHECK(peer.Receive(&source, payload.data(), payload.size(), &len));
    CHECK(source.port != 0 && source.port != peer.Port() && source == Loopback(source.port));
    CHECK(len == expected.size() && payload == expected);
    for (uint8_t i = 1; i < kDepth; ++i) {
        Endpoint from;
        CHECK(peer.Wait(500));
        CHECK(peer.Receive(&from, payload.data(), payload.size(), &len));
        CHECK(from == source && len == 1 && payload.front() == i);
    }
    CHECK(!peer.Wait(0));
    CHECK(endpoint.Poll(id, r) == SCO_OK && r.tx_queued == 0 && r.rx_queued == 0);

    CHECK(foreign.Send(source, expected.data(), 1));
    CHECK(peer.Send(source, oversized.data(), oversized.size()));
    CHECK(peer.Send(source, expected.data(), 0));
    CHECK(peer.Send(source, expected.data(), expected.size()));
    CHECK(PumpUntil(endpoint, id, 1, 3)); // foreign port, overlong and empty are all discarded
    uint8_t sentinel = 0xcc;
    uint32_t bytes = 1;
    CHECK(table.receive(self, id, &sentinel, &bytes) == SCO_TOO_MANY && bytes == kMax && sentinel == 0xcc);
    bytes = 0;
    CHECK(table.receive(self, id, nullptr, &bytes) == SCO_TOO_MANY && bytes == kMax);
    CHECK(endpoint.Poll(id, r) == SCO_OK && r.rx_queued == 1 && r.rx_dropped == 3);
    CHECK(endpoint.Receive(id, std::as_writable_bytes(std::span{payload}), bytes) == SCO_OK);
    CHECK(bytes == kMax && payload == expected);
    CHECK(table.receive(self, id, payload.data(), &bytes) == SCO_NOT_FOUND && bytes == kMax);

    for (uint8_t i = 0; i < kDepth; ++i) CHECK(peer.Send(source, &i, 1));
    CHECK(PumpUntil(endpoint, id, kDepth, 3));
    CHECK(peer.Send(source, &sentinel, 1));
    CHECK(PumpUntil(endpoint, id, kDepth, 4));
    for (uint8_t i = 0; i < kDepth - 1; ++i) {
        bytes = 1;
        CHECK(table.receive(self, id, &sentinel, &bytes) == SCO_OK && bytes == 1 && sentinel == i);
    }
    // Close rather than pumping the last queued receive and transmit.
    CHECK(table.send(self, id, &sentinel, 1) == SCO_OK);
    CHECK(endpoint.Poll(id, r) == SCO_OK && r.rx_queued == 1 && r.tx_queued == 1);
    sco_local_endpoint_receipt closed{};
    CHECK(endpoint.Close(id, closed) == SCO_OK && closed.state == SCO_LOCAL_ENDPOINT_CLOSED);
    CHECK(closed.rx_queued == 0 && closed.tx_queued == 0);
    CHECK(closed.rx_dropped == r.rx_dropped + 1 && closed.tx_dropped == r.tx_dropped + 1);
    CHECK(endpoint.Poll(id, r) == SCO_NOT_FOUND && endpoint.Close(id, closed) == SCO_NOT_FOUND);
    CHECK(Socket::Open(source.port, true, nullptr));
    Tick();
    CHECK(!peer.Wait(0));
    return true;
}

// Learn the endpoint's local address from a real datagram. Leave receive and
// transmit data queued, so a cleanup operation must discard both, not flush.
bool QueueForRetirement(Socket& peer, LocalEndpoint& endpoint, uint64_t id, Endpoint& source) {
    const std::array marker{uint8_t{0x5a}};
    CHECK(endpoint.Send(id, std::as_bytes(std::span{marker})) == SCO_OK);
    Tick();
    CHECK(peer.Wait(500));
    uint8_t got = 0;
    size_t len = 0;
    CHECK(peer.Receive(&source, &got, 1, &len) && len == 1 && got == marker.front());
    CHECK(source.port != 0 && source == Loopback(source.port));
    CHECK(!Socket::Open(source.port, true, nullptr)); // still exclusively owned
    CHECK(peer.Send(source, marker.data(), marker.size()));
    CHECK(PumpUntil(endpoint, id, 1, 0));
    CHECK(endpoint.Send(id, std::as_bytes(std::span{marker})) == SCO_OK);
    return true;
}

bool TestRelease(Socket& peer, const sco_local_endpoint_v1& table) {
    // Give the real loader a separate row so we can retire one owner while the
    // app is still running. Do not call Release on a row app::Stop still owns.
    auto plugin = P::FromBuiltin(kReleaseProbe);
    auto* self = sco::host::NewPlugin(kReleaseProbe.id);
    CHECK(P::LoadBuiltin(plugin, g_api, self, P::Options{}));
    LocalEndpoint endpoint;
    CHECK(endpoint.Open(g_api, self) == SCO_OK && local::Grant(self, peer.Port()) == Result::Ok);
    uint64_t id = 0;
    CHECK(endpoint.Attach(peer.Port(), id) == SCO_OK);
    Endpoint source;
    CHECK(QueueForRetirement(peer, endpoint, id, source));
    P::UnloadOne(plugin);
    CHECK(plugin.state == P::State::Unloaded);
    // Rebind before any tick: owner release itself must have unbound the socket.
    CHECK(Socket::Open(source.port, true, nullptr));
    sco_local_endpoint_receipt r{};
    r.size = sizeof(r);
    CHECK(table.poll(self, id, &r) == SCO_BAD_ARG);
    CHECK(local::Grant(self, peer.Port()) == Result::BadArg);
    Tick();
    CHECK(!peer.Wait(0));
    return true;
}

#ifndef _WIN32
bool TestCloseOnExec(const char* exe, Socket& peer, sco_plugin* self, LocalEndpoint& endpoint) {
    uint64_t id = 0;
    Endpoint source;
    CHECK(local::Grant(self, peer.Port()) == Result::Ok && endpoint.Attach(peer.Port(), id) == SCO_OK);
    CHECK(QueueForRetirement(peer, endpoint, id, source));
    char port[6];
    std::snprintf(port, sizeof(port), "%u", static_cast<unsigned>(source.port));
    int gate[2];
    CHECK(::pipe(gate) == 0);
    const pid_t child = ::fork();
    if (child == 0) {
        ::close(gate[1]);
        if (gate[0] != STDIN_FILENO) {
            if (::dup2(gate[0], STDIN_FILENO) < 0) ::_exit(126);
            ::close(gate[0]);
        }
        ::execl(exe, exe, "--bind-after-exec", port, static_cast<char*>(nullptr));
        ::_exit(127);
    }
    ::close(gate[0]);
    const Result revoked = local::Revoke(self);
    ::close(gate[1]); // child tries rebind only after the host closes its copy
    CHECK(child > 0);
    int status = 0;
    CHECK(::waitpid(child, &status, 0) == child);
    CHECK(revoked == Result::Ok && WIFEXITED(status) && WEXITSTATUS(status) == 0);
    return true;
}
#endif

bool TestEnabled([[maybe_unused]] const char* exe) {
    auto pf = Platform();
    pf.localEndpoint = true;
    CHECK(app::Start(pf));
    const auto& rows = app::Plugins();
    CHECK(rows.size() == 2 && rows[0].state == P::State::Loaded && rows[1].state == P::State::Loaded);
    auto* self = rows[0].self;
    auto* other = rows[1].self;
    CHECK(self && other && self != other && g_api && g_api->query_service);
    const void* raw = nullptr;
    CHECK(g_api->query_service(kService, SCO_LOCAL_ENDPOINT_VERSION_1_0, &raw) == SCO_OK && raw);
    const auto& table = *static_cast<const sco_local_endpoint_v1*>(raw);
    CHECK(table.size >= sizeof(table));
    CHECK(table.attach && table.send && table.receive && table.poll && table.close);
    LocalEndpoint endpoint;
    CHECK(endpoint.Open(g_api, self) == SCO_OK);

    auto peer = Socket::Open(0, true, nullptr);
    auto foreign = Socket::Open(0, true, nullptr);
    CHECK(peer && foreign && peer->Port() != 0 && foreign->Port() != 0 && peer->Port() != foreign->Port());
    const uint32_t port = peer->Port();
    sco_local_endpoint_target target{sizeof(target), port};
    const sco_local_endpoint_target shortTarget{sizeof(target) - 1, port};
    uint64_t id = 999;
    CHECK(table.attach(self, &shortTarget, &id) == SCO_BAD_ARG && id == 0);
    id = 999;
    CHECK(table.attach(self, nullptr, &id) == SCO_BAD_ARG && id == 0);
    CHECK(endpoint.Attach(0, id) == SCO_BAD_ARG && endpoint.Attach(65536, id) == SCO_BAD_ARG);
    CHECK(table.attach(nullptr, &target, &id) == SCO_BAD_ARG && id == 0);
    CHECK(table.attach(self, &target, &id) == SCO_UNAVAILABLE && id == 0);
    CHECK(local::Grant(self, 65536) == Result::BadArg);
    CHECK(local::Grant(self, port) == Result::Ok);
    CHECK(local::Grant(self, foreign->Port()) == Result::BadArg);
    CHECK(local::Revoke(self) == Result::Ok);
    CHECK(local::Revoke(self) == Result::NotFound);
    CHECK(table.attach(self, &target, &id) == SCO_UNAVAILABLE && id == 0);
    CHECK(local::Grant(self, port) == Result::Ok);
    id = 999;
    CHECK(table.attach(other, &target, &id) == SCO_UNAVAILABLE && id == 0);
    CHECK(endpoint.Attach(foreign->Port(), id) == SCO_UNAVAILABLE && id == 0);
    CHECK(endpoint.Attach(port, id) == SCO_OK && id != 0);
    uint64_t unused = 999;
    CHECK(table.attach(self, &target, &unused) == SCO_UNAVAILABLE && unused == 0);
    sco_local_endpoint_receipt r{};
    r.size = sizeof(r);
    uint8_t byte = 0;
    uint32_t bytes = 1;
    CHECK(table.poll(other, id, &r) == SCO_NOT_FOUND);
    CHECK(table.close(other, id, &r) == SCO_NOT_FOUND);
    CHECK(table.send(other, id, &byte, 1) == SCO_NOT_FOUND);
    CHECK(table.receive(other, id, &byte, &bytes) == SCO_NOT_FOUND && bytes == 1);
    r.size = sizeof(r) - 1;
    CHECK(table.close(self, id, &r) == SCO_BAD_ARG);

    Endpoint source;
    CHECK(TestDatagrams(*peer, *foreign, table, self, endpoint, id, source));
    CHECK(endpoint.Attach(port, unused) == SCO_UNAVAILABLE);
    CHECK(local::Grant(self, port) == Result::Ok);
    uint64_t fresh = 0;
    CHECK(endpoint.Attach(port, fresh) == SCO_OK && fresh != 0 && fresh != id);
    CHECK(endpoint.Poll(id, r) == SCO_NOT_FOUND);
    uint32_t unchanged = 99;
    std::array<std::byte, 1> empty{};
    CHECK(endpoint.Receive(fresh, empty, unchanged) == SCO_NOT_FOUND && unchanged == 99);
    const sco_local_endpoint_receipt sentinel{4, 9, 10, 11, 12, 13};
    auto refused = sentinel;
    CHECK(endpoint.Poll(id, refused) == SCO_NOT_FOUND && std::memcmp(&refused, &sentinel, sizeof(refused)) == 0);
    CHECK(endpoint.Close(id, refused) == SCO_NOT_FOUND && std::memcmp(&refused, &sentinel, sizeof(refused)) == 0);
    CHECK(QueueForRetirement(*peer, endpoint, fresh, source));
    CHECK(local::Revoke(self) == Result::Ok && endpoint.Poll(fresh, r) == SCO_NOT_FOUND);
    CHECK(Socket::Open(source.port, true, nullptr));
    Tick();
    CHECK(!peer->Wait(0));
    CHECK(TestRelease(*peer, table));
#ifndef _WIN32
    CHECK(TestCloseOnExec(exe, *peer, self, endpoint));
#endif

    CHECK(local::Grant(self, port) == Result::Ok && endpoint.Attach(port, fresh) == SCO_OK);
    CHECK(QueueForRetirement(*peer, endpoint, fresh, source));
    CHECK(app::Stop() == Result::Ok);
    CHECK(Socket::Open(source.port, true, nullptr));
    CHECK(!peer->Wait(0));
    CHECK(!sco::ServiceExists(kService));
    unused = 999;
    CHECK(table.attach(self, &target, &unused) == SCO_UNAVAILABLE && unused == 0);
    CHECK(table.send(self, fresh, &byte, 1) == SCO_UNAVAILABLE);
    CHECK(table.receive(self, fresh, &byte, &bytes) == SCO_UNAVAILABLE && bytes == 1);
    CHECK(endpoint.Poll(fresh, r) == SCO_UNAVAILABLE && endpoint.Close(fresh, r) == SCO_UNAVAILABLE);
    CHECK(endpoint.Receive(fresh, empty, unchanged) == SCO_UNAVAILABLE && unchanged == 99);
    CHECK(endpoint.Poll(fresh, refused) == SCO_UNAVAILABLE && std::memcmp(&refused, &sentinel, sizeof(refused)) == 0);
    CHECK(endpoint.Close(fresh, refused) == SCO_UNAVAILABLE && std::memcmp(&refused, &sentinel, sizeof(refused)) == 0);
    return true;
}

Socket* g_startupPeer;
Endpoint g_startupSource;
uint64_t g_startupEndpoint;
sco_plugin* g_startupOwner;
LocalEndpoint g_startupClient;

sco_result AttachDuringStartup(const sco_api* api, sco_plugin* self) {
    g_startupOwner = self;
    const auto port = g_startupPeer->Port();
    const std::array marker{uint8_t{0x5a}};
    if (g_startupClient.Open(api, self) != SCO_OK || local::Grant(self, port) != Result::Ok ||
        g_startupClient.Attach(port, g_startupEndpoint) != SCO_OK ||
        g_startupClient.Send(g_startupEndpoint, std::as_bytes(std::span{marker})) != SCO_OK) return SCO_FAILED;
    local::Tick(); // only the transport, not application callbacks, during plugin load
    uint8_t got = 0;
    size_t len = 0;
    if (!g_startupPeer->Wait(500) || !g_startupPeer->Receive(&g_startupSource, &got, 1, &len) ||
        len != 1 || got != marker.front()) return SCO_FAILED;
    return SCO_OK;
}

void FailStartupSummary(const char* line) {
    if (std::strstr(line, " found, 1 loaded (plugins = off)") && g_startupSource.port != 0)
        throw Result::Failed;
}

bool TestFailedStartup() {
    auto peer = Socket::Open(0, true, nullptr);
    CHECK(peer);
    g_startupPeer = peer.get();
    const P::Builtin builtin{"endpoint_owner", Query<0>, AttachDuringStartup, Unload};
    auto pf = Platform();
    pf.localEndpoint = true;
    pf.builtins = &builtin;
    pf.nBuiltins = 1;
    sco::SetLogSink(FailStartupSummary);
    const auto started = app::StartDetailed(pf);
    sco::SetLogSink(nullptr);
    CHECK(started == app::StartResult::RetainDependencies && g_startupSource.port != 0);
    CHECK(app::Stop() == Result::Failed); // retained startup never reaches ordinary teardown
    CHECK(Socket::Open(g_startupSource.port, true, nullptr)); // the failed start itself released the port
    sco_local_endpoint_receipt receipt{};
    CHECK(g_startupClient.Poll(g_startupEndpoint, receipt) == SCO_UNAVAILABLE);
    CHECK(local::Grant(g_startupOwner, peer->Port()) == Result::Unavailable);
    return true;
}
}  // namespace

int main([[maybe_unused]] int argc, char** argv) {
#ifndef _WIN32
    if (argc == 3 && std::strcmp(argv[1], "--bind-after-exec") == 0) {
        char c;
        if (::read(STDIN_FILENO, &c, 1) != 0) return 1;
        return Socket::Open(static_cast<uint16_t>(std::strtoul(argv[2], nullptr, 10)), true, nullptr) ? 0 : 1;
    }
#endif
    if (TestDefaultAbsent() && TestEnabled(argv[0]) && TestFailedStartup()) return 0;
    (void)app::Stop();
    return 1;
}
