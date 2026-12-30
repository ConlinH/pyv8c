# 网络与 TLS 验证

先按[开发规范](DEVELOPMENT.md#验收流程)构建并安装本次 wheel，再运行验证。测试工具及其依赖见 [tools/tls](../../tools/tls/README.md)。结果写入 `build/`，不把一次构建的统计当作长期能力保证。

## 本机 Chrome 对照

使用完全匹配的本地 Chrome 与 TLS profile，145、154、159 串行运行。生成新 profile 见[生成工具](../../tools/tls/README.md#从本机-chrome-生成-profile)。本机 Chrome 由生成工具探测，不需要下载。

```powershell
build/visit315/Scripts/python.exe tools/tls/compare_profiles.py --chrome build/verification/chrome154/chrome-win64/chrome.exe --profile chrome154 --python build/runtime-ninja/verify-315/Scripts/python.exe --profiles src/pyv8c/tls_profiles.json --output build/tls-compare/chrome154.json
```

替换 Chrome 路径和 profile 可测试其他版本，替换 `--python` 可复测 3.11。工具分别检查 `localhost` 和 `127.0.0.1` 的首次连接与重连。默认根库拒绝临时证书前的 ClientHello 用于比较默认声明；加载临时 CA 后的握手用于比较实际协商和会话恢复。替换 CA 会按 profile 的作用域省略信任锚 ID。

归一化比较跳过随机载荷和长度，保留算法列表顺序，归一化 GREASE 编号，以集合比较信任锚、以多重集比较扩展。零字段差异只覆盖这些观测维度；还需分别查看真实握手、恢复与证书拒绝结果。HTTP/2 由独立回环测试验证。

## 本地 HTTPS 互操作验证

在仓库根目录运行[回环验证脚本](../../tools/tls/verify_transport.py)和[套件范围验证脚本](../../tools/tls/verify_cipher_suites.py)。驱动 Python 需安装 `cryptography`，`node` 需在 PATH 中；`--python` 指向已经安装待测 wheel 的解释器。以下示例使用两个独立环境，按本机路径替换。

```powershell
python tools/tls/verify_transport.py --python build/runtime-ninja/verify-315/Scripts/python.exe --output build/transport-315.json
python tools/tls/verify_transport.py --python build/runtime-ninja/verify-311/Scripts/python.exe --output build/transport-311.json
python tools/tls/verify_cipher_suites.py --python build/runtime-ninja/verify-315/Scripts/python.exe --output build/cipher-suites-315.json
python tools/tls/verify_cipher_suites.py --python build/runtime-ninja/verify-311/Scripts/python.exe --output build/cipher-suites-311.json
```

脚本使用临时证书和本机回环服务，检查 TLS 1.2/1.3、单独指定 TLS 1.3 套件、HTTP/2、gzip、代理隧道、连接复用与隔离，以及协议不兼容、证书不受信、主机名不符时的失败。它还检查响应停顿与持续读取的区别、操作超时和取消关闭后的连接释放。套件范围脚本逐项写入后端识别的 TLS 1.2/1.3 列表，通过抓取 ClientHello 确认是否实际发送，并尝试使用匹配的本地服务端套件完成握手。报告将 ClientHello 可见性、握手成功和服务端/套件不兼容分开记录；当前 wreq 没有 PSK 密钥回调，因此 PSK 套件会被后端在 ClientHello 之前停用并单独计数。

报告的 `wss` 部分来自 Window 和 DedicatedWorker 真实建连。回环服务记录 ClientHello 和协商结果，页面检查 `probe` 子协议、消息回显和正常关闭。测试覆盖内置预设、外部 JSON、TLS 1.2 上限、ALPN/ALPS、CONNECT 代理、证书拒绝和同一 Profile 下的 HTTPS HTTP/2。仅允许 `h2` 时确认服务端未收到 ClientHello，证书不受信或主机名错误时则应收到握手尝试。

结果中 `protocols` 与 `tls13_independent` 是服务端实际协商结果。`client_hello.extended` 记录自定义预设及覆盖值。服务端每次响应后关闭 TCP，`first`、`resumed`、`isolated` 通过服务端的 `session_reused` 区分首次握手、同一 Profile 恢复、新 Profile 独立握手。`protocols` 子项检查强制 ALPN 后实际使用的 HTTP 版本。ALPS、ECH GREASE、OCSP/SCT 请求、委托凭据、信任锚、记录大小与填充验证的是 ClientHello 声明，不表示服务端协商或履行了这些请求。

另有两项专项验证，以下命令使用同一个已安装 wheel 的环境；切换 `verify-311` 可复测最低支持版本。

```powershell
python tools/tls/verify_mldsa.py --python build/runtime-ninja/verify-315/Scripts/python.exe --output build/mldsa-315.json
python tools/tls/verify_certificate.py --python build/runtime-ninja/verify-315/Scripts/python.exe --output build/certificate-315.json
```

- [签名与证书链](../../tools/tls/verify_mldsa.py)：需要 OpenSSL 3.5+ 命令行（可用 `--openssl` 指定）和带相应 SSL 支持的 Python 3.15。临时 CA 签发独立叶证书，服务端记录 `CertificateVerify` 所选算法，另测不受信、主机名不匹配和无共同签名算法。
- [证书压缩](../../tools/tls/verify_certificate.py)：需要 MSVC、PowerShell、Node.js 和驱动环境的 `cryptography`。使用本地构建的 BoringSSL 缓存，可用 `--boringssl` 指定含 `include/` 和 `lib/` 的目录。临时服务端验证普通证书、压缩证书和错误消息，不进入生产 SDK。
