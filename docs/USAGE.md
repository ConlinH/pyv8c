# 快速上手与 Python API

## 安装与运行环境

当前目标平台为 Windows x64，使用常规 CPython 3.15 开发和构建。`cp311-abi3-win_amd64` 是一份跨版本 wheel，支持常规 CPython 3.11、3.12、3.13、3.14、3.15。`cp311` 是运行下限，不要求安装 3.11。将 `<wheel路径>` 替换为实际产物：

```powershell
python -m pip install "<wheel路径>"
```

运行时使用 wheel 内的引擎和资产，无需安装 Chrome。Chrome 只用于采集和对照；源码构建见[开发规范](development/DEVELOPMENT.md)。

## Browser、Profile 与 Page

| 对象 | 用途与共享范围 |
| --- | --- |
| `Browser` | 固定 IDL 和 TLS 预设目录，提供环境与网络默认值，管理日志和 Profile |
| `Profile` | 隔离环境覆盖、Cookie、网络会话和连接池；同源页面共享 localStorage |
| `Page` | 执行脚本、导航与发起宿主请求；顶层页面分别持有 sessionStorage |

```python
from pyv8c import Browser

with Browser() as browser:
    with browser.new_profile() as profile:
        page = profile.new_page()
        print(page.evaluate("globalThis === window"))  # "true"
```

`browser.new_page()` 在默认 Profile 中建页，多次调用会共享该 Profile。显式新建 Profile 可隔离会话。关闭父对象会关闭其子对象；`Browser`、`Profile` 和 `Page` 均支持 `with` / `async with` 和只读 `.closed` 属性（仅在清理完成后才为 `True`），退出单页作用域不会关闭同 `Profile` 中的其他页面。关闭中的对象不再接受新工作。

## 执行 JavaScript

`evaluate(source, timeout=30, filename=None)` 返回 JavaScript 结果的字符串表示。需要 Python 对象时，在 JS 中使用 `JSON.stringify` 再解析：

```python
import json
from pyv8c import Browser

with Browser() as browser:
    page = browser.new_page()
    value = page.evaluate(
        "JSON.stringify({title: document.title, language: navigator.language})",
        timeout=5,
        filename="startup.js",
    )
    print(json.loads(value))
```

`timeout` 以秒为单位，限制执行预算；`filename` 用于异常位置和 Trace 脚本过滤。JS 异常及运行时失败通过 `pyv8c.NativeError` 报告。一个 Page 中的全局状态可用于后续执行；导航会替换文档。

如需直接获取按 JSON 语义反序列化的 Python 对象，可使用 `evaluate_json(source, timeout=30, *, filename=None)`（同步与异步均可用）：脚本只求值一次，使用引擎原生 `JSON.stringify`，`null` 返回 `None`，顶层 `undefined`、函数、Symbol、`BigInt` 或循环引用会抛出 `pyv8c.NativeError`。

## 页面导航与宿主请求

```python
from pyv8c import Browser

with Browser() as browser:
    page = browser.new_page()
    page.goto("https://example.com/", timeout=15)
    print(page.evaluate("document.title"))
    response = page.request("https://example.com/", timeout=10)
    print(response.status, response.url)
    print(response.body.decode("utf-8", errors="replace"))
```

`goto(url, timeout=30, *, wait_until="load")` 支持 `about:blank` 与 HTTP(S)，`wait_until` 可为 `"commit"`、`"domcontentloaded"` 或 `"load"`（默认等待顶层 `load` 回调结束），提前返回后文档继续在后台加载。`set_content(html, *, url="about:blank", timeout=30, wait_until="load")` 不请求主文档，按 `url` 解析相对资源并复用相同的文档提交和加载阶段通知。`wait_for_load_state(state="load", timeout=30)` 等待当前已提交文档达到对应阶段，已达到则立即返回；超时不取消加载，替换文档或关闭会使旧等待失败。`wait_for(expression, timeout=30)` 在页面所属 Realm 判断 JS 真值（报错立即传播，等待期间定时器和微任务继续运行）；`wait_for_selector(selector, *, timeout=30)` 在当前文档普通 DOM 中等待选择器匹配并立即传播非法选择器错误，成功返回 `None`。只读属性 `page.url` 和 `page.origin` 反映当前已提交文档的地址和有效来源（不阻塞事件循环，初始空白页分别为 `"about:blank"` 和 `"null"`）。HTML 完整缓冲后解析，支持经典脚本及 iframe；详见[功能范围](FEATURES.md#文档与脚本)。

`request()` 返回 `Response(status, body, headers, url)`，正文为 `bytes`，响应头为 `(名称, bytes值)` 元组序列，`url` 为最终 URL。`Response` 提供只读属性 `ok`（`200 <= status < 300`）、`text`（按 `Content-Type` 的 `charset` 或 UTF-8 替换解码）以及 `json()`（按 UTF-8 解析 JSON，无效字节或语法直接抛错）。`page.request()` 与 `page.submit_request()` 共用同一套参数：可传 `method`、`headers`（映射或保留重复项的 `(名称, 值)` 序列）、`params`（追加查询参数并保留原有查询与 `#fragment`）、`json`、`body`（bytes-like）和 `timeout`；`json` 与 `body` 互斥，未显式提供 `Content-Type` 时自动补 `application/json`，显式请求头优先。它与页面共享 Profile 网络会话，但不套用页面脚本的 CORS 规则；当前仅支持默认 `credentials="include"` 和 `cors_origin=None`。

`page.fetch(url, ...)` 调用当前页面的 `globalThis.fetch(url, init)`（同步与异步均可用），遵守页面来源、相对 URL、Cookie 与 CORS，也会经过页面自定义的 `window.fetch` 包装，并返回同样的 `Response` 快照。支持 `method`、`headers`、`params`、`json`、`body`（`bytes` 或 `str`，与 `json` 互斥）、`mode`（`"cors"` / `"no-cors"` / `"same-origin"`）、`credentials`（`"omit"` / `"same-origin"` / `"include"`）、`redirect`（`"follow"` / `"error"` / `"manual"`）和 `timeout`。

`profile.cookies` 提供对 Profile Rust Cookie 存储的宿主视图（不缓存底层网络句柄）：`get(url, *, include_http_only=True)` 返回不可变的 `Cookie` 元组序列，`header_for(url, *, include_http_only=True)` 返回匹配 URL 的 `Cookie` 头字符串（默认包含 `HttpOnly`，传 `include_http_only=False` 与 `document.cookie` 可见性一致），`clear(*, url=None, domain=None, path=None, name=None)` 按范围清理并返回删除数量（`url` 不能与 `domain`/`path` 同时传入）。

```python
response = page.request(
    "https://example.com/",
    method="POST",
    params={"lang": "zh", "tag": ["a", "b"]},
    json={"value": 1},
    timeout=10,
)
print(response.ok, response.json())
```

连接和读取超时、代理、TLS 等由 [Transport](NETWORK.md) 配置。操作超时以秒计，Transport 的 `*_timeout_ms` 以毫秒计。

## 页面交互

`page.hover(selector, *, force=False, timeout=30)`、`page.click(selector, *, button="left", click_count=1, delay=0, force=False, timeout=30)` 以及 `page.mouse.{move, down, up, click}`（同步与异步均可用）共享页面内的指针位置与按键状态，基于布局命中测试依次派发受信的 Pointer/Mouse/Focus/Click 事件并更新 `:hover`、`:active`、`:focus`、`:focus-within` 与 `activeElement`。

```python
page.hover("#menu")
page.click("#submit")
page.mouse.move(120, 80, steps=4)
page.mouse.click(120, 80, button="right")
```

选择器操作默认等待元素可见且未被遮挡（传 `force=True` 可跳过遮挡检查）；非法选择器立即报错，元素在 `delay` 期间被移除、文档被替换（`status=11`）或页面关闭（`status=4`）会中止手势，不会把后续事件派发给新文档。

## 会话持久化

默认情况下 `browser.new_profile()` 与 `browser.new_page()` 仅使用内存存储。如需跨会话恢复 Cookie 与 HTTP(S) `localStorage`，可在创建 Profile 时指定目录：

```python
from pathlib import Path
from pyv8c import Browser

with Browser() as browser:
    with browser.new_profile(
        user_data_dir=Path("userdata/account-a"),
        persist_session_cookies=True,
    ) as profile:
        page = profile.new_page()
        page.goto("https://example.com/")
        profile.flush()
```

- 默认 `persist_session_cookies=False`，仅持久化带过期时间的 Cookie；开启后也会保存并恢复会话 Cookie（再次以 `False` 打开时忽略会话 Cookie）。`sessionStorage` 始终仅保存在当前顶层页面内存中。
- 打开目录时会获取独占锁（同进程与跨进程互斥，包含软链接/`..` 规范路径），文件通过临时文件 + `sync_all` + 原子重命名提交到 `<user_data_dir>/profile-state.json`（`schema_version=1`）。损坏或未知版本文件会原样保留并释放锁。
- 同步 `profile.flush()` 与异步 `await profile.flush()` 显式落盘（内存 Profile 直接返回）。关闭 Profile 会先关闭页面和网络再提交保存；若保存失败，会保留目录锁且 `profile.closed` 保持 `False`，修复后可重试 `profile.close()`。

## 异步调用与取消

异步入口使用 `async with` 和 `await`；配置字段与同步入口一致。属性读取以及显式 Web API 覆盖登记无需 await。

```python
import asyncio
from pyv8c.async_api import Browser

async def main():
    async with Browser() as browser:
        async with await browser.new_profile() as profile:
            page = await profile.new_page()
            print(await page.evaluate("1 + 1", timeout=5))

asyncio.run(main())
```

同步 API 还提供 `page.submit()` 与 `page.submit_request()`，返回 `OperationHandle`。调用 `result(timeout=...)` 同步等待、`await handle.wait()` 异步等待，或 `cancel()` 请求取消。等待期限与提交操作时指定的执行期限分别处理；`result()` 的等待超时不替代显式取消。

## 网络扩展点

`browser.new_profile(loader=..., interceptor=...)` 接受显式注册的 Python 回调。回调输入为 `Request(url, method, headers, body)`，返回 `Response` 或 `None`。普通网络请求无需 Python 回调。下面用 loader 提供本地响应：

```python
from pyv8c import Browser, Response

def load(request):
    return Response(200, b"<title>local</title>", (("Content-Type", b"text/html"),))

with Browser() as browser:
    with browser.new_profile(loader=load) as profile:
        page = profile.new_page()
        page.goto("https://example.test/")
        print(page.evaluate("document.title"))
```

这些 hook 是同步回调；异步 Browser 同样使用此回调约定。接口字段及类型见 [network.py](../src/pyv8c/network.py)。

环境配置和 Web API 显式覆盖见[环境与接口配置](ENVIRONMENT.md)；日志与问题定位见[运行日志](LOGGING.md)和 [Trace](TRACE.md)。
