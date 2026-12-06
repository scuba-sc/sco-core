// sco::net UDP over Winsock (sco/net/udp.h): the real target. One of the files CONTRIBUTING lets
// include Windows headers.
#include "sco/net/udp.h"
#include "sco/net/scope.h"
#include <winsock2.h>
#include <ws2tcpip.h>
#include <mstcpip.h>
#include <cstring>

#ifndef SIO_UDP_CONNRESET   // older mingw headers
#define SIO_UDP_CONNRESET _WSAIOW(IOC_VENDOR, 12)
#endif

namespace sco::net::udp {

namespace {

SOCKET Fd(uintptr_t v) { return static_cast<SOCKET>(v); }

std::string WsaText(const char* what) { return std::string(what) + ": WSA error " + std::to_string(WSAGetLastError()); }

void ToEndpoint(const sockaddr_in& sa, Endpoint* out) {
    Endpoint e;
    e.family = Endpoint::kIpv4;
    e.port = ntohs(sa.sin_port);
    std::memcpy(e.addr, &sa.sin_addr.s_addr, 4);
    *out = e;
}

}  // namespace

std::unique_ptr<Socket> Socket::Open(uint16_t port, bool loopbackOnly, std::string* why) {
    Endpoint ep;
    ep.family = Endpoint::kIpv4;
    if (loopbackOnly) {
        ep.addr[0] = 127;
        ep.addr[3] = 1;
    }
    return OpenBound(port, ep, why);
}

std::unique_ptr<Socket> Socket::Open(uint16_t port, const std::string& bindAddress, std::string* why) {
    Endpoint ep;
    if (!ParseAddress(bindAddress, port, &ep) ||
        (!IsLan(ep) && !(ep.addr[0] == 100 && ep.addr[1] >= 64 && ep.addr[1] <= 127))) {
        if (why) *why = "bind: expected a numeric private, loopback, link-local or CGNAT IPv4 address";
        return nullptr;
    }
    return OpenBound(port, ep, why);
}

std::unique_ptr<Socket> Socket::OpenBound(uint16_t port, const Endpoint& bindEndpoint, std::string* why) {
    std::unique_ptr<Socket> s(new Socket);
    WSADATA wsa;
    if (WSAStartup(MAKEWORD(2, 2), &wsa) != 0) {
        if (why) *why = "WSAStartup failed";
        return nullptr;
    }
    const SOCKET fd = ::WSASocketW(AF_INET, SOCK_DGRAM, IPPROTO_UDP, nullptr, 0,
                                   WSA_FLAG_OVERLAPPED | WSA_FLAG_NO_HANDLE_INHERIT);
    if (fd == INVALID_SOCKET) {
        if (why) *why = WsaText("socket");
        WSACleanup();
        return nullptr;
    }
    s->fd_ = static_cast<uintptr_t>(fd);
    u_long nonBlocking = 1;
    BOOL noReset = FALSE;
    DWORD bytes = 0;
    sockaddr_in sa{};
    sa.sin_family = AF_INET;
    sa.sin_port = htons(port);
    std::memcpy(&sa.sin_addr.s_addr, bindEndpoint.addr, 4);
    int n = static_cast<int>(sizeof sa);
    // SO_EXCLUSIVEADDRUSE: no other socket can bind the same port and read the session's traffic.
    BOOL exclusive = TRUE;
    if (::setsockopt(fd, SOL_SOCKET, SO_EXCLUSIVEADDRUSE, reinterpret_cast<const char*>(&exclusive),
                     static_cast<int>(sizeof exclusive)) != 0 ||
        ::ioctlsocket(fd, FIONBIO, &nonBlocking) != 0 ||
        ::WSAIoctl(fd, SIO_UDP_CONNRESET, &noReset, sizeof noReset, nullptr, 0, &bytes, nullptr, nullptr) != 0 ||
        ::bind(fd, reinterpret_cast<const sockaddr*>(&sa), static_cast<int>(sizeof sa)) != 0 ||
        ::getsockname(fd, reinterpret_cast<sockaddr*>(&sa), &n) != 0) {
        if (why) *why = WsaText("bind");
        return nullptr;
    }
    // Same overflow as the POSIX socket: 8 peers burst between pumps.
    const int rcvbuf = 1 << 21;
    ::setsockopt(fd, SOL_SOCKET, SO_RCVBUF, reinterpret_cast<const char*>(&rcvbuf), sizeof rcvbuf);
    s->port_ = ntohs(sa.sin_port);
    return s;
}

Socket::~Socket() {
    if (fd_ == UINTPTR_MAX) return;
    ::closesocket(Fd(fd_));
    WSACleanup();
}

uint32_t Socket::RecvBufBytes() const {
    int v = 0;
    int n = sizeof v;
    return ::getsockopt(Fd(fd_), SOL_SOCKET, SO_RCVBUF, reinterpret_cast<char*>(&v), &n) == 0
        ? static_cast<uint32_t>(v) : 0u;
}

bool Socket::Send(const Endpoint& to, const uint8_t* data, size_t len) {
    if (to.family != Endpoint::kIpv4 || len > 0x7FFFFFFF) return false;
    sockaddr_in sa{};
    sa.sin_family = AF_INET;
    sa.sin_port = htons(to.port);
    std::memcpy(&sa.sin_addr.s_addr, to.addr, 4);
    const int r = ::sendto(Fd(fd_), reinterpret_cast<const char*>(data), static_cast<int>(len), 0,
                           reinterpret_cast<const sockaddr*>(&sa), static_cast<int>(sizeof sa));
    return r == static_cast<int>(len);
}

bool Socket::Receive(Endpoint* from, uint8_t* buf, size_t cap, size_t* len) {
    return ReceiveImpl(from, buf, cap, len, true);
}

bool Socket::ReceiveOnce(Endpoint* from, uint8_t* buf, size_t cap, size_t* len) {
    return ReceiveImpl(from, buf, cap, len, false);
}

bool Socket::ReceiveImpl(Endpoint* from, uint8_t* buf, size_t cap, size_t* len, bool retry) {
    const int c = cap > 0x7FFFFFFF ? 0x7FFFFFFF : static_cast<int>(cap);
    do {
        sockaddr_in sa{};
        int n = static_cast<int>(sizeof sa);
        const int r = ::recvfrom(Fd(fd_), reinterpret_cast<char*>(buf), c, 0, reinterpret_cast<sockaddr*>(&sa), &n);
        if (r == SOCKET_ERROR) {
            const int e = WSAGetLastError();
            if (e == WSAEMSGSIZE) {   // cut to cap: the session drops it
                if (sa.sin_family == AF_INET) ToEndpoint(sa, from);
                else if (retry) continue;
                else *from = {};
                *len = cap + 1;
                return true;
            }
            if (e == WSAECONNRESET || e == WSAEINTR) continue;
            return false;   // WSAEWOULDBLOCK: nothing waiting
        }
        if (sa.sin_family != AF_INET) continue;
        ToEndpoint(sa, from);
        *len = static_cast<size_t>(r);
        return true;
    } while (retry);
    return false;
}

bool Socket::Wait(uint32_t ms) {
    WSAPOLLFD p{};
    p.fd = Fd(fd_);
    p.events = POLLRDNORM;
    const INT timeout = ms > 0x7FFFFFFFu ? 0x7FFFFFFF : static_cast<INT>(ms);
    return ::WSAPoll(&p, 1, timeout) > 0 && (p.revents & POLLRDNORM);
}

}  // namespace sco::net::udp
