# Web API Trace

Trace 记录 IDL 绑定调用和可选的深度属性探针。Trace 仅负责选择与采集；Browser 日志系统负责传输、文件、终端和关闭。记录自动交给 Browser 日志系统，不需要轮询或手动读取批次。

## 使用

最简用法输出到彩色控制台：

```python
from pyv8c import Browser

with Browser(trace=True) as browser:
    page = browser.new_page()
    page.evaluate("navigator.language", filename="startup.js")
```

需要在宿主异常退出后从文件恢复时，指定日志文件：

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

Trace 与应用日志共用同一个 Browser writer。`browser.logs.flush()` 是文件同步屏障，包含屏障开始前已交接的应用日志和 Trace。普通日志等级设置不筛除显式开启的 Trace。没有配置 Trace 时不启用 Trace；`Browser(trace=True)` 未指定日志时会打开控制台。正常关闭时，显式配置 `LogConfig(output=...)` 的日志会由 Rust writer 同步到文件；宿主进程异常退出时不保证尚未写入文件的队列记录。

`TraceConfig` 只选择采集内容：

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
| `mode` | `bindings` 记录统一绑定调用；`deep` 另记录选中 IDL 实例的属性探针。 |
| `enabled` | 配置完成后是否立即采集。页面级开关可调用 `page.set_trace(bool)`。 |
| `scripts` | 按当前调用栈脚本名/sourceURL 匹配；星号和问号是通配符。 |
| `interfaces` | 按声明接口匹配绑定；深度探针按实例接口匹配。 |
| `events` | `get`、`set`、`method`、`construct`；深度模式另支持 `has`、`descriptor`、`define`、`delete`。 |
| `routes` | 按环境值、Rust 路由、覆盖、占位、异常或 `property` 探针过滤。 |
| `max_string_length` | 每个字符串预览的 UTF-16 码元上限，默认 4096。敏感成员的值和参数按既有策略隐藏。 |
| `record_calls` | 同时发布具有相同 `call_id` 的 `phase=enter` 和 `phase=complete` 事件。可配对嵌套调用并确认最后一个未完成调用；会增加事件数量和采集开销。 |

过滤组之间取交集，组内匹配任一项即可。`TraceConfig` 没有文件、内存容量和 callback 选项，输出目标统一由 `LogConfig` 管理。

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

每个完整事件在 owner 上过滤、脱敏并编码后交给 Rust 进程内有界队列；后台 writer thread 处理显示和文件写入。文件批量写入并同步，已发布记录不依赖 Python `finally`。`browser.logs.flush()` 等待此前发布记录的持久化屏障；正常 Browser 关闭也会排空并同步。

内存有界，writer 处理落后时 Trace 发布可能等待空间，期限为 30 秒。等待不是静默丢弃：writer thread 停止、日志关闭或发布超过单事件大小限制时，会将日志状态标为 failed，后续 `stats()`、`flush()` 或 Browser 关闭报告错误。有限内存无法同时保证无限生产、永不等待和零丢失。

保证范围是正常 `flush()` 或 Browser 关闭完成前已发布的记录。尚未完整发布的当前事件、宿主进程异常退出、磁盘故障和断电不在该保证内。

Trace 写进标准错误或日志文件时仍可能暴露脚本 URL 和非敏感返回值；筛选接口和脚本，妥善保护输出文件。Trace 默认关闭，未启用时不增加采集。
