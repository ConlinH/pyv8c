// Public v16 client: no V8 headers, Python, or runtime-private entry points.
#include "host_abi.h"
#include "resource_abi.h"
#ifdef _WIN32
#include <winsock2.h>
#pragma comment(lib, "Ws2_32.lib")
#else
#include <arpa/inet.h>
#include <netinet/in.h>
#include <sys/select.h>
#include <sys/socket.h>
#include <sys/time.h>
#include <unistd.h>
#endif
#include <atomic>
#include <iostream>
#include <stdexcept>
#include <string>
#include <string_view>

namespace {
using Id = std::uint64_t;
constexpr Id budget = 5'000'000'000;
constexpr int closed = 4, unsupported = 10, pending = 12, duplicate = 13, timed_out = 14;
void Check(bool ok, const char* message) {
  if (!ok) throw std::runtime_error(message);
}
#define OK(call) Check((call) == 0, #call)

template<class T, void (*Destroy)(T*)>
struct Lease {
  T* value{};
  ~Lease() { Destroy(value); }
  operator T*() const { return value; }
  T** out() { Destroy(value); value = nullptr; return &value; }
};
using Operation = Lease<HostOperation, nr_operation_destroy>;
struct Reply : HostReply {
  Reply() : HostReply{} {}
  ~Reply() { nr_reply_free(this); }
  HostReply* out() { nr_reply_free(this); return this; }
  std::string_view text() const { return {data ? data : "", size}; }
};
struct Network { std::string ua, languages; };
std::atomic<int> released{};
int Title(void*, const char*, std::size_t, ExtensionResult* out) {
  *out = {R"("native")", 8, [](const char*, std::size_t) { ++released; }};
  return 0;
}

// A single loopback HTTP exchange covers the borrowed request and binary HPR1
// response contracts without an external server or a background test worker.
void TestRequest(PageHost* page, Id id) {
#ifdef _WIN32
  struct Winsock { ~Winsock() { WSACleanup(); } };
  struct Socket { SOCKET value; ~Socket() { closesocket(value); } };
  WSADATA data{};
  OK(WSAStartup(MAKEWORD(2, 2), &data));
  Winsock cleanup;
  Socket server{socket(AF_INET, SOCK_STREAM, IPPROTO_TCP)};
  sockaddr_in local{};
  local.sin_family = AF_INET;
  local.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
  int size = sizeof(local);
#else
  struct Socket { int value; ~Socket() { if (value >= 0) close(value); } };
  Socket server{socket(AF_INET, SOCK_STREAM, IPPROTO_TCP)};
  Check(server.value >= 0, "socket");
  sockaddr_in local{};
  local.sin_family = AF_INET;
  local.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
  socklen_t size = sizeof(local);
#endif
  auto* address = reinterpret_cast<sockaddr*>(&local);
  OK(bind(server.value, address, size));
  OK(getsockname(server.value, address, &size));
  OK(listen(server.value, 1));
  auto bytes = [](std::string_view s) { return ResourceBytes{reinterpret_cast<const std::uint8_t*>(s.data()), s.size()}; };
  const auto url = "http://127.0.0.1:" + std::to_string(ntohs(local.sin_port)) + "/echo";
  ResourceRequestView view{};
  view.url = bytes(url);
  view.method = bytes("GET");
  view.credentials = CredentialsMode::Include;
  Operation op;
  Check(nr_request(page, id, &view, budget, op.out()) == unsupported && !op.value, "unsupported policy");
  view.redirect = RedirectMode::Follow;
  OK(nr_request(page, id, &view, budget, op.out()));
  fd_set ready{};
  FD_SET(server.value, &ready);
  timeval wait{5, 0};
#ifdef _WIN32
  Check(select(0, &ready, nullptr, nullptr, &wait) == 1, "missing loopback request");
  Socket client{accept(server.value, nullptr, nullptr)};
  DWORD timeout = 5000;
  OK(setsockopt(client.value, SOL_SOCKET, SO_RCVTIMEO, reinterpret_cast<const char*>(&timeout), sizeof(timeout)));
#else
  Check(select(server.value + 1, &ready, nullptr, nullptr, &wait) == 1, "missing loopback request");
  Socket client{accept(server.value, nullptr, nullptr)};
  Check(client.value >= 0, "accept");
  timeval timeout{5, 0};
  OK(setsockopt(client.value, SOL_SOCKET, SO_RCVTIMEO, &timeout, sizeof(timeout)));
#endif
  std::string request;
  while (request.find("\r\n\r\n") == std::string::npos) {
    char chunk[1024];
#ifdef _WIN32
    int n = recv(client.value, chunk, sizeof(chunk), 0);
#else
    ssize_t n = recv(client.value, chunk, sizeof(chunk), 0);
#endif
    Check(n > 0 && request.size() < 65536, "invalid header");
    request.append(chunk, n);
  }
  Check(request.find("GET /echo ") == 0, "bad request line");
  const char response[] = "HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\na\0b";
#ifdef _WIN32
  constexpr int length = sizeof(response) - 1;
#else
  constexpr ssize_t length = sizeof(response) - 1;
#endif
  Check(send(client.value, response, length, 0) == length, "send");
  Reply reply;
  OK(nr_operation_wait(op, budget, reply.out()));
  auto data_view = reply.text();
  Check(reply.status == 0 && data_view.size() >= 17 + url.size() &&
        data_view.substr(0, 6) == std::string_view("HPR1\xc8\0", 6) &&
        data_view.substr(10, url.size()) == url && data_view.substr(data_view.size() - 3) == std::string_view("a\0b", 3),
        "invalid HPR1 response");
}

void TestSdk(const char* zip, const char* env) {
  Reply reply;
  Lease<BrowserConfig, nr_config_destroy> config;
  OK(nr_config_load(zip, env, nullptr, config.out(), reply.out()));
  Check(config.value && !reply.status && !reply.text().empty(), "load configuration");
  Network net;
  OK(nr_config_environment(config, nullptr, &net, [](void* data, std::uint32_t slot, const char* ua, const char* langs) {
    if (slot == UINT32_MAX) *static_cast<Network*>(data) = {ua, langs};
  }, reply.out()));
  Check(!reply.status && !net.ua.empty() && !net.languages.empty(), "config environment");
  Lease<BrowserHost, nr_browser_destroy> browser;
  OK(nr_browser_create(config, browser.out()));
  OK(nr_profile_create(browser, net.ua.c_str(), net.languages.c_str(), reply.out()));
  Id profile = reply.object;
  OK(nr_config_member(config, "getter", "Document.title", reply.out()));
  Check(!reply.status, "missing title getter");
  ExtensionEntry extension{nullptr, nullptr, Title, nullptr, static_cast<std::uint32_t>(reply.object)};
  Lease<PageHost, nr_page_destroy> page;
  OK(nr_page_create(browser, profile, &extension, 1, page.out(), reply.out()));
  Id id = reply.object;
  Check(!reply.status && id && page.value, "create page");
  Lease<CompletionQueue, nr_completion_destroy> queue;
  OK(nr_completion_create(queue.out()));
  Operation op;
  Id key{};
  OK(nr_evaluate(page, id, "1+1 + document.title", budget, op.out()));
  OK(nr_operation_wait(op, budget, reply.out()));
  Check(!reply.status && reply.storage == kCorePayload && reply.text() == "2native" && released == 1, "extension");
  OK(nr_operation_subscribe(op, queue, 42));
  Check(nr_operation_subscribe(op, queue, 43) == duplicate, "duplicate subscription");
  OK(nr_completion_wait(queue, &key));
  Check(key == 42 && nr_operation_wait(op, 0, &reply) == closed && reply.text() == "2native", "double take");
  OK(nr_evaluate(page, id, "throw Error('sdk-error')", budget, op.out()));
  OK(nr_operation_wait(op, budget, reply.out()));
  Check(reply.status != 0 && reply.text().find("sdk-error") != std::string_view::npos, "exception lost");
  OK(nr_evaluate(page, id, "while (true) {}", 0, op.out()));
  OK(nr_operation_subscribe(op, queue, 44));
  Check(nr_operation_wait(op, 0, reply.out()) == pending, "pending was consumed");
  OK(nr_operation_cancel(op));
  OK(nr_completion_wait(queue, &key));
  OK(nr_operation_wait(op, 0, reply.out()));
  Check(key == 44 && reply.status == closed, "cancelled operation");
  OK(nr_evaluate(page, id, "while (true) {}", 20'000'000, op.out()));
  OK(nr_operation_wait(op, budget, reply.out()));
  Check(reply.status == timed_out, "budget ignored");
  OK(nr_document_replace(page, id, reply.out()));
  Check(!reply.status && reply.object == 2, "document generation");
  OK(nr_navigation_submit(page, id, "about:blank", budget, op.out()));
  OK(nr_operation_wait(op, budget, reply.out()));
  Check(!reply.status && reply.text() == "about:blank", "navigation");
  TestRequest(page, id);
  OK(nr_evaluate(page, id, "while (true) {}", 0, op.out()));
  OK(nr_operation_subscribe(op, queue, 45));
  OK(nr_page_close(browser, profile, page));
  OK(nr_completion_wait(queue, &key));
  OK(nr_operation_wait(op, 0, reply.out()));
  Check(key == 45 && reply.status == closed, "close did not notify waiter");
  nr_completion_close(queue);
  Check(nr_completion_wait(queue, &key) == closed, "queue remained open");
  Check(nr_evaluate(page, id, "1", budget, op.out()) == closed, "closed page accepted work");
  OK(nr_profile_close(browser, profile));
  OK(nr_browser_close(browser));
}
} // namespace

int main(int argc, char** argv) {
  if (argc != 4) return 2;
  try {
    Check(nr_host_abi_version() == kHostAbiVersion, "host ABI");
    OK(nr_initialize(argv[1]));
    TestSdk(argv[2], argv[3]);
    OK(nr_shutdown());
    return 0;
  } catch (const std::exception& e) {
    std::cerr << e.what() << '\n';
    nr_shutdown();
    return 1;
  }
}
