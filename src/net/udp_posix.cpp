// sco::net UDP over BSD sockets (sco/net/udp.h): Linux and macOS, for the tests.
#include "sco/net/udp.h"
#include "sco/net/scope.h"
#include <arpa/inet.h>
#include <cerrno>
#include <cstring>
#include <fcntl.h>
#include <netinet/in.h>
#include <poll.h>
#include <sys/socket.h>
#include <sys/uio.h>
#include <unistd.h>

namespace sco::net::udp {

namespace {

int Fd(uintptr_t v) { return static_cast<int>(v); }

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
#ifdef SOCK_CLOEXEC
    const int fd = ::socket(AF_INET, SOCK_DGRAM | SOCK_CLOEXEC, 0);
#else
    const int fd = ::socket(AF_INET, SOCK_DGRAM, 0);
#endif
    if (fd < 0) {
        if (why) *why = std::string("socket: ") + std::strerror(errno);
        return nullptr;
    }
    s->fd_ = static_cast<uintptr_t>(fd);
#ifndef SOCK_CLOEXEC
    if (::fcntl(fd, F_SETFD, FD_CLOEXEC) < 0) {
        if (why) *why = std::string("close-on-exec: ") + std::strerror(errno);
        return nullptr;
    }
#endif
    const int flags = ::fcntl(fd, F_GETFL, 0);
    sockaddr_in sa{};
    sa.sin_family = AF_INET;
    sa.sin_port = htons(port);
    std::memcpy(&sa.sin_addr.s_addr, bindEndpoint.addr, 4);
    socklen_t n = sizeof sa;
    if (flags < 0 || ::fcntl(fd, F_SETFL, flags | O_NONBLOCK) < 0 ||
        ::bind(fd, reinterpret_cast<const sockaddr*>(&sa), sizeof sa) < 0 ||
        ::getsockname(fd, reinterpret_cast<sockaddr*>(&sa), &n) < 0) {
        if (why) *why = std::string("bind: ") + std::strerror(errno);
        return nullptr;
    }
    // A burst between pumps overflows the 213KB Linux default rcvbuf, so the kernel
    // drops unreliable datagrams. FORCE needs CAP_NET_ADMIN; RCVBUF clamps to rmem_max.
    const int rcvbuf = 1 << 21;
#ifdef __linux__
    ::setsockopt(fd, SOL_SOCKET, SO_RCVBUFFORCE, &rcvbuf, sizeof rcvbuf);
#endif
    ::setsockopt(fd, SOL_SOCKET, SO_RCVBUF, &rcvbuf, sizeof rcvbuf);
    s->port_ = ntohs(sa.sin_port);
    return s;
}

Socket::~Socket() { if (fd_ != UINTPTR_MAX) ::close(Fd(fd_)); }

uint32_t Socket::RecvBufBytes() const {
    int v = 0;
    socklen_t n = sizeof v;
    return ::getsockopt(Fd(fd_), SOL_SOCKET, SO_RCVBUF, &v, &n) == 0 ? static_cast<uint32_t>(v) : 0u;
}

bool Socket::Send(const Endpoint& to, const uint8_t* data, size_t len) {
    if (to.family != Endpoint::kIpv4) return false;
    sockaddr_in sa{};
    sa.sin_family = AF_INET;
    sa.sin_port = htons(to.port);
    std::memcpy(&sa.sin_addr.s_addr, to.addr, 4);
    const ssize_t r = ::sendto(Fd(fd_), data, len, 0, reinterpret_cast<const sockaddr*>(&sa), sizeof sa);
    return r == static_cast<ssize_t>(len);
}

bool Socket::Receive(Endpoint* from, uint8_t* buf, size_t cap, size_t* len) {
    return ReceiveImpl(from, buf, cap, len, true);
}

bool Socket::ReceiveOnce(Endpoint* from, uint8_t* buf, size_t cap, size_t* len) {
    return ReceiveImpl(from, buf, cap, len, false);
}

bool Socket::ReceiveImpl(Endpoint* from, uint8_t* buf, size_t cap, size_t* len, bool retry) {
    do {
        sockaddr_in sa{};
        iovec iov{ buf, cap };
        msghdr msg{};
        msg.msg_name = &sa;
        msg.msg_namelen = sizeof sa;
        msg.msg_iov = &iov;
        msg.msg_iovlen = 1;
        const ssize_t r = ::recvmsg(Fd(fd_), &msg, 0);
        if (r < 0) {
            if (errno == EINTR) continue;
            return false;   // EAGAIN: nothing waiting; anything else is a loss to the session
        }
        if (sa.sin_family != AF_INET) continue;
        ToEndpoint(sa, from);
        *len = (msg.msg_flags & MSG_TRUNC) ? cap + 1 : static_cast<size_t>(r);
        return true;
    } while (retry);
    return false;
}

bool Socket::Wait(uint32_t ms) {
    pollfd p{ Fd(fd_), POLLIN, 0 };
    const int timeout = ms > 0x7FFFFFFFu ? 0x7FFFFFFF : static_cast<int>(ms);
    return ::poll(&p, 1, timeout) > 0 && (p.revents & POLLIN);
}

}  // namespace sco::net::udp
