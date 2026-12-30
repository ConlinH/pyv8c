# 环境与接口配置

IDL 包决定某个版本的接口、成员、签名和暴露范围；Environment 决定语言、设备、屏幕等环境值；TLS profile 决定网络握手配置。三者分别选择，不会根据名称自动联动。

## 选择 IDL 版本

随包默认 IDL 为 Chromium 154，仓库提供 `145.0.7632.162` 和 `154.0.8030.0` 两份归档。Browser 创建时读取并固定归档，所有 Profile 使用该版本：

```python
from pyv8c import Browser

with Browser(idl_path="idls/145.0.7632.162.zip") as browser:
    print(browser.idl_version)
    page = browser.new_page()
    print(page.evaluate("globalThis === window"))
```

示例路径相对于当前工作目录。安装 wheel 后，外部版本包需由调用方提供；省略 `idl_path` 使用包内默认归档。选择 IDL 不会更换 V8 引擎版本，也不保证所有接口具备完整行为。

## 配置环境

Browser 提供默认值，Profile 可按字段覆盖。`environment` 接受字典或 UTF-8 JSON 文件路径，不能直接传 JSON 文本。可以用 `browser.environment` 和 `profile.environment` 查看有效值。

```python
from pyv8c import Browser

with Browser(environment={"navigator": {"languages": ["en-US", "en"]}}) as browser:
    with browser.new_profile(environment={
        "navigator": {"connection": {"rtt": 250}},
        "window": {"inner_width": 1024, "inner_height": 768},
    }) as profile:
        page = profile.new_page()
        print(page.evaluate("navigator.language"))  # en-US
        print(page.evaluate("navigator.connection.rtt"))  # 250
        print(page.evaluate("innerWidth + 'x' + innerHeight"))  # 1024x768
```

配置按 Web API 归属组织。对象按字段合并，例如上例只覆盖 `rtt`，保留 Browser 的 `downlink`、`effective_type` 和 `save_data`。数组整体替换。以下点号表示嵌套路径，JSON 中需逐层写成对象。

| 配置路径 | 字段 |
| --- | --- |
| `navigator` | `user_agent`、`app_version`、`vendor`、`platform`、`webdriver`、`on_line`、`language`、`languages`、`hardware_concurrency`、`device_memory`、`max_touch_points`、`plugins` |
| `navigator.connection` | `effective_type`、`rtt`（毫秒）、`downlink`（Mbps）、`save_data` |
| `navigator.battery` | `charging`、`charging_time`（秒）、`discharging_time`（秒）、`level`（0 到 1）；通过 `navigator.getBattery()` 读取 |
| `window` | `inner_width`、`inner_height`、`outer_width`、`outer_height`、`device_pixel_ratio` |
| `screen` | `width`、`height`、`avail_width`、`avail_height`、`color_depth`、`pixel_depth` |
| `intl` | `timezone`，记录采集时区，暂不支持按 Profile 切换 |

仅设置 `navigator.languages` 时，首项成为 `navigator.language`；只设置 `language` 时会生成单项列表。两者同时设置时首项必须一致。

完整配置示例见 [envs](../envs/)。环境值受字段和类型校验；修改 Environment 不会增加 IDL 接口，也不会实现缺失的 Web API。User-Agent 和语言相关设置还会影响对应请求头。

### 插件和设备快照

[Chrome 145](../envs/145.0.7632.162.json) 与 [Chrome 154](../envs/154.0.8030.0.json) 的默认配置各有 5 个 PDF 插件。只需配置 `navigator.plugins`，Rust 会按首次出现的顺序生成 `navigator.mimeTypes`。相同类型出现在多个插件时，全局 MIME 项的 `enabledPlugin` 指向第一个提供该类型的插件。单个插件中的 MIME 项指回它自己。只要声明了 `application/pdf`，`pdfViewerEnabled` 就为真。插件条目只提供浏览器元数据，不会加载本机插件或渲染 PDF。

```python
from pyv8c import Browser

with Browser(environment="envs/154.0.8030.0.json") as browser:
    profile = browser.new_profile(environment={
        "navigator": {
            "plugins": [{
                "name": "Reader",
                "filename": "reader",
                "description": "Document reader",
                "mime_types": [{"type": "application/example", "suffixes": "ex"}],
            }],
            "connection": {"effective_type": "3g", "rtt": 250, "downlink": 0.8},
            "battery": {
                "charging": False, "level": 0.5, "charging_time": None, "discharging_time": 3600,
            },
        },
    })
    page = profile.new_page()
    print(page.evaluate("navigator.mimeTypes[0].enabledPlugin.name"))  # Reader
```

Profile 覆盖会整体替换插件列表。传入 `{"navigator": {"plugins": []}}` 可清空两个集合。插件名和同一插件内的 MIME 类型必须非空且唯一。省略 `mime_types` 表示没有关联类型，省略文件名、说明或后缀时读取为空字符串。

`navigator.connection.effective_type` 支持 `slow-2g`、`2g`、`3g` 和 `4g`。连接数据是采集时的估计值，修改它不会改变传输限速或延迟。电池时间使用非负秒数，JSON 中的 `null` 在 JavaScript 中读作 `Infinity`。连接和电池状态在 Profile 生命周期内保持固定，不监听真实设备变化。iframe 继承配置并使用自己的包装器。运行时的文档焦点、iframe 尺寸、存储实际用量和写入限额仍由相应组件管理。

## 显式覆盖 Web API

先创建 Profile，再用 `profile.overrides` 配置。只需选择适合当前需求的入口：

| 需求 | 入口 | 访问时在哪里执行 |
| --- | --- | --- |
| 批量指定固定属性值 | `configure({...})` | 原生层读取，不调用 Python |
| 改写行为、维护实例状态或返回接口对象 | `register(类名, ...)` | 只有命中显式覆盖时才调用同步 Python 方法 |
| 直接处理 JS 闭包、Promise 或页面对象 | `javascript({...})` | 当前接收者所在的 V8 Realm |

三个入口可组合使用。下面分别设置语言、用 Python 覆盖焦点查询、在 JS 中读写文档标题：

```python
from pyv8c import Browser, WebAPI


class Document(WebAPI):
    def hasFocus(self):
        return True


with Browser() as browser, browser.new_profile() as profile:
    overrides = profile.overrides
    overrides.configure({"Navigator.language": "en-US"})
    overrides.register(Document)
    overrides.javascript({
        "Document.title": {
            "get": "function() { return this.label || ''; }",
            "set": "function(v) { this.label = String(v); }",
        },
    })
    page = profile.new_page()
    assert page.evaluate_json("""
        document.title = 'Demo';
        [navigator.language, document.hasFocus(), document.title]
    """) == ["en-US", True, "Demo"]
```

在 Profile **首次建页前**完成登记。同步和异步 Profile 都直接调用这三个方法，无需 `await`。登记对同一 Profile 的所有页面和 iframe 生效，独立 Worker 暂不继承。

每次调用按整批校验。成员名使用所选 IDL 的声明接口。同一成员的读和写可以分别登记，同一方向不能重复登记。遇到未知成员、类型不匹配或冲突，整批不生效，之前成功的批次保留。不能替换受保护的 Window 身份，也不能添加当前 IDL 没有的接口。

### 固定属性值

`configure()` 接受以 `接口.属性` 为键的字典。普通固定值可以是字符串、数值、布尔值或 `None`；环境字段按其配置类型校验，例如 `Navigator.languages` 可以传列表。环境字段只接受固定值，语言、UA 等也会更新 Profile 的有效环境和相应 HTTP 请求头。只配置设备和语言时，可以直接使用 `new_profile(environment=...)`。

### Python 类和真实 DOM 对象

类名与接口名相同，只定义要改的成员。实例方法用 `self`，读写属性用 `@property` 和对应的 setter。直接返回页面已有的节点可以保留 JS 对象身份：

```python
from pyv8c import Browser, WebAPI


class Document(WebAPI):
    def elementFromPoint(self, x, y):
        if x < 100:
            return self._document.querySelector("#target")
        return self._original()


with Browser() as browser, browser.new_profile() as profile:
    profile.overrides.register(Document)
    page = profile.new_page()
    page.set_content('<div id="target"></div>')
    assert page.evaluate("document.elementFromPoint(10,20) === document.body.firstChild") == "true"
```

- `self._original()` 按原接收者和原始 JS 实参执行当前绑定。每调用一次就执行一次，保留副作用。要更改参数或访问其他原生成员，使用 `self._native`。不要通过 `self._this` 再次调用同一覆盖，这会触发递归保护。
- JS 对象参数以 `WebObject` 临时引用传入。`node.interface` 返回接口名，`node.id`、`node["id"]`、`node.id = "x"` 和 `node.setAttribute("id", "x")` 访问真实对象。遇到同名 Python 属性用下标。普通字典、列表按 JSON 值返回，不支持嵌入临时引用。
- `None` 对应 `null`，`pyv8c.undefined` 对应 `undefined`。直接返回收到的 BigInt 可保留其类型。单次 Python 回调的编码结果上限为 1 MiB。
- 仅在本次同步方法执行期间、当前 owner 线程上使用临时引用。过期或跨线程操作会抛出 `ReferenceError`。不能在回调中同步等待 `page.evaluate()`。V8 的执行预算无法中断阻塞中的 Python 代码。

### 每个对象有独立的 self

下面为 URL 增加一次性的来源记录，实际 URL 仍由 Rust 解析和更新。两个 URL 互不影响；修改 `host` 后，原生 `href` 立即反映变化。

```python
from pyv8c import Browser, WebAPI


class URL(WebAPI):
    def __init__(self, url, base=None):
        self._initial = self._native.host

    def __attach__(self):
        self._initial = self._native.host

    @property
    def host(self):
        return self._native.host

    @host.setter
    def host(self, value):
        self._native.host = value

    def toString(self):
        return f"{self._initial} -> {self._native.toString()}"


with Browser() as browser, browser.new_profile() as profile:
    profile.overrides.register(URL)
    page = profile.new_page()
    assert page.evaluate_json("""
        const t = new URL('https://www.test.com/a?t=1');
        const other = URL.parse('https://other.test/');
        t.host = 'cdn.test:8443';
        [t.host, t.href, other.host, t.toString()]
    """) == [
        "cdn.test:8443", "https://cdn.test:8443/a?t=1", "other.test",
        "www.test.com -> https://cdn.test:8443/a?t=1",
    ]
```

- `new URL(...)` 先完成原生构造，再用原始 JS 实参调用 `__init__`。非法构造不会进入 Python。`URL.parse()` 或页面解析得到的对象没有构造实参，首次命中实例成员时调用 `__attach__()`；没有该方法时，仅在 `__init__` 可无参调用时执行它。
- `self._native` 直接读写原生成员或调用原生方法，避免递归。`self._this` 按页面正常规则访问当前接收者，`self._window`、`self._document` 指向它所在的环境。这些引用只在当前回调内有效，跨调用仅在 `self` 上保留普通 Python 数据。
- 静态方法用 `@staticmethod`。只有 IDL 已允许对象直接调用时才可定义 `__call__`。覆盖不能让 `URL(...)` 省略 `new`，也不能让 `new GPU()` 合法。

### 返回接口对象

把返回的类型一起注册。下面的 `GPU` 和 `GPUAdapter` 是用户提供的接口实现，用来演示对象身份和异步结果，不提供实际 GPU 运算。

```python
from pyv8c import Browser, WebAPI


class Navigator(WebAPI):
    language = "en-US"

    @property
    def gpu(self):
        return GPU()


class GPU(WebAPI):
    def getPreferredCanvasFormat(self):
        return "bgra8unorm"

    def requestAdapter(self, options=None):
        return GPUAdapter()


class GPUAdapter(WebAPI):
    pass


with Browser() as browser, browser.new_profile() as profile:
    profile.overrides.register(Navigator, GPU, GPUAdapter)
    page = profile.new_page()
    page.set_content("<p>Demo</p>", url="https://example.test/")
    assert page.evaluate_json("""
        const g = navigator.gpu;
        const request = g.requestAdapter();
        request.then(value => globalThis.adapter = value);
        [g === navigator.gpu, g instanceof GPU, g.getPreferredCanvasFormat(),
         request instanceof Promise]
    """) == [True, True, "bgra8unorm", True]
    assert page.evaluate("adapter instanceof GPUAdapter") == "true"
```

IDL 决定返回接口、`SameObject` 和 Promise 行为。只允许为无需专用原生状态的接口创建扩展对象。不能靠声明同名 Python 类构造 DOM 节点、网络连接或设备资源。要返回现有 DOM 对象，直接返回 `self._document.body` 等当前作用域内的对象。包装器回收、文档退役或 Page 关闭后，框架释放对应的 Python 实例引用。请在 getter 内创建并返回新实例；不要把同一个 Python 对象作为多个页面或 iframe 的返回值。并发返回同一实例时，只有一个页面能成功关联，另一方会报错。需要稳定身份的成员（如 `navigator.gpu`）由框架按 `SameObject` 保持同一对象。

固定值（如上例的 `language`）不逐次回调 Python。常用高频成员优先保留原生实现，未登记的成员不会因注册其他类而进入 Python。

### 在 JS 中实现成员

`javascript()` 的键是 `接口.成员`。方法直接写函数表达式，属性用包含 `get`、`set` 之一或两者的字典。需要动态 `this` 时使用普通函数。下面同时覆盖一个只读方向和一个方法：

```python
from pyv8c import Browser

with Browser() as browser, browser.new_profile() as profile:
    profile.overrides.javascript({
        "Document.title": {"get": "function() { return 'Demo'; }"},
        "Document.elementFromPoint": "function(x, y) { return this.body; }",
    })
    page = profile.new_page()
    assert page.evaluate_json("""
        [document.title, document.elementFromPoint(1, 2) === document.body]
    """) == ["Demo", True]
```

只传入可信源码。登记时检查 IDL、字典结构和非空源码；函数表达式在每个 Realm 首次调用时编译并缓存，因此语法错误或表达式结果不是函数的错误在调用时报告。不同页面和 iframe 不共享 JS 闭包。带 `[SameObject]` 的 getter 按接收者缓存首次成功返回的对象。

## 未实现成员

接口存在、能读取方法或能枚举原型，不等于行为已经实现。仅当已安装的成员没有原生实现也没有显式覆盖，且实际执行调用时，才使用以下占位结果：

| 调用 | 页面可观察到的结果 |
| --- | --- |
| 普通方法、getter | 返回 `undefined`，不转换实参、不调用传入的回调 |
| setter | 不写入状态；赋值表达式仍返回右值 |
| IDL 声明返回 Promise 的成员 | 返回方法所在 Realm 的 Promise，兑现值为 `undefined` |
| 允许 new 的未实现构造器 | 保留空实例和原型链；继承 EventTarget 的实例可使用已有监听器机制 |

每页每个调用槽首次命中时向标准错误流提醒，例如 `[pyv8c] WARNING: Document.createRange.method is not implemented`。提醒不包含实参，不要求启用 Trace，getter 和 setter 分开计数。

```python
from pyv8c import Browser

with Browser() as browser:
    profile = browser.new_profile()
    page = profile.new_page()
    print(page.evaluate("document.createRange(); document.createRange() === undefined"))
    print(profile.unimplemented(reset=True))
    # {'Document.createRange.method': 2}
```

`profile.unimplemented()` 汇总 Profile 仍活跃的页面，无需注册任何覆盖，导航不会清空该页统计。`reset=True` 返回统计后清空，下一次命中会再次提醒。异步接口用 `await profile.unimplemented(reset=True)`。定位具体脚本和调用顺序使用 [Trace](TRACE.md)。

非法构造、错误接收者、真实实现或显式覆盖抛出的异常、执行终止不适用占位策略。占位 Promise 兑现不代表完成真实操作；继续使用 `undefined` 仍可能触发 TypeError，依赖回调的脚本仍可能等待。

实际支持范围见[功能范围与限制](FEATURES.md)。IDL 归档生成和签名链接见[开发文档](development/IDL.md)。
