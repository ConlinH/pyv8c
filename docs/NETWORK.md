# 网络传输配置

默认使用 `Browser()` 即可联网。要设置代理或超时，给 `Browser(transport=...)` 传入字典，或传入 UTF-8 JSON 文件的路径。`browser.new_profile(transport=...)` 只需填写要覆盖的字段。同步和异步 API 使用相同的配置。

`browser.transport` 和 `profile.transport` 返回有效配置副本。TLS 预设从随包目录读取，也可以[加载自定义预设文件](NETWORK-TLS-PRESETS.md)。

```python
from pyv8c import Browser

with Browser(transport={"proxy": "http://127.0.0.1:7890", "tls_profile": "chrome154", "connect_timeout_ms": 5000}) as browser:
    inherited = browser.new_profile()
    direct = browser.new_profile(transport={"proxy": None, "read_timeout_ms": 15000})
    print(inherited.transport["proxy"])       # http://127.0.0.1:7890
    print(direct.transport.get("proxy"))      # None
    assert direct.transport["connect_timeout_ms"] == 5000
```

## 常用字段

| 字段 | 含义 |
| --- | --- |
| `proxy` | 默认直连，不读取系统代理。填写 HTTP(S) 代理地址，例如 `http://127.0.0.1:7890`。使用明确的非默认端口，不带账号、密码、路径、查询串或片段。 |
| `connect_timeout_ms` | 建立连接的超时，覆盖代理隧道和 TLS 握手等阶段。 |
| `read_timeout_ms` | 等待响应头或下一帧正文的超时。数据持续到达时，整个传输可以长于该值。 |
| `tls_profile` | 可选 TLS 预设，详见 [TLS 配置与预设](NETWORK-TLS-PRESETS.md)。 |
| `tls` | 可选的协议版本、信任根及其他 TLS 设置。 |

两个 `_ms` 字段都接受 1 到 4,294,967,295 的整数。`page.request(url, timeout=4)` 的 `timeout` 则以**秒**为单位，限制整次操作；持续收到数据或发生重定向都不会重置这份预算。

## 继承和清除

Rust 在创建 Browser 或 Profile 时读取、校验并冻结配置。先选最终预设，再依次应用 Browser、Profile 明确填写的字段，后者优先。切换预设时只保留显式设置，不继承旧预设产生的值。

| 输入 | 效果 |
| --- | --- |
| 省略字段、空对象、`transport=None` | 继承。嵌套对象按字段合并，例如单独设置 `tls.max_version` 不会清除 `tls.min_version`。 |
| `"tls_profile": None` | 取消预设，保留显式的 `tls` 字段。 |
| 可选标量为 `None` | 恢复后端默认，例如 `proxy` 恢复直连、`tls.ca_pem` 恢复内置受信根。 |
| 普通列表为 `[]` | 清除该列表的继承值和预设值，恢复后端默认。非空列表整份替换，不追加。 |
| `tls.alpn_protocols`、`tls.trust_anchors` | `[]` 分别表示不发送 ALPN、发送空的信任锚 ID 列表；快照保留这两种空列表。用 `None` 恢复后端默认。 |
| `tls.cipher_suites` | `tls12` 和 `tls13` 独立覆盖，保留列表顺序。TLS 1.2 的 IANA 名称会规范成 BoringSSL 名称。 |
| `False` | 明确关闭对应布尔选项。 |

JSON 文件中的 `null` 和 `false` 分别对应 Python 的 `None` 和 `False`。对象和普通列表不接受 `null`。给 `transport` 传字符串时必须是**文件路径**，不能直接传 JSON 文本。文件在创建时读取一次，后续修改不会影响已创建的实例。

恢复后端默认的字段通常不出现在快照中。快照不区分预设值与显式值；继承配置时直接调用 `browser.new_profile()`，不要把快照重新传入。可选名称与协议能力见 [TLS 配置与预设](NETWORK-TLS-PRESETS.md#选择套件和信任锚)。

未知字段、JSON 重复键、类型错误、重复列表项或冲突的协议设置会在创建时抛出 `pyv8c.NativeError`，错误信息包含相应字段路径。创建失败不会改变已有 Profile 的设置。通过配置校验不保证对端支持指定套件，证书或协商错误在实际请求时报告。

## 共享范围

同一 Profile 下，页面导航、子资源、Worker、Fetch、XHR、CORS 预检和 `page.request()` 共用网络会话。WebSocket 握手复用这个 Profile 的 Cookie、代理和连接超时，服务端使用 `wss://` 时还会应用[同一份 TLS 预设与覆盖项](NETWORK-TLS-PRESETS.md#websocket-握手)。HTTP 请求与 WebSocket 升级分别按需创建客户端，避免协议协商和读取超时互相影响。不同 Profile 即使配置相同，也不共享连接池、TLS 会话缓存或 Cookie。要更改策略，请新建 Profile。

请求头由环境和请求本身决定。Rust 会话负责逐跳重定向、Cookie、取消和截止时间；`page.request()` 是宿主请求，不套用脚本的 CORS 规则。只有显式注册的 `loader` 或 `interceptor` 才会进入 Python。
