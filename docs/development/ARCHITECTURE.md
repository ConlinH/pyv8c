# 当前架构

> **开发红线**：[AGENTS.md](../../AGENTS.md) · [不能越过的边界](#不能越过的边界)。已有转换、结果和引擎能力足够时，普通 Web API 只改 Rust。

pyv8c 是 Rust 主导的浏览器运行时。Python 提供公开 API、IDL/Environment 选择和明确登记的扩展点；C++ 为 V8 提供引擎适配、模板安装、JS 值转换和回调执行。普通 Web API 的默认调用路径不经过 Python，也不为每个方法增加 C++ 分支或公开 ABI opcode。

## 总体数据流

```mermaid
flowchart LR
    User[用户代码] --> PyAPI[Python sync_api / async_api]
    PyAPI --> PyO3[PyO3 扩展]
    PyO3 --> Client[Rust host-client]
    Client --> SDK[Rust SDK / Browser Profile Page]
    SDK --> Core[Rust core：导航、文档、请求、Cookie、取消与生命周期]
    SDK --> Owner[Rust 页面 owner 与任务调度]
    Owner --> Engine[C++ V8 Engine：Platform、Isolate、Context]

    IDL[版本化 IDL 包：definitions + exposure] --> Linker[Rust IDL Loader / Bindings Linker]
    Caps[Rust Web 能力表] --> Linker
    Linker --> Plan[只读 Binding Plan]
    Plan --> Installer[C++ 通用 V8 安装器]
    Installer --> Engine

    JS[JavaScript] --> V8[V8 调用]
    V8 --> Bridge[C++ 通用桥：接收者与 Web IDL 转换]
    Bridge --> Web[Rust bindings / web]
    Web -->|请求票据和数据| Owner
    Owner -->|按 Profile 提交| Core
    Owner -->|按代次交付| Web
    Web --> Bridge
    Bridge --> JS

    Core -->|普通请求与文档数据| Owner
    Engine -->|脚本、事件等 V8 动作| V8
    Hook[显式 Python override / loader / interceptor] -.仅显式注册.-> PyAPI
```

普通脚本成员的数据路径是 V8 → C++ 通用桥 → Rust capability → C++ V8 值 → JavaScript。导航请求、Cookie、文档状态和取消决策由 Rust 管理；V8 只能在所属 owner 上访问。网络线程和 Rust 服务只传普通数据、稳定 ID、操作票据和取消信号，不携带活的 JS 或 Python 对象。资源元数据通过类型化内部视图交接；响应正文可转移不可变缓冲区租约，由原分配模块释放，避免入引擎时再复制整块数据。可写 JS 缓冲区仍有独立快照。

宿主[操作票据](../../src/rust/host-client/src/operation.rs)只发布一次结果。异步提交的各等待者拥有独立的等待期限，在锁外借用同一份不可变响应；私有同步调用通过单消费者完成通道移动交付字符串，省去订阅表和结果 clone。两者共用同一 owner 队列、操作身份、取消、超时和关闭路径。[PyO3](../../src/rust/pyv8c/src/operation.rs)直接构造 Python 值，SDK 直接编码为调用方持有的回复；两条路径都不向外传递 Rust 借用。

## 脚本执行与结果

宿主 evaluate 的已编译脚本由 C++ 引擎适配层按 Realm 保存，Rust 继续负责操作调度、绝对期限和生命周期。缓存键为精确源码与 filename；当前只编译普通 classic script，无其他可变编译选项。缓存最多 64 项、256 KiB 源码与文件名，单项超过 64 KiB 不保留。命中后把 UnboundScript 重新绑定到当前 Context，重新建立顶层函数并执行声明、副作用和微任务检查点。缓存不保存执行结果、运行时异常或跨 Realm 活句柄；退役 Realm 前释放全部 persistent。未来增加行列偏移或编译模式时，必须同步扩展缓存键或绕过缓存。

V8 将结果按替换孤立代理的规则直接写入 C++ UTF-8 字符串，嵌入 NUL 使用长度表示。Rust 在复制前验证 UTF-8，违反内部协议则报告失败，不能在 ABI 回调中抛出异常或静默修复字节。数学内核、V8 版本、Memory Saver 和微任务语义不因这条优化路径改变。

## 内部状态与资源边界

Python Browser/Profile 使用 OPEN、CLOSING、CLOSED 区分接受新工作与释放完成。关闭先固定子对象范围，再释放父对象锁等待子对象退出，避免与 Trace 建页形成锁序循环。失败保留未释放对象供下次重试；日志在页面全部关闭后退出。并发关闭串行完成，普通创建在 CLOSING 时拒绝。

[owner 执行循环](../../src/rust/host-client/src/owner/execution.rs)统一发布与撤销活动操作票据，中断和 reset 在同一状态锁下完成；执行 V8 和通知等待者时不持有该锁。[导航提交](../../src/rust/host-client/src/owner/navigation.rs)复用同一票据和绝对期限。Rust 内部的 OperationId 与文档代次、资源票据分开，公开接口和跨 DLL 布局保持整数协议。

绑定层按 [目录职责](../../src/rust/bindings/README.md) 组织：linker 编译计划，runtime 维护 owner 内的身份、可达关系与释放，document 推进加载，api 持有各领域的绑定行为，bridge 读写跨语言协议。对象 GC、Realm 退役、整个 Session 关闭分别进入 [生命周期协调](../../src/rust/bindings/src/runtime/lifecycle.rs)，不能以其中一个替代另两个。

[成员登记](../../src/rust/bindings/src/linker/registration.rs)一次生成引擎 Slot 及 Rust Call 元数据。Call 合并 action、target、静态接收者标记，消除几份按索引对齐的独立表；转换和领域实现仍由原模块提供，不为数值、JS 回调和类型化数据强加同一种执行模型。

[文档加载状态](../../src/rust/bindings/src/document/mod.rs)在 Parsing 状态内持有 parser，集中推进解析完成、defer 完成、load 派发与正常结束。取消清除待通知状态，已取消或已完成的文档不能再次报告本次加载成功。

[绑定诊断](../../src/rust/bindings/src/diagnostics.rs)在不改变 ABI 返回值的前提下报告输入、失效身份、结果契约和内部 panic。普通 JS receiver、异常和终止仍走原有浏览器语义。C++ 只集中解除 V8 Context 回调根与弱包装器句柄，Rust 继续拥有对象和退役决策。

## 页面任务与时间

- [Rust 定时器](../../src/rust/web/src/runtime/timers.rs)按文档维护截止时间、顺序、嵌套层级和取消状态。[页面 owner 执行循环](../../src/rust/host-client/src/owner/execution.rs)在原消息通道等待最近的截止时间。[Realm 时间线](../../src/rust/bindings/src/runtime/tasks.rs)先在同一页面树的就绪 Realm 间轮转，再选择到期定时器、二进制读取、资源交付、取消信号或文档加载任务。已就绪的工作无需等待。无任务时阻塞收信，宿主操作和关闭可立即唤醒。页面任务和宿主命令持续就绪时交替执行。
- [V8 适配器](../../src/cpp/bridge/tasks.cpp)只在当前 Context 保存回调、参数和 resolver。一次取出一个就绪任务，返回后排空同一 Agent 的微任务，再结束 Rust 的本次执行记录。主动清除、单次执行和 Realm 退役都会解除相应引用。正在运行的 JS 使用独立操作票据和共享 watchdog。只有 Rust 确认重复任务仍有效时，才重新保留回调。终止后不再重复执行该任务。
- [帧队列](../../src/rust/web/src/runtime/frames.rs)保存当前帧与下一帧的票据。[布局观察者](../../src/rust/web/src/runtime/layout_observers/)按 Realm 管理订阅、布局版本依赖、采样、节流和通知资格。[IDL 适配](../../src/rust/bindings/src/api/observers/)只负责参数与包装器身份，[帧游标](../../src/rust/bindings/src/runtime/frames.rs)按回调、尺寸和交集分阶段推进。轮到某个观察者才取仍有效的记录并分配 Entry；每次返回 C++ 前结束 Rust 借用。
- V8 的当前批回调表只由本次任务的 HandleScope 保活；Context 槽位接收下一帧登记。Rust 决定检查点和中断清理范围，C++ 在回调创建的 Context 中执行。终止时释放未包装记录和本批次句柄，不跨入新的 JS，也不丢弃下一帧。
- [时间基准](../../src/rust/web/src/runtime/timing.rs)使用单调时钟。导航请求在途时旧文档仍可运行，提交后新文档的 `performance.now()` 包含从发起导航到提交的时间。不同文档的 `performance` 对象和 timer ID 空间相互独立。

## 职责与代码位置

| 组件 | 负责的状态或工作 | 主要位置 |
| --- | --- | --- |
| Python 公共 API | Browser/Profile/Page、同步与异步接口、用户显式扩展 | src/pyv8c/ |
| PyO3 | Python 对象与 Rust host-client 的边界转换 | src/rust/pyv8c/ |
| Host client / SDK | 对象句柄、操作等待、公开 Host 生命周期和配置 | src/rust/host-client/、src/rust/sdk/ |
| Rust core | 请求策略、HTML 解析、文档快照、导航与资源传输取消 | src/rust/core/ |
| Rust IDL / bindings | IDL 校验与加载、能力链接、安装计划、文档推进、窗口关系和覆盖分类 | src/rust/idl/、src/rust/bindings/ |
| Rust Web | 活动 DOM、选择器、集合、类型化值与 Web API 行为；不依赖 V8/Python | src/rust/web/ |
| C++ Engine / bridge | V8 初始化、Realm、模板安装、JS 类型转换、原生包装器和回调交接 | src/cpp/embedder/、src/cpp/runtime/、src/cpp/bridge/ |
| ABI | 跨 DLL 的明确布局和借用/释放契约 | src/abi/ |
| 离线工具 | IDL 定义包、环境采集与覆盖分析 | tools/idl/、tools/environment/ |
| 浏览器对照 | 本机 Chrome 与已安装 wheel 的原型和页面行为 | [tests/chrome/](../../tests/chrome/README.md) |

正式构建入口是根目录 Cargo.toml、CMakeLists.txt 和 pyproject.toml。正式源码位于 src/。legacy/ 仅供行为参考，不参与构建或运行。IDL 版本资产位于 idls/，普通环境配置位于 envs/。

## IDL 到 V8 的绑定链

1. idls/<版本>.zip 保存 manifest.json、definitions.json 和 exposure.json。它定义可见接口、继承、成员顺序/描述符、Web IDL 签名与 Realm 暴露范围。
2. Rust IDL loader 校验包；bindings linker 将目标 Realm 的定义与可信 Rust capability 表链接成只读计划。调用槽属于该计划，不是公开 Host ABI。
3. C++ 通用安装器按计划创建 V8 的函数/属性/原型；普通成员的 route、签名和实现来自 Rust。
4. 未实现成员保留 IDL 反射形状。[占位策略](IDL.md#未实现成员)只作用于未实现路由：Rust 校验接收者、维护身份、计数和提醒，V8 返回空值、空实例或兑现为空值的 Promise。真实实现及用户覆盖的错误按原路径传播。

Browser 选择并固定 IDL 包；BrowserEnvironment 是可共享默认值，Profile 仅对受支持字段作隔离覆盖。IDL exposure 与设备、语言、屏幕等普通环境设置保持分离。

## 动态 DOM 的所有权

1. [core](../../src/rust/core/src/document.rs) 解析初始 HTML 并提交快照。[Tree](../../src/rust/web/src/dom/tree/arena.rs) 挂载后持有节点和文档状态。树序来自父子边，节点身份是会话内的槽位和代次。移动或收养不改变身份。
2. [树变更](../../src/rust/web/src/dom/tree/mutation.rs)、[选择器](../../src/rust/web/src/dom/tree/selector.rs)和[集合](../../src/rust/web/src/dom/tree/collection.rs)共享这份状态。查询时直接借用树，不重新解析 HTML。静态列表保存身份，实时列表按需读取或刷新。
3. [bindings](../../src/rust/bindings/src/runtime/graph.rs) 将已暴露节点和集合的可达关系交给 [V8](../../src/cpp/bridge/links.cpp)。连接树由文档保活；脱离子树可由任一仍可达的子孙或集合保活。弱句柄回收后释放对应关系，未暴露且无引用的根在一次变更结束时回收。跨 Realm 复用已有包装器，不在不同 Isolate 之间共享对象。
4. `document.all` 复用实时集合和 `SameObject` 保活边。Rust 链接器根据可信接口和 IDL 的实例标记指定可调用槽与不可检测标记。V8 适配层在实例模板上设置调用处理器和 `MarkAsUndetectable()`，不额外持有对象。参数计划中的 `ArrayIndexOrText` 先尝试 V8 数组索引转换，未取得索引时再转字符串。转换可能重入 JS，须在借用 Rust 树之前完成。

## 跨源属性访问

原有跨域拦截器仅接收字符串读取，无法表达 V8 的 Symbol、属性描述符、操作类型和访问器身份。Rust 将 IDL 访问检查标志与可信能力取交集，给出可见键、读写槽和拒绝结果。子窗口索引、名称、来源和导航资格仍取自 Rust 的活动文档树。跨域访问不能回退到目标对象的同名 JS 属性。

C++ 根据 V8 的安全令牌和真实接收者执行访问检查，按只读计划创建调用方 Realm 的函数及描述符。函数模板由当前 Isolate 保存，函数实例由 Realm 缓存。Rust 按活动文档登记 Location 句柄，Window 与 Document 通过同一条 SameObject 引用共享包装器。导航复用 WindowProxy，旧 Location 不得操作替换后的文档。转换参数、执行 getter 或调用 JS 前结束 Rust 借用。

## DOM 事件与变更通知

- [Rust 事件派发](../../src/rust/web/src/runtime/events.rs)复用 EventTarget。派发开始时冻结节点到根的路径，按捕获、目标和冒泡推进。监听器中移动节点只改变下一次派发的路径。[V8 适配器](../../src/cpp/bridge/effects.cpp)在当前调用内保活路径上的包装器，按 Rust 返回的步骤执行监听器。宿主顶层派发允许在监听器返回后执行微任务检查点；同步 dispatchEvent 保留外层 JS 栈，终止中跳过检查点。
- [树变更入口](../../src/rust/web/src/dom/tree/records.rs)在存在观察注册时记录变更前的祖先、兄弟和旧值。[Rust 观察者](../../src/rust/web/src/runtime/observers.rs)沿变更路径检索目标与临时子树的登记项，按选项筛选、去重，并为每个观察者保留有序记录 ID。共享同一微任务队列的页面树按顶层文档代次合并通知，第一条变更占用一个微任务位置。[V8 适配器](../../src/cpp/bridge/observers.cpp)在顶层 Context 保活本批观察者，按 Rust 给出的创建顺序，在各自回调函数的 Context 中创建记录数组并调用。轮到某个观察者才取走其记录，允许回调中继续修改 DOM 或断开其他观察者。
- [包装器关系](../../src/rust/bindings/src/api/dom/mutation_observer.rs)让静态列表保留已移除的节点。被观察目标持有观察者，注册本身不让观察者反向保活目标。宿主中止 JS 后清空未交付批次及临时注册，保留正常注册。文档退役时断开观察并释放回调。

## 数据对象与结构化克隆

- [链接器](../../src/rust/bindings/src/linker/mod.rs)将数据对象的签名写入绑定计划。[输入适配](../../src/cpp/bridge/data_inputs.cpp)读取字典、可迭代对象和字节视图，处理执行用户 getter 时的重入。进入 [Rust 数据绑定](../../src/rust/bindings/src/api/mod.rs)时，JS 转换已完成。普通属性无需按成员在 C++ 登记。
- [URL 和参数列表](../../src/rust/web/src/primitives/values.rs)按身份双向更新。V8 让 URL 保留同一个参数列表，单独保留列表不会反向保活 URL。迭代和 `forEach` 共用 Rust 游标，每一步读取最新条目。
- [Blob/File](../../src/rust/web/src/primitives/binary.rs)在创建时快照字节，切片和克隆共享不可写存储。Blob URL 在创建它的 Realm 中登记，撤销阻止后续获取，已有读取仍持有快照。读取在 Rust 选中的独立任务中交付，Promise 后续反应进入 V8 队列。文档退役清除本 Realm 的登记与待交付读取。同文档的 Fetch 和异步 XHR 可以获取 Blob URL。
- [编解码](../../src/rust/web/src/primitives/encoding.rs)由 Rust 管理，TextDecoder 的增量状态按实例隔离。[结构化克隆](../../src/cpp/bridge/clone.cpp)使用 V8 的 ValueSerializer / ValueDeserializer 处理 JS 图。Rust [对象模型](../../src/rust/web/src/object/mod.rs)决定可克隆的原生类型。[Rust 传输策略](../../src/rust/bindings/src/api/messaging/transfer.rs)先按类型和重复身份检查列表，序列化运行 getter 后再判断分离和可转移状态。接收端创建完成才提交 ArrayBuffer 分离，用户 getter 自身造成的修改不会回滚。

## Worker 与消息边界

独立执行体需要在新 owner 上按所选 IDL 全局模板创建 Isolate 和 Context。引擎接口只接收创建参数、不可变入口字节与唤醒通知；关闭通过已有中断能力，退出后解除唤醒引用。Rust 决定加载、取消、端点归属、消息排队、投递和退役。跨线程只交接所有权明确的字节、原生值快照及端点标识，不传 Session 或 JS 句柄。

已有结构化克隆只在一次同步调用中使用 V8 对象。跨 Isolate 传输需要通用的图编码、解码和可转移宿主对象协议。C++ 只读取 V8 身份和缓冲区、执行转换、在目标 Realm 重建图并保活事件关联的 JS 值；Rust 决定转移资格和提交。序列化期间不能持有 Rust 借用或锁，失败不提前分离缓冲区或移动端点。消息事件复用 EventTarget 和 owner 任务入口，退出时清理队列、未交付数据及弱包装器关联。

## 样式和布局

- **所有权。** [Rust 活动树](../../src/rust/web/src/dom/tree/style.rs)是布局输入。节点按需解析行内声明，CSSOM 编辑保持声明顺序，并通过普通属性写入路径产生变更记录。直接替换属性清除解析缓存。[文档样式表](../../src/rust/web/src/dom/tree/style/sheet.rs)持有解析后的规则；insertRule、deleteRule 和规则声明编辑不回写 style 元素的文本，替换文本会分离旧表。
- **计算。** [级联](../../src/rust/web/src/dom/tree/style/cascade.rs)用 cssparser 和现有 selectors 处理声明、匹配、优先级及继承，用 csscolorparser 解析颜色。百分比保留到包含块确定。[Taffy](../../src/rust/web/src/dom/tree/style/layout.rs)只在一次计算中持有临时盒树，求解块、Flex 与 Grid。Rust 再计算实际使用值、偏移、客户区、滚动范围和二维变换。没有第二份 DOM 或跨调用的布局节点指针。
- **失效。** 每个 Document 以带代次的 NodeId 索引同一份计算样式和几何结果。已连接树的变更或规则编辑会使文档快照失效；离线子树的属性修改不触发整页重算。下次读取按当前视口重算级联，读取尺寸、位移等依赖几何的值时再补齐同一快照的布局。顶层取 Profile 视口，子文档取 iframe 未变换的内容盒。保留的计算样式随节点收养更新，DOMRect 和 DOMRectList 是快照。
- **桥接。** [Rust 绑定](../../src/rust/bindings/src/api/style.rs)决定视图身份和引用边。V8 用堆内边保活同一元素的行内声明、可达的节点和矩形列表成员。弱回调回收句柄。可写动态名称复用[通用属性协议](ABI.md#内存和线程)，C++ 只做 V8 拦截、转换和包装，不识别 CSS 名称。默认路径不经过 Python。
- **外链。** [样式表请求](../../src/rust/bindings/src/document/stylesheets.rs)复用文档资源票据和 Profile 的逐跳请求策略，接收同源及跨源 HTTP(S) UTF-8 文本。跨源样式可应用，CSSOM 对未授权的 `cssRules` / `rules` 读取抛 `SecurityError`；目前还不能用 ACAO 将跨源表标记为可读。匹配的解析器样式表阻塞后续普通和 defer 脚本；异步脚本独立。移除、替换链接或文档退役会取消旧请求，迟到结果不能安装样式。

当前覆盖常用属性与简写、基础选择器、var/calc、相对单位和常用布局。动态属性枚举仅包含已支持的名称。`matchMedia()`、样式表 `media` 属性和解析期阻塞判断共用 [Rust 媒体条件](../../src/rust/web/src/dom/tree/style/media.rs)，支持常用尺寸、方向、宽高比、分辨率和颜色位数。未实现通用 at-rule、伪元素、构造样式表、跨源 CSSOM 的授权读取、完整字体与行内排版或绘制。Grid 只处理有界显式轨道，release 构建的布局盒深度上限为 96，超过限制的子树不生成盒，DOM 本身不截断。

## 文档加载与子窗口

- Rust 在 [bindings 的文档控制器](../../src/rust/bindings/src/document/mod.rs)管理每个文档的解析位置、脚本资格、子窗口关系、来源、加载屏障及退役决定。core 解析 HTML 为纯数据，owner 将网络结果按票据送回，不能在 owner 等待网络。
- 由 Rust 逐步下发通用引擎动作，C++ 只在所属 Isolate 上挂载或释放 Context、维护 V8 对象身份和句柄、执行脚本与派发回调。每次回调结束后重新进入 Rust；禁止持有跨回调的借用。同步嵌套执行不提前清空微任务。
- 顶层与子文档共用加载状态机。导航等待者在顶层加载回调结束后才收到成功。替换、移除或关闭先让旧请求失效，释放对应 Realm 的定时器、监听器及待交付结果。跨文档引用只经 Rust 授权的窗口或文档结果返回。

[分段挂载](../../src/rust/web/src/dom/tree/parser.rs)让解析中的脚本只能访问已挂载节点。[脚本队列](../../src/rust/bindings/src/document/scripts.rs)区分解析阻塞、defer、完成即执行的 async 和显式关闭 async 的动态外链脚本。内联动态脚本同步执行，退出时恢复外层 currentScript。解析完成后按 interactive → defer → DOMContentLoaded 推进；待外链脚本和子文档解除阻塞，再进入 complete 并派发 load。

[窗口关系](../../src/rust/bindings/src/document/frames.rs)以 iframe 节点身份关联活动 Realm。插入时同步创建初始空文档，srcdoc 优先于 src。导航复用窗口代理并换掉 Context；移除后结束整个子树，重插分配新窗口。Rust 根据继承关系、最终 URL 和 sandbox 的同源与脚本限制分配访问身份，[V8 适配器](../../src/cpp/bridge/realms.cpp)执行 Context 切换，按 Rust 返回的允许项处理跨源读取。

当前只支持完整缓冲后的 HTML，支持经典脚本、ES 模块脚本（`<script type="module">`、`<script type="importmap">`、JSON 模块、顶层 `await` 及动态 `import()`）。模块图、Import Map 解析与合并、MIME/CORS 策略、失败缓存及取消全部由 Rust（`pyv8c-web::runtime::import_map` 与 `pyv8c-bindings::document::modules`）拥有；C++（`src/cpp/bridge/modules.cpp`）仅负责 V8 `Module` 编译、实例化、求值、命名空间及宿主回调，并在 `ClearRealmHandles` 与 `~State` 释放句柄。支持模块后，经典 `nomodule` 脚本会被抑制。未实现流式分词、`document.write`、CSS 模块、HTML 内联事件属性、完整 CSP/MIME 与 sandbox、站点隔离或跨执行组的窗口消息。iframe 使用同一 Isolate 和微任务队列；当前限制为每棵页面树至多 1,000 个 iframe、嵌套 32 层。子文档解析与网络任务不为每个 iframe 另建执行线程。

## Worker 与跨 Realm 消息

[Rust Message broker](../../src/rust/bindings/src/api/messaging/mod.rs) 维护 owner-local port endpoint、Worker 配对、消息队列和 transfer 状态。DedicatedWorker 使用独立 owner / Isolate；V8 层只对数据包执行 structured clone、在接收 Realm 建立 wrapper 并运行 Rust 提交的事件任务。不存在跨 owner 的活 V8、Python 或 DOM 对象传递。

消息队列按 Realm、接收者和 endpoint 验证目标。仅 Window 的全局投递可选择 Window 队列。端口按首次读取创建，通道保活已返回的包装器。`onmessage` 或显式 `start()` 才启动端口；`close()` 释放通信端点，转移则撤销旧通知、保留未读消息并解除旧绑定。收到的事件在派发结束后仍能读取数据。Worker 完成时只等自身端点和投递租约清空。Worker→Window 的 `MessageEvent.source` 为 null。当前不支持 module Worker、SharedWorker、ServiceWorker、importScripts、Worker 内 fetch 或跨 owner 的 WindowProxy 消息 source。

## 页面网络与取消

- **配置。** Rust [TransportConfig](../../src/rust/core/src/transport.rs) 分开保存显式输入和有效快照。Profile 无覆盖时共享 Browser 的不可变配置；有覆盖时先合并显式字段，再由[预设](../../src/rust/core/src/transport/presets.rs)补齐省略项。[后端映射](../../src/rust/core/src/transport/capabilities.rs)提供可表达的参数，[策略校验](../../src/rust/core/src/transport/policy.rs)限定允许的选项和组合。仅[客户端构造入口](../../src/rust/core/src/transport/client.rs)把有效设置传给 wreq。配置共享不意味着共享连接池、Cookie 或取消状态。
- **TLS 能力与选择。** 版本预设、套件顺序和信任锚 ID 的根库关联规则来自 [TLS 预设目录](../../src/pyv8c/tls_profiles.json)。Profile 共享 Browser 的不可变目录。core 通过工作区已锁定的 btls 一次读取 TLS 1.2 套件元数据，不保留探测用的 SSL 上下文；TLS 1.3 走 wreq 类型映射。TLS 1.2 套件不再经过 pyv8c 的算法属性筛选，用户可在 JSON 中选择后端清单中的任意名称；实际连接只通过 wreq 创建，信任锚 ID 不参与根库构造。
- **TLS 握手。** wreq、btls 和 BoringSSL 负责协商、证书链与主机名校验。Rust [证书编解码器](../../src/rust/core/src/transport/certificate.rs)只处理 RFC 8879 消息，限制解压输出并拒绝截断或尾随数据。btls 核对声明长度。HTTP 内容解码和页面资源策略不介入握手。
- **提交。** [Rust 数据绑定](../../src/rust/bindings/src/api/mod.rs)在链接签名时选择执行模块。[`Headers`、`Request`、`Response`](../../src/rust/web/src/network/http.rs)持有请求头和不可变字节快照；克隆后各自记录消费状态。JS 参数转换、迭代和 getter 全部在 owner 上结束后才交给 Rust。[Realm 请求表](../../src/rust/bindings/src/api/fetch/network.rs)为每次操作分配票据。Blob URL 在发起时取得快照，结果仍异步交付。
- **传输。** Browser / Profile 创建时冻结 [Transport](../NETWORK.md) 快照。建页绑定 Profile 网络会话，首次请求时据此创建一份 wreq Client 和连接池；调整环境请求头而重建 Network 时沿用同一快照。导航、文档资源、Worker、Fetch、XHR、CORS 预检与宿主请求共用会话。[owner](../../src/rust/host-client/src/owner/resources.rs)复制借用的元数据和字节，再交给[共享请求循环](../../src/rust/core/src/network.rs)。[脚本请求策略](../../src/rust/core/src/fetch.rs)逐跳检查来源、模式、凭据、重定向、CORS 预检及响应头暴露。只有显式配置的 interceptor 或 loader 进入 Python。脚本策略不改变宿主 `page.request()` 的语义。客户端策略不会在已有连接上热更新。
- **Cookie。** 文档快照不保存 Cookie。读取 `document.cookie` 时按文档的有效 URL 同步查询当前 Profile 的[网络 Cookie 表](../../src/rust/core/src/cookies.rs)，沿用路径、域名和有效期筛选，排除 HttpOnly。跨 DLL 只传只读查询回调和本次调用内有效的字节视图。
- **响应。** XHR 构造时登记唯一所属 Realm，借用 getter 或方法仍操作原对象。Fetch 中止按请求所属 Realm 和票据拒绝 Promise。iframe 替换或移除时，先按票据取消在途 Fetch，再在原 Realm 拒绝 Promise；嵌套调用不会抢先执行微任务。Request、Response 和 XHR 共享不可变 Blob 租约，生成可写 JS 缓冲时复制一次；XHR 的 `open()` 和 `abort()` 在新回调前通知 V8 释放上一代缓存。
- **交付。** I/O 完成唤醒现有 owner 通道，校验关闭状态、文档代次和票据。接收阶段只登记结果，执行阶段才从 Rust 时间线取一个任务。C++ 按通用指令兑现或拒绝 Promise，或执行受信事件派发。[XHR](../../src/rust/bindings/src/api/fetch/xhr.rs)每次执行监听器后重验代次，重入 `open()`、`abort()` 时停止旧事件序列。异步 XHR 在收到完整响应后分阶段派发，不提供逐块下载进度。
- **取消。** [AbortSignal](../../src/rust/bindings/src/api/events/abort.rs)在 Rust 中维护派生关系、订阅和超时。取消时先更新相关信号，再解绑监听器、取消请求并执行通知。JS 取消原因由 V8 包装器保留，拒绝 Promise 和 `throwIfAborted()` 保留对象身份。文档提交和关闭撤销旧票据；已经执行的宿主回调可能继续结束，迟到结果不能触发旧 JS。

## 存储、绘图与媒体查询

- 存储按来源隔离。Profile 持有本地存储，顶层页面持有会话存储，两个同源框架可以共享数据，各自有独立的 JS 对象。引擎 DLL 内的 Rust 创建和释放不透明 Profile 句柄，宿主在建页时借出，Rust 会话持有独立引用。关闭 Profile 及最后一个会话后释放。不传递活的 JS 句柄。文档退役时撤销该文档的存储包装器，保留其他文档持有的数据。
- 虚拟属性桥支持按名称或数字索引查询、写入、新建和删除。Rust 属性策略标明允许的操作，V8 通用拦截器只转换属性键、值和描述符，Rust 完成读写、配额和异常判断。查询和枚举也能返回 Rust 异常。字典参数补充可选布尔字段缺省与宽松转换，数字的有限性由链接计划指定。同源借用全局方法或访问器时，V8 校验全局对象和 Rust 提供的安全令牌，将接收者的 Realm 交给 Rust。
- Canvas 位图和上下文状态由 Rust 管理，包装器之间使用原有堆引用边。Rust 按像素缓冲区和绘图状态栈的实际分配容量记账，V8 在调用返回、回收和关闭时同步外部内存。SVG 几何复用 DOM 和布局，媒体条件从同一份设备配置与视口求值。普通调用不进入 Python。

## 不能越过的边界

- 普通 Web API 的业务分支和状态放在 Rust；C++ 不维护第二份 DOM、网络、文档或生命周期状态。
- C++ adapter 只用于 V8 专有能力，例如 JS 身份、包装器、访问器/拦截器、回调和 Promise resolver。不能因方法名称而新增专用 C++ 路由，或以专用枚举替代方法名。参数默认值、字典字段、返回契约和版本差异进入 Rust 计划。
- Python 回调只能由用户显式注册。默认 API 调用不能先转 Python 再转 Rust。
- 跨线程不传 V8 Handle、Context、Python 对象或活的 DOM wrapper；以数据、ID 和 ticket 交接，并在 owner 校验代次/关闭状态。
- 不把 IDL 暴露数当作行为实现数；真实行为与占位状态以[覆盖文档](../FEATURES.md)和测试证据为准。

## owner 内交互与收尾

宿主等待页面 Promise 时，公开全局属性和反复求值都不能作为完成通知。普通求值接口只能返回同步快照，无法保存 Promise 身份或撤销函数。由 Rust 持有操作票据、截止时间和文档代次，V8 适配层仅在当前 Realm 内保留 Promise 和取消函数。任务完成后读取引擎的兑现状态，取走结果或取消时移除句柄，文档提交和关闭时清空。跨 DLL 只传票据和借用字节。

自定义元素的属性读取条件、回调序号对应的实参和跨文档反应顺序由 Rust 下发。V8 适配层负责取出真实函数、转换参数和调用。Realm 退役时清理等待者和未执行的反应。对于可观察数组，V8 Proxy 提供数组身份、属性描述符和 JS 转换，Rust 依据实际集合决定索引、长度和删除是否合法。只有已通过校验的变更才写回 V8。

普通 V8 → C++ → Rust 调用是同一 owner 线程中的同步函数调用，不为每个成员排队。环境不可变值继续使用现有快速路径；普通 Service 调用保留统一对象关系收尾、外部内存比较和资源收集。纯值成员额外分类的原型没有得到可复测收益，因此未保留。接收者校验仍早于可能执行 JS 的参数转换。

跨 Isolate 的消息通知使用弱 owner 通道和合并标记。同 owner 正在同步执行时不向自身发送空 Wake，下一次任务检查直接发现工作；远端通知在前一个 Wake 尚未消费时合并，消费后先清除标记再检查任务，防止丢失唤醒。通知不持有强 sender，关闭仍可解除空闲等待。网络完成消息及各个 JS 任务不合并，任务之间的微任务检查点和源间公平性保持不变。较大的资源完成负载间接持有，不扩大所有脚本命令在 owner channel 中的槽位。


## 框架运行诊断

Rust 在网络、Cookie、事件、文档、iframe、Worker 和 owner 的实际处理位置记录 DEBUG/TRACE。Python 公开封装只记录 Browser、Profile 和 Page 自身的创建与关闭。两侧复用 Browser 的进程内有界日志队列和 Rust writer thread。Tokio Future 与 loader 工作项显式携带订阅器和请求上下文。bindings 通过原有 LogSink 同步交付普通数据，不添加 C++ 业务分支或 Python 回调。纯 Rust web 算法仍不依赖日志 writer。配置、内容截断、背压与异常退出保证见 [日志文档](../LOGGING.md#框架-debug--trace)。

### 原生平台退出

`nr_engine_initialize` 和 `nr_engine_shutdown` 由 Rust 平台线程配对调用。V8 必须在创建线程上释放，不能依赖 DLL 静态析构。正常退出时先关闭会话，由平台线程显式释放 V8。宿主用 `os._exit()` 强制结束进程时，不在退出线程或加载器锁内重新进入 V8。
