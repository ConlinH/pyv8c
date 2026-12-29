<div align="center">

<img src="assets/logo.svg" width="184" alt="pyv8c" />

# 在 Python 中运行网页脚本，追踪 Web API 调用

**V8 执行 JavaScript，Rust 处理浏览器行为。一个 Python 进程，多套隔离环境，无需启动 Chrome。**

[![Windows x64](https://img.shields.io/badge/Windows-x64-2563eb)](docs/USAGE.md) [![CPython 3.11–3.15](https://img.shields.io/badge/CPython-3.11--3.15-3974a5)](docs/USAGE.md) [![Chrome IDL 145 / 154](https://img.shields.io/badge/Chrome_IDL-145%20%7C%20154-147d71)](idls/) [![MIT](https://img.shields.io/badge/license-MIT-178550)](LICENSE)

[快速开始](#快速开始) · [跟踪脚本](#跟踪脚本) · [切换版本](#切换版本) · [并发与隔离](#并发与隔离) · [TLS 与代理](#tls-与代理) · [性能实测](#性能实测) · [完整文档](docs/README.md)

</div>

![五行 JavaScript 的 12 条真实 Trace 记录：读取浏览器语言、写入 span，再通过选择器找回同一个节点](assets/demo.gif)

跟着对象编号 `#3` 看：第 1 行创建 `span`，第 3 行把 `navigator.language` 的值 `zh-CN` 写进它的 `textContent`，第 5 行通过 `querySelector` 找回了同一个节点。上图按源码行放慢回放，记录来自下面的示例。

## 快速开始

在 Windows x64 上，常规 CPython 3.11–3.15 可直接 [安装同一个 wheel](docs/USAGE.md#安装与运行环境)。这段代码直接操作空白文档，无需联网：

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

默认环境输出 `zh-CN`。去掉 `trace=...` 即可关闭跟踪；要加载实际页面，在执行脚本前调用 `page.goto(url)`。

## 跟踪脚本

下面这段脚本既读取了 `Array` 和 `parseInt`，也访问了浏览器语言。开启深度跟踪后，默认过滤会让你直接看到后两条与语言相关的记录。

```python
from pyv8c import Browser, TraceConfig

with Browser(trace=TraceConfig(mode="deep", style="detailed")) as browser:
    browser.new_page().evaluate(
        "window.parseInt('42'); window.Array; navigator.language", filename="read.js"
    )
```

![同一段脚本：关闭默认过滤时记录 6 条，启用后保留 Window.navigator 和 Navigator.language 两条](assets/trace-filter.svg)

`trace=True` 记录绑定调用。`mode="deep"` 还会观察动态属性、`in` 和属性描述符查询；`style="detailed"` 在有可用栈帧时标出文件名、行号和列号。默认过滤只隐藏常见全局名称的读取，写入和删除仍可见。

- **查指定脚本：** `scripts="*/app.js"`，或用 `interfaces=("Navigator", "Screen")` 只看指定接口。
- **恢复某个全局名称：** `keep_members="Window.Array"`；查看完整范围用 `default_filter=False`。
- **离线分析：** 给 `Browser` 传入 `log=LogConfig(output="trace.jsonl", format="jsonl")`，再用 `TraceReader` 筛选异常、占位调用和参数。参见 [Trace 用法](docs/TRACE.md)与[日志配置](docs/LOGGING.md)。

## 切换版本

同一份 Python 扩展，换一个 [IDL 包](idls/)，V8 就会按目标版本安装构造器、原型链、属性描述符和方法签名。例如，在仓库根目录运行：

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

## 并发与隔离

一个 `Browser` 固定一份 IDL。不同 `Profile` 可以覆盖[环境文件](envs/)里的语言、插件、设备、屏幕和视口。让两套环境并发执行同一段脚本：

```python
import asyncio
from pyv8c.async_api import Browser


async def inspect(browser, locale, cores, width):
    profile = await browser.new_profile(environment={
        "navigator": {"languages": [locale], "hardware_concurrency": cores},
        "screen": {"width": width},
    })
    page = await profile.new_page()
    return await page.evaluate(
        "[navigator.language, navigator.hardwareConcurrency, screen.width].join(' / ')"
    )


async def main():
    async with Browser() as browser:
        print(await asyncio.gather(
            inspect(browser, "zh-CN", 16, 1920),
            inspect(browser, "en-US", 8, 1440),
        ))


asyncio.run(main())
```

```text
['zh-CN / 16 / 1920', 'en-US / 8 / 1440']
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

### 为其他 Chrome 版本生成配置

**可选版本不限于仓库内置的几份归档。** 准备好目标版本的源码、生成绑定和对应的 Chrome，就可以用仓库工具生成自己的 IDL、环境和 TLS 配置，无需重新编译 pyv8c。三类配置可以分别生成、独立加载。

| 想切换的内容 | 如何生成 | 如何加载 |
| --- | --- | --- |
| Web API 接口与原型 | [`tools.idl.build`](tools/idl/README.md) 从目标 Chromium 源码和 Blink 生成绑定提取定义，再用[同版本 Chrome 采集接口暴露信息](tools/environment/README.md)，生成运行包 | `Browser(idl_path="idls/<版本>.zip")` |
| 语言、设备、屏幕等环境值 | [环境采集工具](tools/environment/README.md) 从目标 Chrome 采集[环境快照](docs/ENVIRONMENT.md) | `Browser(environment="envs/<版本>.json")` |
| TLS 握手参数 | [`generate_profile.py`](tools/tls/README.md#从本机-chrome-生成-profile) 通过本机回环服务采集目标 Chrome 的 ClientHello，将后端支持的字段生成 TLS 预设 | `Browser(tls_profiles_path="profiles.json", transport={"tls_profile": "<预设名>"})` |

## 性能实测

**同样是 32 个页面并发导航，新版与旧版 pyv8c 相差多少？** 在 i7-11700K（8 核 16 线程）上，两版都用一个 Python 进程、一个 Browser 和四个 Profile 加载同一份本地页面。每次导航请求一份 HTML 和两个脚本，并校验 DOM 和计算结果。

| Python | 旧版默认（页/秒） | 旧版 4 线程（页/秒） | 新版（页/秒） | 新版 / 较快的旧版 |
| --- | ---: | ---: | ---: | ---: |
| 3.15 | 90.44 | 86.73 | **744.03** | **8.23×** |

表中为切换到标准 `abi3` 之前的常规版 CPython 3.15 历史实测。新版 P95 约为 **79 ms**。新版同时使用了更多 CPU，每页消耗的 CPU 时间也更高。结果包含网络引擎与调度模型的差异，不代表所有页面都能达到相同倍率。

[新旧版延迟、CPU 与内存](docs/BENCHMARKS.md#新旧框架对照) · [各进程实测数据](assets/paired.csv) · [复现脚本](tools/bench_legacy.py)

<details>
<summary>新版并发曲线：从 1 页到 64 页，吞吐和延迟如何变化？</summary>

![新版 pyv8c 在不同并发页面数下的吞吐和 P95 延迟](assets/throughput.svg)

这是单独测量的**新版并发扩展性**，只改变并发页面数。以 Python 3.15 为例，8 页并发时约 608 页/秒，P95 为 22 ms；32 页并发时约 738 页/秒，P95 为 77 ms。64 页时两次运行结果波动较大。

[各档测试口径与资源开销](docs/BENCHMARKS.md#新版并发扩展性) · [逐轮数据](assets/navigation.csv) · [复现脚本](tools/bench_navigation.py)

</details>

## 功能范围

<details>
<summary>展开查看 pyv8c 的功能范围</summary>

| 功能 | 说明 |
| --- | --- |
| JavaScript | V8 执行、Promise、定时器、执行超时与取消 |
| 页面 | HTTP(S) 导航、HTML、经典脚本与 ES 模块、iframe、DOM 查询和修改、事件与 MutationObserver |
| 网络 | 宿主请求、页面 Fetch 与异步 XHR、Cookie、代理、HTTP/2 和 TLS 1.2/1.3 |
| TLS | JSON 预设目录、套件及扩展配置，内置 `chrome145`、`chrome154`、`chrome159` |
| 环境 | Browser/Profile 分层设置语言、设备、屏幕、视口和 Navigator 字段，选择版本化 IDL |
| 数据与消息 | URL、Blob/File、编解码、结构化克隆、经典 DedicatedWorker 与消息通道 |
| 样式与存储 | 常用 CSS、块/Flex/Grid 布局、内存 Storage、基础 Canvas 2D 和 SVG 几何 |
| 诊断 | 控制台/文件日志、JSONL、Web API Trace、占位调用统计和显式 Python 覆盖 |

目前不提供完整排版绘制、WebGL、ServiceWorker、流式正文或 HTTP/3。详见[功能范围](docs/FEATURES.md)。

</details>

## 文档与贡献

[Python API 与安装](docs/USAGE.md) · [文档索引](docs/README.md) · [架构图](docs/development/ARCHITECTURE.md) · [源码构建](docs/development/DEVELOPMENT.md) · [贡献前必读](AGENTS.md)

## 许可证

pyv8c 采用 [MIT 许可证](LICENSE)，可免费使用、修改、分发和商用。分发软件副本或其实质性部分时，请保留版权与许可声明。第三方组件遵循[各自的许可证](licenses/THIRD_PARTY_NOTICES.md)。
