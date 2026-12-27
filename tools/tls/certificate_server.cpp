// One loopback connection per process. Link only the test executable to BoringSSL.
#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <winsock2.h>
using SocketFd = SOCKET;
static inline void CloseSocket(SocketFd fd) { closesocket(fd); }
#else
#include <arpa/inet.h>
#include <netinet/in.h>
#include <sys/socket.h>
#include <unistd.h>
using SocketFd = int;
static constexpr SocketFd INVALID_SOCKET = -1;
static inline void CloseSocket(SocketFd fd) { close(fd); }
#endif
#include <openssl/bytestring.h>
#include <openssl/err.h>
#include <openssl/ssl.h>

#include <cstdio>
#include <cstring>
#include <fstream>
#include <iterator>
#include <string>

namespace {
constexpr uint16_t kBrotli = 2;  // RFC 8879
std::string plain, encoded;
int message = 0, algorithm = 0, declared = 0, compressed = 0, alert = 0;

std::string Read(const char* path) {
    std::ifstream input(path, std::ios::binary);
    return {std::istreambuf_iterator<char>(input), {}};
}

int Compress(SSL*, CBB* out, const uint8_t* src, size_t size) {
    // The test driver pre-compresses the exact TLS 1.3 Certificate body.
    if (plain.size() != size || std::memcmp(plain.data(), src, size) != 0) return 0;
    return CBB_add_bytes(out, reinterpret_cast<const uint8_t*>(encoded.data()), encoded.size());
}

void Observe(int writing, int, int type, const void* data, size_t size, SSL*, void*) {
    const auto* p = static_cast<const uint8_t*>(data);
    if (!writing && type == SSL3_RT_ALERT && size == 2) alert = p[1];
    if (!writing || type != SSL3_RT_HANDSHAKE || size < 4) return;
    if (p[0] == SSL3_MT_CERTIFICATE) message = p[0];
    if (p[0] == SSL3_MT_COMPRESSED_CERTIFICATE && size >= 12) {
        message = p[0];
        algorithm = (p[4] << 8) | p[5];
        declared = (p[6] << 16) | (p[7] << 8) | p[8];
        compressed = static_cast<int>(size - 12);
    }
}
}  // namespace

int main(int argc, char** argv) {
#ifdef _WIN32
    WSADATA wsa;
    if (WSAStartup(MAKEWORD(2, 2), &wsa) != 0) return 1;
#endif
    bssl::UniquePtr<SSL_CTX> ctx(SSL_CTX_new(TLS_method()));
    if (!ctx || !SSL_CTX_set_min_proto_version(ctx.get(), TLS1_3_VERSION) ||
        !SSL_CTX_set_max_proto_version(ctx.get(), TLS1_3_VERSION) ||
        !SSL_CTX_use_certificate_file(ctx.get(), "ca.pem", SSL_FILETYPE_PEM) ||
        !SSL_CTX_use_PrivateKey_file(ctx.get(), "key.pem", SSL_FILETYPE_PEM)) {
        ERR_print_errors_fp(stderr);
        return 2;
    }
    if (argc == 2) {
        plain = Read("body.bin");
        encoded = Read(argv[1]);
        if (plain.empty() || encoded.empty() ||
            !SSL_CTX_add_cert_compression_alg(ctx.get(), kBrotli, Compress, nullptr)) return 3;
    }
    SSL_CTX_set_msg_callback(ctx.get(), Observe);
    SocketFd listener = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    sockaddr_in local{};
    local.sin_family = AF_INET;
    local.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
#ifdef _WIN32
    int len = sizeof(local);
#else
    socklen_t len = sizeof(local);
#endif
    auto* addr = reinterpret_cast<sockaddr*>(&local);
    if (bind(listener, addr, len) || listen(listener, 1) || getsockname(listener, addr, &len)) return 4;
    std::printf("%u\n", static_cast<unsigned>(ntohs(local.sin_port)));
    std::fflush(stdout);
    SocketFd peer = accept(listener, nullptr, nullptr);
    CloseSocket(listener);
    bssl::UniquePtr<SSL> ssl(SSL_new(ctx.get()));
    if (peer == INVALID_SOCKET || !ssl || !SSL_set_fd(ssl.get(), static_cast<int>(peer))) return 5;
    bool accepted = SSL_accept(ssl.get()) == 1;
    if (accepted) {
        char request[4096];
        constexpr char reply[] = "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 2\r\n\r\nok";
        if (SSL_read(ssl.get(), request, sizeof(request)) <= 0 ||
            SSL_write(ssl.get(), reply, sizeof(reply) - 1) != sizeof(reply) - 1) return 6;
        SSL_shutdown(ssl.get());
    }
    CloseSocket(peer);
    if (!message) {
        ERR_print_errors_fp(stderr);
        return 7;
    }
    std::printf("{\"accepted\":%s,\"message\":%d,\"algorithm\":%d,\"declared\":%d,"
                "\"compressed\":%d,\"peer_alert\":%d}\n",
                accepted ? "true" : "false", message, algorithm, declared, compressed, alert);
}
