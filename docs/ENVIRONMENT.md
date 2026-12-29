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

在创建该 Profile 的第一个页面前，通过 `profile.web_api_overrides` 登记覆盖。覆盖在首次建页时冻结，不支持建页后修改。静态值使用 `configure()`，getter、setter 和方法使用对应装饰器或回调参数：

```python
from pyv8c import Browser

with Browser() as browser:
    with browser.new_profile() as profile:
        profile.web_api_overrides.configure({"Navigator.language": "en-US"})

        @profile.web_api_overrides.method("Document", "hasFocus")
        def has_focus():
            return True

        page = profile.new_page()
        print(page.evaluate("document.hasFocus()"))  # "true"
```

覆盖只作用于当前 Profile，需通过所选 IDL 的准入校验，不能任意添加接口。回调参数和返回值使用 JSON 可表示的数据，单次回调编码结果上限为 1 MiB。同步与异步 Browser 都使用同步 Python 回调。默认已实现的 Web API 无需这些 hook。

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
    print(profile.web_api_overrides.diagnostics(reset=True))
    # {'Document.createRange.method': 2}
```

`diagnostics()` 汇总 Profile 仍活跃的页面，导航不会清空该页统计。`reset=True` 返回统计后清空，下一次命中会再次提醒。定位具体脚本和调用顺序使用 [Trace](TRACE.md)。

非法构造、错误接收者、真实实现或显式覆盖抛出的异常、执行终止不适用占位策略。占位 Promise 兑现不代表完成真实操作；继续使用 `undefined` 仍可能触发 TypeError，依赖回调的脚本仍可能等待。

实际支持范围见[功能范围与限制](FEATURES.md)。IDL 归档生成和签名链接见[开发文档](development/IDL.md)。
