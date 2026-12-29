# Python 宿主接口回移计划

目标是让 Python 使用者能完成 **加载页面 → 等待就绪 → 读取数据 → 发送请求或操作页面 → 复用会话**。H1–H3 优先开发，H4–H5 分别在输入和存储能力就绪后实施。下文列的是拟补齐的接口，现有用法见[使用文档](../docs/USAGE.md)，页面内 JavaScript 能力另见 [Web API 计划](WEB-API-PRIORITY.md)。

选取依据：静态检查 `legacy/examples` 的 35 个 Python 文件，按文件去重。20 个直接调用 `page.evaluate`，16 个调用 `page.goto`（13 个指定 `domcontentloaded`），14 个访问 `page.net`，8 个调用 `page.set_content`（7 个传入 URL），6 个访问 `page.mouse`，各有 5 个使用 `page.wait_for` 和 `profile.cookies`。这些数字用于判断旧示例的迁移成本，不代表线上使用率。

## 第一阶段：优先开发

### H1 · 导航、页面状态与关闭

| 计划接口 | 调用契约 |
| --- | --- |
| `page.goto(url, timeout=30, *, wait_until="load") -> str` | 保留现有参数顺序和最终 URL 返回值。支持 `commit`、`domcontentloaded`、`load`；默认仍等待顶层 load 回调结束。提前返回后继续加载。 |
| `page.wait_for_load_state(state="load", timeout=30)` | 等当前文档达到指定阶段，已达到则立即返回。等待超时不取消加载，替换文档或关闭使旧等待失败。 |
| `page.url`、`page.origin` | 只读，反映当前已提交文档的地址和有效来源。与某次 `goto` 的返回值分开，不根据 URL 字符串猜测来源。 |
| `with profile.new_page() as page`、`browser.closed`、`profile.closed`、`page.closed` | 补齐同步 Page 上下文管理；异步已有 `async with`。只读关闭状态复用原生命周期，清理完成才为真。 |

**验收**：本地重定向后用慢资源分隔加载阶段；提前返回后可求值、可继续等待。替换文档不能让旧等待成功。退出单页作用域不影响同 Profile 的其他页面。

### H2 · 内容注入、条件等待与结构化取值

| 计划接口 | 调用契约 |
| --- | --- |
| `page.set_content(html, *, url="about:blank", timeout=30, wait_until="load")` | 不请求主文档，指定地址用于相对资源解析。复用 H1 的文档提交、脚本执行和阶段通知。 |
| `page.wait_for(expression, timeout=30)` | 在页面所属 Realm 判断只读表达式的 JS 真值。表达式报错立即传播；等待期间定时器和微任务可继续运行。 |
| `page.wait_for_selector(selector, *, timeout=30)` | 等当前文档出现匹配项，成功返回 `None`；非法选择器直接报错。先支持当前文档普通 DOM，不返回活节点。 |
| `page.evaluate_json(source, timeout=30, *, filename=None)` | 补回旧版直接读取 Python 数据的便利性，现有 `evaluate() -> str` 保持不变。求值一次，按 JSON 语义返回数据；顶层 `undefined` 或循环引用报错，`null` 返回 `None`。 |

**验收**：注入带相对路径脚本的 HTML，定时插入元素并设置就绪标志。验证 `false` 不会被字符串真值误判，结构化结果区分数字、字符串、布尔值与空值；超时后可继续求值。

### H3 · 请求与 Profile 会话

| 计划接口 | 调用契约 |
| --- | --- |
| `page.request(url, *, method=..., params=..., json=..., body=...)` | 扩展现有宿主请求，补查询参数和 JSON 正文。`json` 与 `body` 互斥；显式请求头优先。同步 `submit_request` 共用同一套选项。 |
| `response.ok`、`response.text`、`response.json()` | 在现有 [Response](../src/pyv8c/network.py) 上补常用读取方式；保留原始 bytes 和重复响应头。JSON 解析失败明确报错。 |
| `profile.cookies` | 首批提供按 URL 查询适用条目、按范围清理。复用 Profile 的 Rust Cookie 存储，保持页面脚本与宿主的可见性边界。 |
| `page.fetch(url, ...)` | 承接旧 `page.net.fetch`：调用当前页面的 JS Fetch，等待并返回普通响应快照，遵守页面来源与 CORS。与 `page.request` 分开；先完成前三项，再接这条路径。 |

**验收**：同一回环服务验证参数编码、二进制、重复头、错误正文和取消；确认同 Profile 共享、不同 Profile 隔离。用页面自定义 Fetch 包装验证只有 `page.fetch` 经过页面代码。

## 第二阶段：按依赖实施

| 批次 | 保留接口 | 开工条件与验收 |
| --- | --- | --- |
| **H4 页面交互** | `page.click(selector)`、`page.hover(selector)`；`page.mouse.move/down/up/click` | 先具备可靠的布局命中测试和指针事件。选择器和坐标操作共用输入状态；元素失效、导航或关闭中断手势，不能把后续点击发给新文档。 |
| **H5 会话持久化** | `browser.new_profile(user_data_dir=..., persist_session_cookies=False)`、`profile.flush()` | 先明确 Profile 存储所有权、目录锁和提交时机。默认仍用内存；重开目录恢复约定的 Cookie 和 localStorage，验证写入失败、重试和并发占用。 |

H4 和 H5 互不依赖。先交付 H1–H3，不让完整输入模型或磁盘存储阻塞常用接口上线。

## 实现约束

- 同步和异步入口使用相同方法名；异步执行操作用 `await`，只读属性不阻塞事件循环。Rust 管理状态、文档代次和取消，每次操作共用提交时的截止时间。跨线程只传数据、ID 和票据。
- 固定延迟使用 Python 标准库，宿主 HTTP 统一走 `page.request`。不重建整套 `page.net` 快捷方法，不公开活 V8/DOM 对象，不恢复旧线程参数或兼容别名。
- 每批以同一本地场景核验 CPython 3.11 和 3.15 的同步、异步用法，更新类型声明和文档。涉及页面行为时再与对应版本 Chrome 对照。
