# TLS 配置与预设

`Browser` 默认读取包内的 [tls_profiles.json](../src/pyv8c/tls_profiles.json)。用 `tls_profiles_path` 指定另一份 UTF-8 JSON 文件时，相对路径按当前工作目录解析。文件在 Browser 创建时读取、校验并固定，所有 Profile 共用。`browser.transport_capabilities["tls_profiles"]` 列出当前目录中的预设名。

文件采用 `schema_version: 1`，每个预设包含 `metadata` 和 `tls`。重复键、未知字段、无效算法和冲突设置会被拒绝。

```json
{
  "schema_version": 1,
  "profiles": {
    "local": {
      "metadata": {"browser": "Local", "version": "1"},
      "trust_anchors_scope": "independent",
      "tls": {
        "cipher_suites": {
          "tls12": ["TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384", "ECDHE-RSA-AES128-GCM-SHA256"],
          "tls13": ["TLS_AES_128_GCM_SHA256", "TLS_AES_256_GCM_SHA384"]
        },
        "trust_anchors": ["0102", "abcd"],
        "alpn_protocols": ["h2", "http/1.1"],
        "alps_protocols": ["h2"],
        "alps_use_new_codepoint": true,
        "ocsp_stapling": true,
        "signed_cert_timestamps": true,
        "pre_shared_key": true,
        "psk_dhe_ke": true
      }
    }
  }
}
```

将上例保存为 `tls_profiles.json`。自定义目录会替代内置目录，未写的字段沿用 wreq 默认值。`transport.tls` 中显式填写的字段再覆盖预设。同步、异步 API 使用同一套字段。

```python
from pyv8c import Browser

with Browser(tls_profiles_path="tls_profiles.json", transport={"tls_profile": "local"}) as browser:
    caps = browser.transport_capabilities
    print(caps["cipher_suites"])          # 当前后端可配置的套件
    print(browser.transport["tls"]["cipher_suites"])  # 文件生效值
    with browser.new_profile(transport={
        "tls": {"alpn_protocols": ["http/1.1"], "alps_protocols": [], "trust_anchors": None}
    }) as profile:
        assert profile.transport["tls"]["alpn_protocols"] == ["http/1.1"]
        assert "alps_use_new_codepoint" not in profile.transport["tls"]
        assert "trust_anchors" not in profile.transport["tls"]
        assert browser.transport["tls"]["trust_anchors"] == ["0102", "abcd"]
```

## 选择套件和信任锚

`cipher_suites.tls12` 和 `tls13` 各自按列表顺序选择，列表整体替换，`[]` 恢复该版本的后端默认。请填写单个套件名，不接受 `ALL`、冒号表达式或通配规则。TLS 1.2 接受 IANA 和 BoringSSL 名称，生效快照统一使用 BoringSSL 名；同一套件用两种名称重复填写会报错。TLS 1.3 使用 wreq 类型化接口提供的标准名称。

`browser.transport_capabilities` 返回当前构建的能力信息：

| 字段 | 用途 |
| --- | --- |
| `cipher_suites` | 传给 wreq 的可配置范围。`tls12` 来自本机绑定的 BoringSSL 在 TLS 1.3 之前的套件清单；`tls13` 来自 wreq 的类型映射。不表示默认发送或能与特定服务器协商。 |
| `tls12_iana_names` | TLS 1.2 套件 IANA 名称到 BoringSSL 名称的映射。 |

TLS 1.2 配置只接受本机 BoringSSL 清单中的名称（IANA 或 BoringSSL 写法），不会因套件使用 CBC、静态 RSA、DHE 或 PSK 而被 pyv8c 拒绝。名称仍会规范化成 BoringSSL 写法，重复项和未知名称仍是配置错误。后端清单表示它能识别该名称，不保证当前客户端配置、服务器证书/参数或本地服务器都能完成协商。

未知套件报 `unsupported`，附带列表下标；配置整体失败，不会静默删掉某一项。同步和异步 API 都可用 `profile.transport.get("tls", {}).get("cipher_suites", {}).get("tls12")` 读取合并后的配置顺序；缺省时由后端决定。能力表的排列顺序不是发送顺序，实际发送与协商结果以 ClientHello 和握手为准。

`tls.trust_anchors` 按顺序声明服务器选择证书链时可参考的 ID。示例中的 ID 仅供本机测试。它们不授予信任，真正的证书验证仍由根库和主机名决定。`trust_anchors_scope` 是目录中单个预设的字段，与 `metadata`、`tls` 同级，只能和预设内的 ID 列表一起使用：

- `independent`（省略时默认）：修改 `ca_pem` 不改变列表。
- `profile_roots`：有效 `ca_pem` 文本与预设不同（包括切回内置根库）时，省略该预设的 ID。重新指定相同文本不会清除。

Browser 或 Profile 直接指定的 `tls.trust_anchors` 优先于上述规则。`[]` 表示发送空列表，`null` 表示省略扩展。限制到 TLS 1.2 时此扩展不可用。

## 内置预设

`tls_profile` 选择一组可覆盖的 TLS 默认值。省略时使用 wreq 的默认设置。预设不会随 IDL、User-Agent 或运行环境自动切换，也不代表完整的 Chrome 网络栈。

需要为本机安装的 Chrome 新版本生成 profile 时，使用 [generate_profile.py](../tools/tls/generate_profile.py)。该工具通过本地回环服务捕获实际 ClientHello 并映射成目录格式；它不下载浏览器，也不从旧 profile 推测新参数。默认输出到标准输出，可用 `--output build/tls-profiles/chrome159.json` 保存独立目录。先用 pyv8c 加载并校验生成结果，再使用 `compare_profiles.py` 与同一台 Chrome 对照；确认后才用 `--update-catalog src/pyv8c/tls_profiles.json` 写入内置目录。完整用法见 [tools/tls/README.md](../tools/tls/README.md#从本机-chrome-生成-profile)。

| 预设 | 采样版本 | TLS 1.2 / 1.3 套件数 | 签名算法 GREASE | 信任锚 ID 数 |
| --- | --- | --- | --- | --- |
| `chrome145` | 145.0.7632.162 | 12 / 3 | 关闭 | 0 |
| `chrome154` | 154.0.8030.0 | 12 / 3 | 开启 | 28 |
| `chrome159` | 159.0.8154.113 | 12 / 3 | 开启 | 28 |

三份[内置预设](../src/pyv8c/tls_profiles.json)均声明 ALPN `h2, http/1.1`、ALPS `h2`（17613）、OCSP、SCT 和 ECH GREASE，启用会话缓存、一般 GREASE、扩展随机排列与 Brotli 证书压缩。154 和 159 的签名偏好优先列出 ML-DSA-44、65、87。预设取值以 JSON 为准。

154 和 159 的信任锚采用 `profile_roots` 作用域；更换 CA 后省略预设 ID。信任锚是证书选择提示，不能视为额外受信根。只指定 `alpn_protocols: ["http/1.1"]` 或 `[]` 时，会清除与之冲突的预设 ALPS；显式指定的 ALPS 仍需满足 ALPN 约束。

本地 ClientHello 对照会归一化 GREASE 值、扩展随机顺序及信任锚排列；字段相同不能推断随机载荷、完整 TLS 行为或 HTTP 网络栈相同。[开发验证说明](development/NETWORK-TESTING.md)说明采样与真实握手的边界。

## 使用和取消预设

```python
from pyv8c import Browser

with Browser(transport={"tls_profile": "chrome154", "tls": {"min_version": "1.2"}}) as browser:
    inherited = browser.new_profile()
    plain = browser.new_profile(transport={"tls_profile": None})
    assert plain.transport == {"tls": {"min_version": "1.2"}}

    limited = browser.new_profile(transport={"tls": {"max_version": "1.2"}})
    assert "tls13" not in limited.transport["tls"]["cipher_suites"]
    assert "certificate_compression" not in limited.transport["tls"]
    custom = browser.new_profile(transport={"tls": {"certificate_compression": []}})
    assert "certificate_compression" not in custom.transport["tls"]
    assert inherited.transport["tls"]["certificate_compression"] == ["brotli"]
    print(browser.transport_capabilities["tls_profiles"])
```

常规选项、列表和空值的规则见[继承和清除](NETWORK.md#继承和清除)。

## WebSocket 握手

Window 和 DedicatedWorker 中的 `new WebSocket("wss://…")` 自动使用所在 Profile 的 TLS 配置。内置预设和通过 `tls_profiles_path` 加载的外部预设都适用。`ws://` 明文连接不执行 TLS 握手。

```python
from pyv8c import Browser

with Browser(transport={"tls_profile": "chrome154"}) as browser:
    profile = browser.new_profile(transport={"tls": {"min_version": "1.3"}})
    page = profile.new_page()
    # 在页面中调用 connect(url) 时，HTTPS 和 WSS 均要求 TLS 1.3。
    page.evaluate("globalThis.connect = url => new WebSocket(url)")
```

WSS 使用 HTTP/1.1 Upgrade。`profile.transport` 保留通用配置，实际握手按连接类型选择协议。

| 有效配置 | WSS 行为 |
| --- | --- |
| 未指定 ALPN 或列表包含 `http/1.1` | 仅协商 `http/1.1`，仅保留显式允许的 `http/1.1` ALPS。内置预设的 `h2` ALPS 会被移除。 |
| `alpn_protocols: []` | 不发送 ALPN 和 ALPS，使用 HTTP/1.1。 |
| `alpn_protocols: ["h2"]` | 不发起 TLS 握手，异步触发 `error` 和 `close`（1006）。当前不支持 HTTP/2 扩展 CONNECT。 |

HTTPS 仍可协商 HTTP/2。WebSocket 握手包含证书链和主机名校验，升级后的连接不使用 HTTP 正文读取超时。握手、关闭和队列限制见[功能范围](FEATURES.md)。

## 独立设置 HTTPS 策略

无需选择预设。下面的示例仅指定 TLS 1.3 套件，不限制连接只能协商 TLS 1.3。若服务端只允许 TLS 1.2，仍可使用后端默认的 TLS 1.2 套件。若只允许 TLS 1.3，应另设 `min_version`。

```python
from pyv8c import Browser

with Browser(transport={"tls": {"cipher_suites": {"tls13": ["TLS_AES_128_GCM_SHA256"]}}}) as browser:
    print(browser.transport)
    print(browser.transport_capabilities["cipher_suites"])
```

所有高级字段均放在 `transport["tls"]` 下。算法名、组名和支持的扩展名以当前 wheel 的 `browser.transport_capabilities` 为准。这些字段映射当前锁定的 wreq；它们不会启用 wreq-util 的 HTTP/2 参数或默认请求头。

| 字段 | 规则 |
| --- | --- |
| `min_version`、`max_version` | `"1.2"` 或 `"1.3"`，下限不能超过上限。协议版本只在一份 TLS 配置中指定。 |
| `ca_pem` | 一个或多个完整的 PEM 证书文本，替换默认受信根集合。文件内容可用 `Path("ca.pem").read_text(encoding="ascii")` 读取。传 `None` 恢复默认受信根。证书链和主机名校验始终开启。 |
| `cipher_suites.tls12`、`cipher_suites.tls13` | 两个列表分别设置，可以只写一个。显式非空的 `tls13` 列表与 `max_version="1.2"` 冲突；先清除该列表才能降低上限。 |
| `curves`、`sigalgs` | 支持组和签名算法按列表顺序配置。非空签名列表至少要有一种可用于所选协议范围的算法。`mldsa44`、`mldsa65`、`mldsa87` 只用于 TLS 1.3 握手签名，RSA PKCS#1 握手签名只用于 TLS 1.2。 |
| `key_shares` | 需要允许 TLS 1.3。非空时必须是有效 `curves` 列表的保序子集；密钥材料由底层生成。 |
| `extension_order`、`permute_extensions` | 前者只调整已有扩展的优先顺序，不启用扩展。显式提供顺序时不再补入预设的随机排列；非空顺序与显式 `permute_extensions=True` 冲突。 |
| `grease`、`grease_sigalgs` | 分别控制一般 GREASE 和签名列表 GREASE。若关闭一般 GREASE 或将它恢复为后端默认，预设不自动启用签名 GREASE；仍可单独显式设置后者。 |
| `certificate_compression` | 支持 `["brotli"]` 和 `[]`。非空时必须允许 TLS 1.3。对端可以返回普通证书；已压缩的消息损坏或长度错误则握手失败。与 HTTP 正文压缩无关。 |
| `alpn_protocols` | 可选 `["h2", "http/1.1"]`，控制 ALPN 顺序；传空数组表示不发送 ALPN。 |
| `alps_protocols` | 允许 `h2`、`http/1.1`，必须允许 TLS 1.3 且包含在 ALPN 声明中。`[]` 关闭 ALPS，同时清除来自预设的编码选择。 |
| `alps_use_new_codepoint` | `True` 选用 17613，需要非空 ALPS 列表；`False` 选用 17513。 |
| `session_ticket` | 控制会话票据扩展（35），与客户端缓存开关分开。 |
| `ech_grease` | 可选 `default`、`aes_128_gcm`、`chacha20_poly1305`、`nss_pre_3_127`、`nss_3_127`。仅生成 ECH GREASE 扩展，不提供真实 ECH 加密。`None` 恢复默认关闭。 |
| `ocsp_stapling`、`signed_cert_timestamps` | 请求 OCSP stapling 或 SCT；服务端没有对应数据时不会凭空生成。 |
| `record_size_limit` | RFC 8449 记录大小限制，范围 `64..16385` 字节（含两端）。TLS 1.2 的有效上限是 16384。 |
| `pre_shared_key` | 开启当前 Profile 的 wreq 客户端会话缓存，允许新连接恢复会话。无外部 PSK 密钥输入。 |
| `psk_dhe_ke` | 控制 TLS 1.3 的 PSK + (EC)DHE 模式声明。默认开启；关闭可能导致无法恢复 TLS 1.3 会话。 |
| `psk_skip_session_ticket` | `True` 需要 `pre_shared_key=True`。在使用缓存会话时跳过扩展 35，不影响首次握手。 |
| `renegotiation` | 控制安全重协商扩展的声明，不能让 TLS 1.3 支持重协商。 |
| `delegated_credentials` | TLS 1.3 委托凭据签名算法列表，取值见 `transport_capabilities["delegated_credentials"]`。`[]` 不发送该扩展。 |
| `trust_anchors` | 每项是 1–255 字节的十六进制 Trust Anchor ID，不带 `0x`，不得重复。`[]` 发送空列表，`None` 省略扩展。不会添加信任根或替代 `ca_pem`。 |
| `server_padding` | 请求 TLS 1.3 EncryptedExtensions padding，范围 `0..=16384`，对端可以忽略。 |

Profile 将 `max_version` 限制为 `"1.2"` 时，Rust 自动移除仅由预设提供的 TLS 1.3 套件、ML-DSA、密钥共享、证书压缩、ALPS、ECH GREASE、委托凭据、信任锚 ID 和服务端填充。若冲突项来自 Browser 的显式设置，需同时清除，例如 `{"tls": {"max_version": "1.2", "key_shares": [], "ech_grease": None}}`。协议下限和签名列表也必须允许 TLS 1.2。

当前不提供 AES 硬件覆盖、`preserve_tls13_cipher_list`、HTTP/3、任意扩展字节或 HTTP/2 SETTINGS 配置。TLS 1.3 套件使用 `cipher_suites.tls13`；证书压缩只接入了 Brotli。

当前 wreq 用同一份 `sigalgs` 配置签名及验签偏好，不能为两者单独设置不同列表。这里验证的是服务端证书链与握手签名，不包括客户端证书认证。压缩证书的解压输出最多 100 KiB，且必须与声明长度一致。普通和压缩证书使用同一套证书链与主机名校验。
