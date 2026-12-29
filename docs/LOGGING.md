# 运行日志与控制台输出

在 `Browser` 构造时传入 `log=LogConfig(...)`。同一个 Browser 下的 Profile、Page 和 Worker 共用一个 Rust writer thread。省略 `log` 时不启动 writer thread，部分原有诊断仍可能出现在标准错误流。

| 场景 | 配置 |
|---|---|
| 仅控制台 | `LogConfig(console=True)` |
| 仅文件 | `LogConfig(output=path)` |
| 控制台和文件 | `LogConfig(output=path, console=True)` |
| 彩色控制台和 JSONL 文件 | `LogConfig(output=path, format="jsonl", console=True)` |

文本日志按时间、级别、线程、操作 tag、来源和消息排列，各列用 ` | ` 分隔。

```text
2026-12-25 12:19:46.988 | DEBUG    | Thread-3 | page | pyv8c.page:close:120 | 页面已关闭
```

`output` 支持绝对路径和相对路径。相对路径会在创建配置时按当前工作目录解析并固定，之后切换工作目录不会改变日志位置。`console` 默认为 `False`，构造 `LogConfig` 时至少选一个目标。文件默认为 Loguru 风格的 UTF-8 纯文本；不会创建配套索引文件。JSONL 文件每行是一条独立 JSON 日志记录。`format` 只控制文件，文件名后缀不会切换格式。为不同 Browser 使用不同文件；同一 Browser 的应用日志和 Trace 共用此输出配置。Web API Trace 的文本列和表达式由 [TraceConfig.style](TRACE.md#文本风格) 控制，不影响应用日志。

JSONL 的 name、message、level、thread、module、function、line、ts_us 和 fields 直接位于记录顶层。run、producer、local 也保留用于关联发布来源和顺序。thread 是发布这条记录的线程标签，name 保留完整事件名；文本日志的操作 tag 取 name 的第一级类别，例如 page.closed 显示为 page。

## 同步调用

```python
from pyv8c import Browser, LogConfig

with Browser(log=LogConfig(console=True, output="pyv8c.log", level="DEBUG")) as browser:
    page = browser.new_page()
    language = page.evaluate("navigator.language")
    logs = browser.logs
    logs.info("浏览器语言为 {}", language)

print("未确认显示的控制台记录数", logs.stats().console_dropped)
```

`LogConfig.level` 默认为 `INFO`，只过滤框架自动记录的事件。应用显式写入的日志始终尝试发布。单条记录连同元数据上限为 64 KiB。此功能与 [Web API 运行跟踪](TRACE.md) 分开，不会自动接管 Python logging、Loguru 或 JavaScript 的 `console.log()`。

## 异步调用

```python
import asyncio
from pyv8c import LogBackpressureError, LogConfig
from pyv8c.async_api import Browser

async def main():
    async with Browser(log=LogConfig(output="logs/run.jsonl", format="jsonl", console=True)) as browser:
        logs = browser.logs
        try:
            logs.info("app.started", message="开始加载首页")
        except LogBackpressureError:
            await logs.write("app.started", message="开始加载首页")
        page_log = logs.bind(page_id=1)
        page_log.success("加载完成，用时 {ms:.1f} ms", ms=12.35)

asyncio.run(main())
```

## 按 Loguru 的习惯写日志

同步和异步共用 `trace()`、`debug()`、`info()`、`success()`、`warning()`、`error()`、`critical()`。动态选择级别时用 `logs.log("INFO", "加载 {}", url)`。这些方法直接返回 `LogReceipt`，两种模式都不用 `await`。`bind()` 返回带字段的日志对象，共用原 writer thread。

- `logs.info("加载 {url}", url=url)` 支持位置参数和命名参数，采用 Python `str.format` 语法。没有格式化参数时原样记录消息。普通消息在 JSONL 中使用事件名 `app.log`。
- `logs.bind(page_id=1).info("页面就绪")` 会将 `page_id` 写入结构化字段，不会修改原日志对象。格式化参数只用于生成文本，需要单独检索的字段请用 `bind()` 绑定 JSON 值。
- 在 `except` 中调用 `logs.exception("加载失败")` 会以 `ERROR` 级别记录消息和当前异常堆栈。
- 需要固定事件名时，可以写 `logs.info("app.started", message="开始加载", fields={"page": 1})`。首个参数为不带格式占位符的事件名。

## 发布和等待

| 操作 | 同步 Browser | 异步 Browser |
|---|---|---|
| 立即尝试发布 | `logs.info("就绪")` | `logs.info("就绪")` |
| 允许等待写入空间 | `logs.write("app.ready", message="就绪", timeout=5)` | `await logs.write("app.ready", message="就绪", timeout=5)` |
| 确认此前日志已同步 | `logs.flush()` | `await logs.flush()` |
| 查看进度 | `logs.stats()` | `await logs.stats()` |

建议使用 `async with Browser(...)`，进入上下文时日志线程已启动。直接构造异步 Browser 后立刻调用 `info()`，若日志线程尚未就绪会抛出 `RuntimeError`。此时可用 `await logs.write(...)` 等待启动及发布。退出 Browser 上下文会自动排空并关闭，无需逐条 `flush()`。

每个启用日志的 Browser 使用一个进程内 Rust 队列，最多容纳 4096 条记录或刷新命令。写线程每批最多取 64 条连续记录，遇到刷新命令时先完成前一批。普通级别方法在调用线程格式化和校验，入队时短暂持锁，文件和终端 I/O 在锁外执行。它们也不会主动让出事件循环。大批量循环应定期让出执行权，避免耗时的自定义格式化。

队列已满时，普通级别方法立即抛出 `LogBackpressureError`。这条记录尚未发布，`published` 为 `False`，可像上例一样用 `write()` 重试。异步 `write()` 在专用线程池等待。多线程持续写入或需要等待并发发布时可直接用 `write()`。其他 `LogError` 要检查 `stage` 和 `published`，已发布的记录不要重复写。取消异步等待不会撤销已经开始的写入。

## 控制台与文件的保证

- 控制台使用进程的 `stderr`，保留 `stdout` 给程序输出。默认在支持颜色的终端显示绿色时间、青色来源和按级别着色的消息。重定向时默认纯文本。非空 `NO_COLOR` 关闭颜色，重定向时非空且非 `0` 的 `FORCE_COLOR` 可强制启用颜色。`NO_COLOR` 优先。无需安装 Loguru。
- 收到 `LogReceipt` 时，记录已经发布到 Rust 进程内有界队列。同一 Browser 中，回执的 `publish_sequence` 从 1 开始，与 JSONL 的 `local` 及文件顺序一致。未入队的记录不占序号。`flush(timeout=...)` 的排队和等待确认共用一份预算，成功时返回刷新命令之前最后一条记录的序号。超时不撤销已入队的命令。
- **仅控制台**不会创建日志文件或索引。`flush()` 等待标准错误流完成写入，`written` 记录写入进度，`durable` 始终为 0。管道断开或写入长时间阻塞会通过 `LogError` 报告。
- **配置文件后**，`written`、`durable`、`flush()` 都以文件为准。日志不逐条同步。显式 `flush()` 和正常关闭会同步文件。正常 flush 或 Browser 关闭会排空并同步已发布记录。Python 宿主异常退出、磁盘故障或系统断电不在此保证内。文件是普通追加输出，不执行校验和检查或崩溃后尾部修复。
- **同时输出时**，独立线程负责控制台显示。终端堵塞、队列满或管道断开时，文件仍照常写入，部分控制台副本可能跳过。关闭时先完成文件同步，再给控制台最多 200 ms 收尾。`console_dropped` 在运行中记录跳过的副本，关闭后包含所有未确认写完的批次。需要完整记录时请以文件为准。


## 关闭与失败

正常关闭先停止接受新记录，唤醒等待入队的调用，再排空已接受的记录并同步文件。并发关闭共享同一结果。文件写入、文件同步或仅控制台模式的输出失败会使写线程停止。`stats().state` 变为 `failed`，`last_error` 保留原因，`flush()` 和关闭调用会报告失败。自动日志发布失败也会通过统计和刷新报告。子页面已关闭且日志线程已退出时，即使日志同步失败，`browser.closed` 也为 `True`。显式再次关闭会报告同一失败，解释器退出时不再重复关闭该 Browser。子页面本身关闭失败时仍可重试。日志模块不接管宿主的 Ctrl+C 或 SIGINT。

## 框架 DEBUG / TRACE

应用日志与框架诊断共用一个 Browser 日志线程。使用现有配置选择粒度，无需安装 Loguru 或启用 Web API Trace。

    from pyv8c import Browser, LogConfig

    with Browser(log=LogConfig(output="logs/runtime.log", console=True, level="DEBUG")) as browser:
        page = browser.new_page()
        page.goto("https://example.com/")

排查复杂事件、定时器或任务顺序时，将 `level` 改为 `"TRACE"`。仅写文件可以减少终端开销。使用 `format="jsonl"` 时，可按 `name` 和 `fields` 筛选事件。

| 级别 | 范围 | 代表事件 |
| --- | --- | --- |
| DEBUG | 请求开始、重定向和正文完成 | network.request.started/redirect/finished |
| DEBUG | 操作失败时的取消、关闭与超时状态 | network.operation.failed |
| DEBUG | 显式 interceptor/loader 的失败、取消和迟到结果 | network.hook.failed、network.hook.cancelled_before_start、network.hook.late_result_discarded |
| DEBUG | Cookie 插入、替换、删除及过期清理/容量淘汰结果 | cookie.store.result；包含 name、value、action、expired 和 evicted |
| DEBUG | 导航发起、文档提交、解析、DOMContentLoaded、load、取消 | navigation.*、document.parsed/dom_content_loaded/load.* |
| DEBUG | 脚本准备和执行开始 | script.prepared、script.execution.started |
| DEBUG | iframe 创建请求、导航、文档挂载、移除和 Realm 退役 | iframe.*、document.mounted 的 iframe 字段、realm.retiring |
| DEBUG | Worker 创建、入口加载、终止和失败 | worker.*（owner 启动/退出属于 TRACE） |
| DEBUG | 普通事件派发结果，包括被中断和是否取消默认动作 | event.dispatch.finished |
| DEBUG | 资源提交、交付、旧代次/关闭后的结果丢弃 | resource.*、navigation.result.discarded |
| DEBUG | Browser/Profile/Page 关闭及关闭未完成 | browser.closing、browser.close.incomplete、browser.resources.closed、profile.*、page.* |
| TRACE | 监听器新增、移除、调用顺序与 once 引用释放 | event.listener.* |
| TRACE | 每次事件派发开始 | event.dispatch.started；与 DEBUG 的结束结果合并分析 |
| TRACE | progress、mousemove、pointermove、touchmove、wheel、scroll 逐次派发 | event.dispatch.* |
| TRACE | 微任务排队、定时器创建/取消、任务选择 | microtask.enqueued、timer.scheduled、timer.cancelled、task.selected |
| TRACE | MutationObserver 登记、断开、通知批次、投递 | mutation_observer.*；只记录数量与身份，不打印记录内容 |
| TRACE | 消息发布和投递 | message.published/delivery；记录字节数、端口数、身份与可投递状态 |
| TRACE | Cookie 选择计数、拒绝原因、网络策略摘要 | cookie.selected/rejected、network.policy.prepared |
| TRACE | owner 的宿主操作提交 | runtime.operation.submitted |
| TRACE | 响应头、CORS 预检头和正常 hook 生命周期 | network.response.headers、network.preflight.headers、network.hook.started/finished |

INFO 是默认级别，不输出本次新增的 DEBUG/TRACE。应用显式写入仍遵守已有契约。LogConfig(level="TRACE") 不会自动打开 Browser(trace=True) 的 Web API 属性跟踪；显式启用的 Web API Trace 继续使用它自己的过滤规则。

### 关联和解释

- 排查页面关闭时的网络请求，先用 `request_id` 关联 `network.operation.failed` 与 `network.hook.late_result_discarded`。加载器已经运行且稍后才返回时，才会看到迟到记录。再用导航的 `operation_id` 检查 `network.operation.failed` 的 `cancelled`、`closed` 和 `timed_out`。三个字段记录检查时的状态，可以同时为真。
- run 关联一个 Browser 的日志流。request_id 标识进程内一次逻辑 HTTP 请求，hop 标识重定向跳数。资源和导航沿用 ticket、generation、operation_id；operation_id 在所属 owner 内有效，不是全局请求编号。
- session 关联 Rust bindings 会话，realm 区分文档、Window 和 Worker；NodeId 调试表示同时包含 slot 和 generation。日志顶层的 thread 是产生记录的线程标签，异步资源字段 owner_thread 仍指向提交它的 owner。完整事件名位于 name 顶层字段，文本 tag 取其第一级类别。
- python_object 仅是当前 Python 对象生存期间的诊断标识，不是公开句柄，也不能跨进程或跨运行比较。
- 网络 Future 在每次 poll 时恢复原 Browser subscriber 和请求上下文；loader 线程显式恢复同一上下文。不会将某个 Browser 的 subscriber 设成进程默认。
- 多线程发布顺序不是页面的完整因果全序。operation.submitted 在入队后发布，owner 可能已经开始处理；不要仅用两条日志的墙钟差值当作精确排队时间。
- document.ready_state 属于 TRACE 细节；document.load.finished 才表示该文档加载完成流程正常结束。微任务记录表示排队/任务边界，不冒充 V8 每个 Promise job 的调用跟踪。

### 数据与性能边界

新增日志不读取 JS getter、不序列化消息体或 DOM 树。`cookie.store.result` 按显式配置记录 Cookie 的 name 和 value。Cookie 值、Authorization、请求/响应正文和脚本源码可能包含敏感信息，日志文件应按密钥材料保护。URL 字段移除用户名、密码、查询值和 fragment；非 HTTP(S) URL 仅保留 scheme，避免展开 data/blob 源。path、Cookie name/domain/path、事件类型等元数据仍可能包含业务信息。应用显式日志、用户异常文本和单独启用的 Web API Trace 使用各自的内容规则。

自动记录的 message 和顶层字符串字段超过 2048 UTF-8 字节时截断，并添加 fields.truncated=true；URL 也有长度上限。显式应用日志继续使用原有严格的 64 KiB 记录校验，不在这里静默截断。

未配置日志或未达到相应级别时，不格式化 URL、事件类型和诊断 JSON；样式计时仅在 TRACE 开启时读取时钟。Rust 在解开 Cookie/owner 状态锁后发布，C++ 不新增浏览器日志决策。跨 DLL 复用已有普通数据日志回调，不把 V8 对象传给 writer。

Rust 后台线程 负责文件 I/O，生产者将记录提交到进程内有界队列。自动诊断沿用最多 30 秒的发布预算，持续高负载使队列满时可能等待；失败留在 stats.last_error，并由 flush/close 报告。TRACE 面向短期定位问题，不适合作为吞吐测试的默认设置。正常关闭时已发布记录会排空并同步；宿主进程突然崩溃时，尚未写入文件的队列记录可能丢失。
