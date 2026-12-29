# 快速上手与 Python API

## 安装与运行环境

按操作系统和 CPU 架构选择 wheel。同一平台的常规 CPython 3.11–3.15 共用一份 `cp311-abi3` 包，`cp311` 表示最低版本。

| 运行平台 | wheel 文件名后缀 |
| --- | --- |
| Windows x64 | `win_amd64.whl` |
| Linux x86_64，glibc 2.35 起 | `manylinux_2_35_x86_64.whl` |
| macOS 15 起，Apple Silicon | `macosx_15_0_arm64.whl` |

从成功的 [Actions 构建](https://github.com/ConlinH/pyv8c/actions/workflows/wheels.yml) 中下载对应平台的 `wheel-<runner>` 归档。解压出 `.whl` 文件，使用运行项目的解释器安装：

```powershell
python -m pip install "<wheel路径>"
```

wheel 包含运行所需的引擎和默认配置，无需安装 Chrome。需要自行构建时，参见[构建与验收](development/DEVELOPMENT.md#验收流程)。以下示例无需联网：

```python
from pyv8c import Browser

with Browser() as browser:
    page = browser.new_page()
    page.set_content("<h1>pyv8c</h1><script>document.title = document.querySelector('h1').textContent</script>")
    print(page.evaluate("document.title"))  # pyv8c
```

## Browser、Profile 与 Page

| 对象 | 用途与共享范围 |
| --- | --- |
| `Browser` | 固定 IDL 和 TLS 预设目录，提供环境与网络默认值，管理日志和 Profile |
| `Profile` | 隔离环境覆盖、Cookie、网络会话和连接池；同源页面共享 localStorage |
| `Page` | 执行脚本、导航与发起宿主请求；顶层页面分别持有 sessionStorage |

`browser.new_page()` 在默认 Profile 中建页，多次调用会共享该 Profile。显式新建 Profile 可隔离会话。关闭父对象会关闭其子对象；`Browser`、`Profile` 和 `Page` 均支持 `with` / `async with` 和只读 `.closed` 属性（仅在清理完成后才为 `True`），退出单页作用域不会关闭同 `Profile` 中的其他页面。关闭中的对象不再接受新工作。

## 执行 JavaScript

`evaluate()` 返回字符串；要拿到 Python 字典、列表或数字，直接用 `evaluate_json()`。两个入口都只执行一次脚本，支持 `timeout`（秒，默认 30）和用于定位错误及过滤 Trace 的 `filename`。

```python
from pyv8c import Browser

with Browser() as browser:
    page = browser.new_page()
    print(page.evaluate("1 + 1"))                # 字符串 "2"
    print(page.evaluate_json("1 + 1"))           # 整数 2
    print(page.evaluate_json("({lang: navigator.language, ready: true})"))
```

`evaluate_json()` 采用 JSON 序列化语义：`null` 对应 `None`；顶层 `undefined`、函数、Symbol、BigInt 或循环引用等不能序列化的结果会引发 `pyv8c.NativeError`。两个入口都不会自动等待 Promise。后续调用可访问同一页面的 JS 状态；导航提交新文档后，旧文档的全局变量不再可用。

## 页面导航与宿主请求

| 入口 | 适用场景 | 返回值 |
| --- | --- | --- |
| `page.goto(url)` | 导航到 HTTP(S) 地址或 `about:blank`，加载并替换当前文档 | 最终 URL 字符串 |
| `page.set_content(html, url=...)` | 直接提交 HTML，不请求主文档；相对资源以指定 URL 为基准 | `None` |
| `page.request(url)` | 宿主直接请求，使用 Profile 网络会话，不执行页面 Fetch 或页面 CORS 检查 | `Response` |
| `page.fetch(url)` | 调用页面当前的 `globalThis.fetch`，遵循页面来源、相对 URL、Cookie、CORS 和页面对 Fetch 的包装 | `Response` |

### 等待页面就绪

`goto` 和 `set_content` 接受 `wait_until="commit"`、`"domcontentloaded"` 或 `"load"`。默认等顶层 `load` 回调结束。提前返回时，文档会继续加载。`set_content` 默认使用 `about:blank`。

```python
from pyv8c import Browser

with Browser() as browser:
    page = browser.new_page()
    page.set_content("""
        <script>
          setTimeout(() => document.body.appendChild(document.createElement('main')), 10);
        </script>
    """, url="https://example.test/", wait_until="domcontentloaded")
    page.wait_for_selector("main")
    print(page.url, page.origin)
```

- `wait_for_load_state(state="load")` 等待当前已提交文档的加载阶段。超时不取消加载；文档替换或关闭会结束旧等待。
- `wait_for(expression)` 等待 JS 表达式为真。`wait_for_selector(selector)` 在当前文档的普通 DOM 中等待匹配，成功返回 `None`。脚本异常和非法选择器立即报错。
- `page.url` 和 `page.origin` 是当前已提交文档的只读属性。初始空白页分别返回 `"about:blank"` 和 `"null"`。

### 发送请求和读取响应

`request` 与 `fetch` 都支持 `method`、`headers`、`params`、`json`、`body` 和 `timeout`。请求头可用映射或保留重复项的键值对序列。`params` 追加查询参数，`json` 与 `body` 互斥；发送 JSON 时若未指定 Content-Type，会补上 `application/json`。

- `request` 和同步接口的 `submit_request` 接受字节类正文，只支持默认 `credentials="include"` 和 `cors_origin=None`。
- `fetch` 还接受字符串正文和页面 Fetch 的 `mode`、`credentials`、`redirect` 选项。可用值见 [FetchOptions](../src/pyv8c/network.py)。
- `Response` 提供 `status`、`ok`（状态码 200–299）、`url`、`headers`（名称与字节值的元组序列）和 `body`（bytes）。`text` 使用 Content-Type 指定的字符集或 UTF-8 替换解码；`json()` 按 UTF-8 解析，无效输入会抛错。

下面通过显式 loader 返回本地 JSON 响应，演示宿主请求与页面 Fetch：

```python
from pyv8c import Browser, Response

def load(request):
    return Response(200, b'{"ok": true}', (("Content-Type", b"application/json"),))

with Browser() as browser:
    profile = browser.new_profile(loader=load)
    page = profile.new_page()
    page.set_content("<main></main>", url="https://example.test/")
    print(page.request("https://example.test/data", params={"lang": "zh"}).json())
    print(page.fetch("/data").json())
```

页面操作的 `timeout` 以秒计，默认 30 秒；[网络配置](NETWORK.md)中的 `*_timeout_ms` 以毫秒计。

## 页面交互

`page.hover(selector, *, force=False, timeout=30)`、`page.click(selector, *, button="left", click_count=1, delay=0, force=False, timeout=30)` 以及 `page.mouse.{move, down, up, click}`（同步与异步均可用）共享页面内的指针位置与按键状态，基于布局命中测试依次派发受信的 Pointer/Mouse/Focus/Click 事件并更新 `:hover`、`:active`、`:focus`、`:focus-within` 与 `activeElement`。

```python
from pyv8c import Browser

with Browser() as browser:
    page = browser.new_page()
    page.set_content('<button id="submit">提交</button>')
    page.hover("#submit")
    page.click("#submit")
    page.mouse.move(120, 80, steps=4)
    page.mouse.click(120, 80, button="right")
```

选择器操作默认等待元素可见且未被遮挡（传 `force=True` 可跳过遮挡检查）；非法选择器立即报错，元素在 `delay` 期间被移除、文档被替换（`status=11`）或页面关闭（`status=4`）会中止手势，不会把后续事件派发给新文档。

## 会话持久化

`profile.cookies` 直接访问当前会话的 Cookie。`get(url)` 返回不可变的 Cookie 元组，`header_for(url)` 返回请求头字符串，二者默认包含 HttpOnly，可传 `include_http_only=False` 排除。`clear()` 可按 `url`、`domain`、`path` 或 `name` 清理并返回删除数量；`url` 不能与 `domain` 或 `path` 同时传入。

默认使用内存存储。要在下次打开时恢复 Cookie 与 HTTP(S) 来源的 `localStorage`，给 Profile 指定独立目录：

```python
from pathlib import Path
from pyv8c import Browser

folder = Path("userdata/account-a")
url = "https://example.test/"
with Browser() as browser:
    with browser.new_profile(user_data_dir=folder, persist_session_cookies=True) as profile:
        page = profile.new_page()
        page.set_content("<main></main>", url=url)
        page.evaluate("localStorage.setItem('theme', 'dark')")
        profile.flush()

    with browser.new_profile(user_data_dir=folder, persist_session_cookies=True) as restored:
        page = restored.new_page()
        page.set_content("<main></main>", url=url)
        assert page.evaluate("localStorage.getItem('theme')") == "dark"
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

`browser.new_profile(loader=..., interceptor=...)` 接受同步 Python 回调，异步 Browser 也使用相同约定。回调接收 `Request(url, method, headers, body)`，返回 `Response` 或 `None`。未登记时，普通网络请求无需进入 Python。参见[本地响应示例](#发送请求和读取响应)和[字段类型](../src/pyv8c/network.py)。

[环境与接口配置](ENVIRONMENT.md) · [运行日志](LOGGING.md) · [Web API Trace](TRACE.md)
