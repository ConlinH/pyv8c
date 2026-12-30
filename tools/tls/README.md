# 本机网络回环验证

本目录保留正式 Transport 的本机互操作验证脚本和它们使用的服务端夹具，不包含独立 Rust 网络客户端或生产依赖。验证脚本通过 `--python` 指定已安装待测 wheel 的解释器。所有服务只绑定回环地址，临时证书和结果写入 `build/`。

## 从本机 Chrome 生成 profile

`generate_profile.py` 不查找远端版本，也不读取现有 profile 来猜测新版本。它自动探测本机 Chrome，访问本地临时 HTTPS 服务并捕获多次 ClientHello，再把 Chrome 实际声明的套件、组、key share、签名算法和扩展参数映射为 `tls_profiles.json` 格式。

默认输出到标准输出。比如当前电脑安装的是 Chrome 159：

```powershell
python tools/tls/generate_profile.py --output build/tls-profiles/chrome159.json
```

将新 profile 合并进内置目录时显式传 `--update-catalog`：

```powershell
python tools/tls/generate_profile.py --update-catalog src/pyv8c/tls_profiles.json
```

先输出独立文件、通过 pyv8c 校验及 Chrome ClientHello 对照后，再用 `--update-catalog` 写回目录。`--chrome PATH` 可指定另一份本地 Chrome，`--name` 覆盖 profile 名，`--rounds` 设置新建上下文的抓取次数。未知套件、组、签名算法或 ECH 参数会报错，不会静默丢弃。

## 脚本

- `verify_transport.py`：HTTPS、WSS（预设、Worker、ALPN/ALPS、证书拒绝、CONNECT 和回显）、TLS 1.2/1.3、HTTP/2、代理、连接隔离、请求超时、Fetch、XHR、Worker 和取消关闭。`client_hello.user_choice`、`bound` 和 `user_choice_12` 验证外部 JSON 中套件顺序、根库切换和信任锚作用域。需要 Node.js、`cryptography` 与待测 wheel。使用 `fixture.py` 和 `transport.cjs`。
- `verify_cipher_suites.py`：逐项从当前 wheel 的 TLS 1.2/1.3 清单加载套件，检查独立配置和 ClientHello，并尝试与本地匹配套件完成握手。结果区分配置失败、ClientHello 可见但握手失败、握手成功、服务端不支持，以及后端在 ClientHello 前停用的 PSK 套件。需要 `cryptography` 与待测 wheel。
- `verify_mldsa.py`：检查实际 TLS 1.3 证书签名算法及证书链验证。需要 OpenSSL 3.5+ 和支持对应算法的 Python 3.15。
- `verify_certificate.py`：检查 RFC 8879 Brotli 证书压缩、普通证书回退和损坏消息处理。需要 MSVC、PowerShell、Node.js、`cryptography` 与本机 BoringSSL 构建缓存；C++ 服务端只用于测试。
- `client_hello.py`：TLS ClientHello 回环服务，报告算法、扩展、向量长度和协商结果，不保留随机数、票据或密钥交换字节。
- `compare_profiles.py`：用指定 Chrome 和 wheel 对照两种地址的首次连接与重连。驱动环境需 Python 3.15、Playwright 和 cryptography。只对 Chrome 临时进程放行回环证书的公钥。`default` 是 wheel 未改信任库、拒绝自签证书之前发出的 ClientHello；`wheel` 是加载回环 CA 后完成的握手。`different_fields` 归一化 GREASE 编号，按集合对比信任锚、按多重集对比扩展，不比较随机载荷和长度；采样数据保留顺序和长度。
- `fixture.py`、`transport.cjs`、`certificate_server.cpp`：上述验证脚本的本机服务端和证书辅助代码。

## 运行

```powershell
foreach ($version in 145,154) {
    build/visit315/Scripts/python.exe -B tools/tls/compare_profiles.py --chrome "build/verification/chrome$version/chrome-win64/chrome.exe" --profile "chrome$version" --python build/runtime-ninja/verify-315/Scripts/python.exe --profiles src/pyv8c/tls_profiles.json --output "build/tls-compare/run$version.json"
}
```

在仓库根目录运行。下面示例使用独立的 3.15 与 3.11 wheel 环境：

```powershell
python tools/tls/verify_transport.py --python build/runtime-ninja/verify-315/Scripts/python.exe --output build/transport-315.json
python tools/tls/verify_transport.py --python build/runtime-ninja/verify-311/Scripts/python.exe --output build/transport-311.json
python tools/tls/verify_cipher_suites.py --python build/runtime-ninja/verify-315/Scripts/python.exe --output build/cipher-suites-315.json
python tools/tls/verify_cipher_suites.py --python build/runtime-ninja/verify-311/Scripts/python.exe --output build/cipher-suites-311.json
python tools/tls/verify_mldsa.py --python build/runtime-ninja/verify-315/Scripts/python.exe --output build/mldsa-315.json
python tools/tls/verify_certificate.py --python build/runtime-ninja/verify-315/Scripts/python.exe --output build/certificate-315.json
```

版本要求、参数和验收边界见[网络与 TLS 验证文档](../../docs/development/NETWORK-TESTING.md#本地-https-互操作验证)。
