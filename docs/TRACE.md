# Web API Trace

用 `TraceConfig` 选择要跟踪的 JavaScript 操作，用 [LogConfig](LOGGING.md) 指定输出位置。记录直接交给 Browser 日志系统，无需轮询页面。要查看网络、导航、定时器等框架事件，请改用[框架诊断日志](LOGGING.md#框架-debug--trace)。

## 使用

最简用法输出到彩色控制台：

```python
from pyv8c import Browser

with Browser(trace=True) as browser:
    page = browser.new_page()
    page.evaluate("navigator.language", filename="startup.js")
```

需要按字段离线分析时，指定 JSONL 文件并在需要的持久化边界调用 `flush()`：

```python
from pyv8c import Browser, LogConfig

with Browser(
    trace=True,
    log=LogConfig(output="trace.jsonl", format="jsonl"),
) as browser:
    page = browser.new_page()
    page.evaluate("navigator.language", filename="startup.js")
    browser.logs.flush()
```

`Browser(trace=True)` 未指定日志时自动打开控制台。`LogConfig.level` 不过滤显式开启的 Trace。同步模式使用 `browser.logs.flush()`，异步模式使用 `await browser.logs.flush()`。

## 文本风格

`trace=True` 默认选择 `standard`。`TraceConfig(style=...)` 可传给 Browser、Profile 或 Page，独立于采集模式 `mode`。例如同一 Browser 中，一个页面精简输出，另一个页面定位源码：

```python
from pyv8c import Browser, TraceConfig

with Browser(trace=True) as browser:
    browser.new_page().evaluate("navigator.language", filename="startup.js")
    compact = browser.new_page(trace=TraceConfig(style="compact"))
    compact.evaluate('document.createElement("div")')
    detail = browser.new_page(trace=TraceConfig(mode="deep", style="detailed"))
    detail.evaluate('window.example = {}', filename="https://example.org/app.js")
```

以下为三种风格的示例行，时间、编号和位置取决于实际运行：

```text
2026-12-29 10:31:37.402 | TRACE    | Thread-5 | P1:R2 | GET  | navigator.language → "zh-CN" | startup.js
10:31:37.403 | P2:R1 | CALL | document.createElement("div") → HTMLDivElement
2026-12-29 10:31:37.404 | TRACE    | Thread-7 | P3:R1 | SET  | Window.example = Object | https://example.org/app.js:1:16
```

- `standard`：时间、等级、线程、页面和 Realm、操作、表达式。末尾仅显示脚本文件名，去掉查询串和片段。
- `compact`：只保留时分秒与毫秒、页面和 Realm、操作及表达式。
- `detailed`：显示原生类型、已有的非零对象编号和完整脚本来源。行列从 1 开始计数。获取详细调用帧有额外成本，没有可靠身份或来源时省略对应信息。

`P1:R2` 表示 Trace 页编号 1、Realm 2。`HTMLDivElement#12` 中的数字是已有包装器的对象 ID；开启 `record_calls` 后的 `[enter #17]` 和 `[complete #17]` 则用来配对调用，进入时还没有返回值。`GET`、`CALL`、`NEW` 用 `→` 表示结果，`SET` 用 `=` 表示输入。`→ !` 表示抛出异常，`[unimplemented]` 标识占位，`[redacted]` 表示脱敏，`[truncated]` 表示摘要被截断。字符串带引号，数组和二进制视图只显示类型与长度，不展开内容。

深度探针只记录可安全观察的信息。`HAS` 记录存在性，`DESC` 的 `<present>` 只表示有自有属性。`DEF` 和 `DEL` 的 `[probe]` 表示观察到了请求，不保证操作最终成功。GET 的值区分 `<missing>`（Rust 属性策略确认虚拟属性不存在，或整个可安全检查的原型链没有属性）、`undefined`（读取结果确为 JS undefined）和 `<unknown>`（当前拦截器拿不到安全的读取结果）。遇到访问器、Proxy 或后续 V8 拦截器时不额外执行读取，也不臆断属性缺失。未启用的探针不会因为切换文本风格自动打开。

### 赋值探针降噪

深度模式下，缺失属性的 GET 显示为 `<missing>`，实际的 `undefined` 值显示为 `undefined`。若当前拦截器无法安全读取值，Trace 显示 `<unknown>`，不会为了记录而重复执行属性读取。

`standard`、`compact` 和 `detailed` 默认使用相同的降噪规则，无需额外配置。`deep` 模式下，控制台和 Loguru 文本跳过推断为赋值内部检查的 `DESC` 和 `HAS`，保留 `SET`。`bindings` 本身不采集这些属性探针。比如执行 `input.content = "action"` 后再查询 `"content" in input`，详细风格会显示以下两行。

```text
SET  | HTMLInputElement#3.content = "action" | probe.js:1:51
HAS  | "content" in HTMLInputElement#3 → true | probe.js:1:72
```

JSONL 仍按原顺序保存 `SET`、`DESC`、`HAS`、`HAS` 四条记录，只有中间两条带 `probe_origin="assignment_resolution"`。使用 `LogConfig(output="trace.jsonl", format="jsonl", console=True)` 可同时查看精简的控制台输出和完整的文件记录。

V8 不提供查询原因，Rust 根据连续事件推断。关联要求 Realm、文档代次、调用深度、脚本 ID、行列、属性名和接收对象一致。全局对象按 Realm 识别，首次写入时允许中间出现同名的 `WindowProperties.has(false)`。以下序列都可能出现：

- `SET → DESC(false) → HAS(false)`。覆盖继承属性时最后一个 `HAS` 也可能为真。
- `SET → DESC(false)` 或 `SET → HAS(false)`。引擎可能省略一次检查，过滤配置也可能只选中部分操作。
- `SET Window → HAS WindowProperties(false) → DESC Window(false) → HAS Window(false)`。

单独的查询、不同源码位置的显式查询、缺少可靠位置或没有记录对应 `SET` 时，文本保留查询。`standard` 和 `compact` 只在关联所需的探针上读取栈顶位置，不输出行列。需要逐条核实时请以 JSONL 为准，尤其是多个操作共用同一源码位置的情况。

控制台按操作、值类型和异常着色，遵循 `NO_COLOR` 和 `FORCE_COLOR`。文件不写入终端颜色。`LogConfig(format="jsonl", console=True, output="trace.jsonl")` 可以同时保存结构化文件和显示可读文本。JSONL 保留完整脚本来源与结构化参数、值、调用编号；`style` 记录所选风格，`line` 和 `column` 仅在采集到可靠位置时出现。

属性探针无法安全读取值时，文本可能先出现 `<unknown>`。如果同一 Realm、同一属性和同一源码位置紧接着收到 Rust 或原生绑定的真实结果，Loguru 文件和控制台会合并掉前一条探针；没有匹配结果的 `<unknown>` 仍会保留。JSONL 始终保存探针和真实结果两条原始记录，适合需要完整审计时使用。

### 匿名脚本的定位

`detailed` 从同一个栈帧读取执行位置。有文件名或 `//# sourceURL` 时优先显示它，否则用 V8 脚本 ID 显示 `VM编号:行:列`。例如：

```text
GET  | Navigator#3.language → "zh-CN" | VM42:1:11 ← outer.js:3:1
GET  | Navigator#3.language → "zh-CN" | VM43:1:38
```

箭头左侧是动态代码内部的位置，右侧是当前同步栈中最近的具名调用位置（最多检查含栈顶在内的 8 帧）。异步回调已脱离原栈时，不追溯创建者。编号只在对应 Isolate 内有意义，定位时同时看页面和 Realm。没有可用栈帧时省略位置。

JSONL 的 `script` 表示执行帧本身，匿名时为 `null`。`script_id`、`line`、`column`、`is_eval`、`function` 以 V8 实际可用信息为准。可选 `caller` 单独记录外层位置。`TraceConfig.scripts` 仍按栈中首个有效脚本名匹配，因此可用 `outer.js` 选中其同步调用的匿名代码；`TraceReader.events(script=...)` 则按输出记录的执行帧字段精确匹配。

## 选择采集内容

```python
from pyv8c import Browser, LogConfig, TraceConfig

with Browser(
    log=LogConfig(output="trace.log", console=True),
    trace=TraceConfig(
        mode="deep",
        interfaces=["Document", "Navigator", "DOMRect"],
        events=["get", "method", "has", "descriptor"],
        scripts=["*/app*.js*", "startup.js"],
        routes=["environment", "unimplemented", "property"],
        record_calls=True,
    ),
) as browser:
    page = browser.new_page()
    page.evaluate("navigator.language", filename="startup.js")
```

| 参数 | 行为 |
|---|---|
| `style` | `standard`（默认）、`compact`、`detailed`，控制 Trace 文本展示。 |
| `mode` | `bindings` 记录统一绑定调用；`deep` 另记录选中 IDL 实例的属性探针。 |
| `enabled` | 是否立即采集。可预先传入 `TraceConfig(enabled=False)`，再调用 `page.set_trace(True)`；异步调用用 `await page.set_trace(True)`。 |
| `scripts` | 按当前调用栈脚本名/sourceURL 匹配；星号和问号是通配符。 |
| `interfaces` | 按声明接口匹配绑定；深度探针按实例接口匹配。 |
| `default_filter` | 默认 `True`，过滤常用全局名称的读取；`False` 恢复完整选择范围。 |
| `exclude_interfaces` | 精确排除接口，如 `"Screen"`。 |
| `exclude_members` | 排除指定成员的所有操作，如 `("Window.parse*", "Navigator.lang?age")`。 |
| `keep_members` | 仅豁免内置降噪，如 `"Window.Array"`，不能覆盖显式排除或其他选择条件。 |
| `events` | `get`、`set`、`method`、`construct`；深度模式另支持 `has`、`descriptor`、`define`、`delete`。 |
| `routes` | 按环境值、Rust 路由、覆盖、占位、异常或 `property` 探针过滤。覆盖分为 `fixed_override`、`python_override` 和 `javascript_override`。 |
| `max_string_length` | 单个字符串预览的 UTF-16 码元数，范围 1–65536，默认 4096。敏感成员的值和参数会隐藏。 |
| `record_calls` | 同时发布具有相同 `call_id` 的 `phase=enter` 和 `phase=complete` 事件。可配对嵌套调用并确认最后一个未完成调用；会增加事件数量和采集开销。 |

### 默认降噪与自定义排除

开启 Trace 后默认对全局对象的 `GET`、`HAS` 和 `DESC` 降噪。包括 `window`、`globalThis`、`parseInt`、`Array`、常见构造器和类型化数组。完整清单见 [defaults.rs](../src/rust/bindings/src/trace/defaults.rs)。不隐藏其他对象的同名属性，保留 `eval`、`Function`、`Intl`、`WebAssembly`、`console`、`self`、`top`、`parent` 及页面自定义名称。匹配依据是名称而非值的身份：即使页面替换了 `window.Array`，之后的读取也会被过滤。要追踪这类改写，请用 `keep_members`。

```python
from pyv8c import Browser, TraceConfig

with Browser(trace=TraceConfig(
    mode="deep",
    style="detailed",
    exclude_interfaces="Screen",
    exclude_members=("Window.temp*", "Navigator.lang?age"),
    keep_members="Window.Array",
)) as browser:
    page = browser.new_page()
    page.evaluate("window.parseInt('42'); window.Array; navigator.userAgent", filename="app.js")
    # 单独查看另一页面的完整深度记录
    full = browser.new_page(trace=TraceConfig(mode="deep", default_filter=False))
    full.evaluate("window.parseInt('42')", filename="raw.js")
```

- 包含条件 `interfaces`、`events`、`routes` 和 `scripts` 必须同时满足，各组内任选其一。排除条件任一命中就不记录。`keep_members` 只影响默认名单。关闭默认过滤不取消显式规则，也不会自动开启深度探针。
- 两类成员规则都接受单个字符串或字符串序列，按第一个点拆成 `接口.成员`，两部分均区分大小写、完整匹配。`*` 可匹配零到多个字符，`?` 匹配一个字符，例如 `*.Array`。动态键按完整名称匹配，日志仅展示前 4096 个 UTF-16 码元。过滤不代替脱敏。
- 默认降噪保留写入、定义、删除、方法调用、构造、未实现绑定及绑定抛出的异常。被静音的读取不发 `enter`，若绑定抛错只发异常结果。属性探针本身不能观察后续 JS getter 内部异常。
- Rust 为每个记录器预编译绑定和探针选择表。动态属性在取栈、取值摘要及写日志前匹配，不改变脚本的执行结果。iframe 使用页面规则；独立 Worker 在提交创建请求时继承有效配置，单独编号。`page.set_trace()` 不会远程切换已经提交的 Worker。

深度模式安装 V8 属性拦截器，`Reflect.preventExtensions`、`Object.seal()` 和 `Object.freeze()` 可能因 V8 拦截器限制而失败。需要这种属性操作时使用普通 `bindings` 模式。

## 离线读取

机器分析使用 JSONL。`TraceReader` 逐行读取普通 JSON 日志，筛选 `name="web_api.trace"` 的记录并返回 `fields`，无需将整份文件载入内存。无法解析的记录会报告对应行号。

```python
from pyv8c import TraceReader

reader = TraceReader("trace.jsonl")
for event in reader.events(interface="Navigator"):
    print(event["phase"], event["member"], event["value"], event["script"])

report = reader.report()
print(report.total, report.unimplemented, report.exceptions, report.probes)
```

Loguru 文本用于终端人工查看。需要字段级分析时使用 JSONL。事件保留 page、realm、文档代次、页内序号、脚本、调用深度、receiver 身份、参数摘要、返回值或异常、路由和截断标记。`phase=enter` 没有与之匹配的完成事件，表示 owner 没有观察到正常退出；它本身不是崩溃原因。

普通模式只覆盖经过统一 IDL 绑定入口的成员。V8 内建函数内部操作和独立迭代器 `next()` 不一定生成事件。Trace 不调用用户 getter、`toString()` 或枚举任意对象来构造摘要。

## 交付与失败

Trace 与应用日志共享进程内有界队列。队列满时发布最多等待 30 秒，可能影响页面执行。发布失败可通过日志状态、刷新或关闭发现。`record_calls=True` 可以帮助定位未完成的调用，但不能保证宿主异常退出时仍能收到最后一条记录。

文件同步、控制台副本与错误处理统一见[日志交付保证](LOGGING.md#控制台与文件的保证)。

Trace 写进标准错误或日志文件时仍可能暴露脚本 URL 和非敏感返回值；筛选接口和脚本，妥善保护输出文件。Trace 默认关闭，未启用时不增加采集。
