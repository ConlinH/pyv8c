<div align="center">

<img src="assets/logo.svg" width="184" alt="pyv8c" />

# pyv8c · 为 Python 打造的浏览器环境运行时

**当前版本 1.0.0b1（测试版）**

**在一个 Python 进程中加载网页、执行 JavaScript，并发运行多套隔离的浏览器环境。无需启动 Chrome。**

[![Windows / Linux / macOS](https://img.shields.io/badge/Windows%20%7C%20Linux%20%7C%20macOS-2563eb)](docs/USAGE.md) [![CPython 3.11–3.15](https://img.shields.io/badge/CPython-3.11--3.15-3974a5)](docs/USAGE.md) [![Chrome IDL 145 / 154](https://img.shields.io/badge/Chrome_IDL-145%20%7C%20154-147d71)](idls/) [![MIT](https://img.shields.io/badge/license-MIT-178550)](LICENSE)

[快速开始](#快速开始) · [Chrome 接口与环境](#chrome-接口与环境) · [用 Python 实现 Web 对象](#用-python-实现-web-对象) · [TLS 与代理](#tls-与代理) · [并发与隔离](#并发与隔离) · [性能实测](#性能实测) · [Web API Trace](#web-api-trace) · [完整文档](docs/README.md)

</div>

![同一份 HTML 在三个 Profile 中并发执行，根据 navigator.language 分别显示你好、Hello 和こんにちは](assets/profiles.gif)

同一份 HTML，三个不同的问候语。页面脚本读取 `navigator.language`，把结果写进 `<h1>`。Python 并发读取三个页面的标题、语言、逻辑核心数和屏幕宽度。上图用[完整示例](#并发与隔离)的实测输出演示执行过程，动画速度不代表实际耗时。

## 快速开始

Windows x64、Linux x86_64 和 macOS Apple Silicon 各有一份 `abi3` wheel，同一平台的常规 CPython 3.11–3.15 共用。[安装对应平台的 wheel](docs/USAGE.md#安装与运行环境) 后，下面的示例可以直接离线运行：

```python
from pyv8c import Browser

with Browser() as browser:
    page = browser.new_page()
    page.set_content("""
        <h1 id="app"></h1>
        <script>
            document.querySelector('#app').textContent = 'Hello, ' + navigator.language;
        </script>
    """)
    print(page.evaluate("document.querySelector('#app').textContent"))
```

```text
Hello, zh-CN
```

要加载网址，把 `page.set_content(...)` 换成 `page.goto("https://example.com/")`，再用 `page.evaluate("document.title")` 读取标题。对于异步更新的内容，可用 `page.wait_for_selector(...)` 等待目标元素出现。

## 核心能力

Python 提供同步和 `asyncio` 两套 API，V8 执行 JavaScript，Rust 管理页面、任务调度和网络会话。

| 使用场景 | pyv8c 提供的能力 |
| --- | --- |
| 运行页面脚本 | HTML 解析、DOM 查询与修改、事件、Promise、定时器、ES 模块、iframe 和经典 DedicatedWorker |
| 切换 Chrome 接口 | 用版本化 IDL 安装构造器、原型链、属性描述符和方法签名 |
| 定制浏览器环境 | 按 Profile 覆盖语言、插件、设备参数、屏幕与视口，隔离 Cookie 和同源存储 |
| 快速验证 Web API | 用 Python 类为当前 Profile 补齐属性和方法，直接在页面脚本中验证，无需重新编译 Rust 或等待发版 |
| 控制网络请求 | 页面导航、Fetch、异步 XHR、请求拦截、TLS 预设和代理 |
| 并发运行页面 | 独立顶层页面分别使用自己的执行线程和 V8 Isolate |
| 排查脚本差异 | 用 Web API Trace 查看属性读写、方法调用、异常和源码位置 |

目前支持常用 CSS 布局、基础 Canvas 2D 和 SVG 几何，尚未提供完整绘制、WebGL 或 ServiceWorker。详见[已实现的 Web API 与限制](docs/FEATURES.md)。

## Chrome 接口与环境

`Browser` 创建时确定接口版本。接口形态、环境值、成员行为和网络连接可以分别配置。

| 配置 | 控制内容 | 使用方式 |
| --- | --- | --- |
| [IDL](idls/) | 构造器、原型及成员的暴露与形态 | `Browser(idl_path=...)` |
| [Environment](envs/) | 语言、硬件、屏幕等浏览器属性值 | `Browser(environment=...)` 或 `browser.new_profile(environment=...)` |
| [Overrides](#用-python-实现-web-对象) | 为已暴露的成员指定固定值、Python 类实现或 JavaScript 函数 | `profile.overrides` |
| [Transport](docs/NETWORK.md) | TLS、代理及超时 | `Browser(transport=...)` 或 `browser.new_profile(transport=...)` |

在仓库根目录运行以下代码，比较同一个 JavaScript 表达式在两套 Chrome 接口下的结果：

```python
from pyv8c import Browser

for version in ("145.0.7632.162", "154.0.8030.0"):
    with Browser(idl_path=f"idls/{version}.zip", environment=f"envs/{version}.json") as browser:
        page = browser.new_page()
        print(version, page.evaluate("typeof CSSPseudoElement"))
```

```text
145.0.7632.162 undefined
154.0.8030.0 function
```

**与本机 Chrome 逐项对照**：在相同的空白文档上，使用 [Window 反射探针](tests/chrome/prototypes.py) 采集两版 Chrome 的结果，再分别用常规 CPython 3.11 和 3.15 核对。下表是两种 Python 都匹配的项目数 / 采样数。

| 采样内容 | Chrome 145 | Chrome 154 |
| --- | ---: | ---: |
| 接口及特殊原型记录（含父原型标记与键顺序） | 896 / 896 | 917 / 917 |
| 构造器与原型的自有属性描述符 | 13,078 / 13,078 | 13,472 / 13,472 |
| 函数、getter、setter 的名称和参数长度 | 9,022 / 9,022 | 9,382 / 9,382 |

这是**接口形态**对照。切换 IDL 不会更换 V8 引擎，已经暴露的成员也可能仍是占位。查看[已实现行为与限制](docs/FEATURES.md)、[如何生成其他版本](docs/development/IDL.md)和[如何复测](tests/chrome/README.md)。

## 用 Python 实现 Web 对象

页面脚本依赖的 Web API 只有接口定义，暂时缺少实现？可以先用 `WebAPI` 子类补上脚本实际调用的几个成员。**改完 Python 代码，重新运行脚本就能验证，无需编译 Rust、重新打包或等待 pyv8c 发版。**

例如，页面会调用 `navigator.gpu.getPreferredCanvasFormat()` 选择像素格式。用两个 Python 类就能离线验证这段逻辑，同时检查页面拿到的对象是否具有 `GPU` 原型，以及重复读取时是否仍是同一个对象。

```python
from pyv8c import Browser, WebAPI


class Navigator(WebAPI):
    @property
    def gpu(self):
        return GPU()


class GPU(WebAPI):
    def getPreferredCanvasFormat(self):
        return "bgra8unorm"


with Browser() as browser, browser.new_profile() as profile:
    profile.overrides.register(Navigator, GPU)
    page = profile.new_page()
    page.set_content("<canvas></canvas>", url="https://example.test/")
    print(page.evaluate_json("""[
        navigator.gpu.getPreferredCanvasFormat(),
        navigator.gpu instanceof GPU,
        navigator.gpu === navigator.gpu
    ]"""))
```

```text
['bgra8unorm', True, True]
```

把返回值改为 `"rgba8unorm"`，就能测试页面对另一种格式的处理。示例只模拟格式查询，不执行 GPU 运算。pyv8c 根据 IDL 保持对象原型和身份。

在 Profile 首次建页前登记，覆盖只对该 Profile 的页面和 iframe 生效。未覆盖的原生成员继续直接执行，不经过 Python。只改固定值可用 `configure()`，需要在 V8 中运行函数可用 `javascript()`。更多示例见[返回真实 DOM 节点、调用原生方法和维护实例状态](docs/ENVIRONMENT.md#显式覆盖-web-api)。

## TLS 与代理

在同一个 `transport` 中设置 TLS 指纹预设和 HTTP(S) 代理。下面两个会话都使用 `chrome154`，一个继承代理，另一个用 `proxy=None` 切换为直连：

```python
from pyv8c import Browser

with Browser(transport={
    "tls_profile": "chrome154",
    "proxy": "http://127.0.0.1:7890",
}) as browser:
    proxied = browser.new_profile()
    direct = browser.new_profile(transport={"proxy": None})
    print(proxied.transport["proxy"], direct.transport.get("proxy"))
    # http://127.0.0.1:7890 None
```

示例只读取配置，不发起网络请求。内置 [TLS 预设](src/pyv8c/tls_profiles.json) 包括 `chrome145`、`chrome154` 和 `chrome159`。选择 TLS 预设不会自动改变 IDL 或 User-Agent。详见[代理与超时](docs/NETWORK.md)和 [TLS 参数](docs/NETWORK-TLS-PRESETS.md)。

<details>
<summary>为其他 Chrome 版本生成 IDL、环境和 TLS 配置</summary>

**可选版本不限于仓库内置的几份归档。** 准备好目标版本的源码、生成绑定和对应的 Chrome，就可以用仓库工具生成自己的 IDL、环境和 TLS 配置，无需重新编译 pyv8c。三类配置可以分别生成、独立加载。

| 想切换的内容 | 如何生成 | 如何加载 |
| --- | --- | --- |
| Web API 接口与原型 | [`tools.idl.build`](tools/idl/README.md) 从目标 Chromium 源码和 Blink 生成绑定提取定义，再用[同版本 Chrome 采集接口暴露信息](tools/environment/README.md)，生成运行包 | `Browser(idl_path="idls/<版本>.zip")` |
| 语言、设备、屏幕等环境值 | [环境采集工具](tools/environment/README.md) 从目标 Chrome 采集[环境快照](docs/ENVIRONMENT.md) | `Browser(environment="envs/<版本>.json")` |
| TLS 握手参数 | [`generate_profile.py`](tools/tls/README.md#从本机-chrome-生成-profile) 通过本机回环服务采集目标 Chrome 的 ClientHello，将后端支持的字段生成 TLS 预设 | `Browser(tls_profiles_path="profiles.json", transport={"tls_profile": "<预设名>"})` |

</details>

## 并发与隔离

这是首屏动画的完整示例。三个协程分别创建一个 `Profile`，并发加载同一份 HTML。问候语由页面里的 JavaScript 选择，Python 通过 `evaluate_json()` 读回结果。

```python
import asyncio
from pyv8c.async_api import Browser

HTML = """<h1></h1><script>
  const greetings = { 'zh-CN': '你好', 'en-US': 'Hello', 'ja-JP': 'こんにちは' };
  document.querySelector('h1').textContent = greetings[navigator.language];
</script>"""


async def visit(browser, language, cores, width):
    profile = await browser.new_profile(environment={
        "navigator": {"languages": [language], "hardware_concurrency": cores},
        "screen": {"width": width},
    })
    page = await profile.new_page()
    await page.set_content(HTML)
    return await page.evaluate_json("""[
        document.querySelector('h1').textContent, navigator.language,
        navigator.hardwareConcurrency, screen.width
    ]""")


async def main():
    async with Browser() as browser:
        results = await asyncio.gather(
            visit(browser, "zh-CN", 16, 1920),
            visit(browser, "en-US", 8, 1440),
            visit(browser, "ja-JP", 12, 2560),
        )
        for row in results:
            print(*row, sep=" | ")


asyncio.run(main())
```

```text
你好 | zh-CN | 16 | 1920
Hello | en-US | 8 | 1440
こんにちは | ja-JP | 12 | 2560
```

| 资源 | 同一 Profile 下的独立页面 | 不同 Profile |
| --- | --- | --- |
| 环境、TLS 与代理配置 | 共享 | 独立配置 |
| Cookie、连接池、同源 localStorage | 共享 | 隔离 |
| JS 全局对象、页面执行线程、V8 Isolate | 独立 | 独立 |

`browser.new_page()` 默认复用同一 Profile。需要独立会话时，显式调用 `browser.new_profile()`。同一页面树内的 iframe 共享执行线程和 Isolate，各自拥有 Realm。

<details>
<summary>查看 Browser、Profile 与 Page 的隔离边界</summary>

```mermaid
flowchart TD
    B[Browser · Chrome 154 IDL] --> A[Profile A · zh-CN]
    B --> C[Profile B · en-US]
    A --> P1[Page 1 · Isolate 1]
    A --> P2[Page 2 · Isolate 2]
    C --> P3[Page 3 · Isolate 3]
    C --> P4[Page 4 · Isolate 4]
    classDef first fill:#116455,color:#fff,stroke:#61e6c0
    classDef second fill:#254e87,color:#fff,stroke:#8eb9ff
    class A,P1,P2 first
    class C,P3,P4 second
```

</details>

## 性能实测

在 i7-11700K（8 核 16 线程）上，新旧两版 pyv8c 都用一个 Python 进程、一个 Browser 和四个 Profile，**并发导航 32 个页面**。每次导航从本地 HTTP 服务请求一份 HTML 和两个脚本，并校验 DOM 和计算结果。

| Python | 旧版默认（页/秒） | 旧版 4 线程（页/秒） | 新版（页/秒） | 新版 / 较快的旧版 |
| --- | ---: | ---: | ---: | ---: |
| 3.15 | 90.44 | 86.73 | **744.03** | **8.23×** |

表中为切换到标准 `abi3` 之前的常规版 CPython 3.15 历史实测。新版 P95 约为 **79 ms**。新版同时使用了更多 CPU，每页消耗的 CPU 时间也更高。结果包含网络引擎与调度模型的差异，不代表所有页面都能达到相同倍率。

[新旧版延迟、CPU 与内存](docs/BENCHMARKS.md#新旧框架对照) · [各进程实测数据](assets/paired.csv)

### 并发页面数对吞吐和延迟的影响

![新版 pyv8c 在不同并发页面数下的吞吐和 P95 延迟](assets/throughput.svg)

这是单独测量的**新版并发扩展性**，只改变并发页面数。以 Python 3.15 为例，8 页并发时约 608 页/秒，P95 为 22 ms；32 页并发时约 738 页/秒，P95 为 77 ms。64 页时两次运行结果波动较大。

[各档测试口径与资源开销](docs/BENCHMARKS.md#新版并发扩展性) · [逐轮数据](assets/navigation.csv) · [复现脚本](tools/bench_navigation.py)

## Web API Trace

当页面结果与预期不符时，开启 `trace=True` 就能看到脚本访问了哪些 Web API。下面用 `detailed` 格式把调用对应到 `demo.js` 的行列位置：

```python
from pyv8c import Browser, TraceConfig

with Browser(trace=TraceConfig(style="detailed")) as browser:
    page = browser.new_page()
    result = page.evaluate("""const label = document.createElement('span');
label.id = 'greeting';
label.textContent = navigator.language;
document.body.appendChild(label);
document.querySelector('#greeting').textContent""", filename="demo.js")
    print(result)
```

![五行 JavaScript 的 12 条真实 Trace 记录：读取浏览器语言、写入 span，再通过选择器找回同一个节点](assets/demo.gif)

看上图中的 `#3`：第 1 行创建 `span`，第 3 行写入 `zh-CN`，第 5 行通过 `querySelector` 找回同一个节点。

<details>
<summary>深度跟踪与默认过滤示例</summary>

下面这段脚本既读取了 `Array` 和 `parseInt`，也访问了浏览器语言。开启深度跟踪后，默认过滤会让你直接看到后两条与语言相关的记录。

```python
from pyv8c import Browser, TraceConfig

with Browser(trace=TraceConfig(mode="deep", style="detailed")) as browser:
    browser.new_page().evaluate(
        "window.parseInt('42'); window.Array; navigator.language", filename="read.js"
    )
```

![同一段脚本：关闭默认过滤时记录 6 条，启用后保留 Window.navigator 和 Navigator.language 两条](assets/trace-filter.svg)

</details>

[Trace 配置与离线分析](docs/TRACE.md) · [控制台与文件日志](docs/LOGGING.md)

## 文档与贡献

[Python API 与安装](docs/USAGE.md) · [文档索引](docs/README.md) · [架构图](docs/development/ARCHITECTURE.md) · [源码构建](docs/development/DEVELOPMENT.md) · [贡献前必读](AGENTS.md)

## 赞赏

如果 pyv8c 帮你省下了调试时间，欢迎请我喝杯咖啡。给项目点个 Star、提交 Issue 或分享使用经验，也都是对项目的支持。

| 微信赞赏码 | 支付宝赞赏码 |
| :---: | :---: |
| <img src="assets/wechat_reward_code.jpg" alt="微信赞赏码" width="220" /> | <img src="assets/alipay_reward_code.jpg" alt="支付宝赞赏码" width="220" /> |

## 许可证

pyv8c 采用 [MIT 许可证](LICENSE)，可免费使用、修改、分发和商用。分发软件副本或其实质性部分时，请保留版权与许可声明。第三方组件遵循[各自的许可证](licenses/THIRD_PARTY_NOTICES.md)。
