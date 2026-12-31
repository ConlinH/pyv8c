# Rust 绑定开发导航

维护 Web API 时先找 `src/api/` 下的功能领域。需要改变纯 DOM 算法、对象状态或网络策略时，再进入 [web](../web/src/) 或 [core](../core/src/)。绑定层只保存与当前 owner、Realm、包装器和执行计划有关的状态。

## 按 JS 成员查源码

在仓库根目录运行，使用现有 Cargo 缓存和 IDL 包，无需启动 Chrome、V8 或 Python：

```powershell
cargo run --locked --offline --release --target-dir build/runtime-ninja/rust -p pyv8c-bindings --example coverage -- idls/154.0.8030.0.zip --find Document.all
```

把最后一个参数换成 `Window.setTimeout`、`Element.id`、`Response.status` 或 `DedicatedWorker:WorkerGlobalScope.fetch`。默认 Realm 是 Window，按**声明接口**查找，例如继承的 `div.addEventListener` 查 `EventTarget.addEventListener`；构造器用 `Response.constructor`。访问器分开列出 get、set。结果中的 `implementation.bindings` 是执行入口，`web` 是可追踪到的下层入口。内建、别名、占位和纯反射记录不伪造 Rust 实现。无匹配项返回非零退出码。省略 `--find` 仍输出原有 Window 全量审计 JSON。

## 按问题查目录

| 要改什么 | 从哪里开始 |
| --- | --- |
| IDL 安装、签名选择、形参转换、跨源可见性 | [linker/registration.rs](src/linker/registration.rs) → [parameters.rs](src/linker/parameters.rs)、[data.rs](src/linker/data.rs)、[effects.rs](src/linker/effects.rs)、[access.rs](src/linker/access.rs) |
| Window、Navigator、Location、iframe 属性 | [api/window/](src/api/window/)、[Navigator 子对象与插件集合](src/api/navigator.rs)、[插件数据索引](../web/src/runtime/plugins.rs)；文档树关系和导航在 [document/frames.rs](src/document/frames.rs) |
| DOM、集合、ShadowRoot、自定义元素、MutationObserver、解析与序列化、Range/Selection、遍历 | [api/dom/](src/api/dom/)（含 `parsing.rs`、`range.rs`、`traversal.rs`）；通用节点操作在 [web/tree.rs](../web/src/dom/tree/mod.rs)，XML/HTML 文档解析与序列化在 [xml.rs](../web/src/dom/tree/xml.rs)、[html.rs](../web/src/dom/tree/html.rs)，实时 Range/Selection/NodeIterator 在 [range.rs](../web/src/dom/tree/range.rs)；索引和具名属性协议在 [bridge/indexed.rs](src/bridge/indexed.rs) |
| 动画帧与布局观察 | [IDL、Entry 与身份](src/api/observers/)、[帧推进](src/runtime/frames.rs)、[订阅与几何规则](../web/src/runtime/layout_observers/) |
| 监听器与派发、默认动作、宿主输入 | [api/events/](src/api/events/)、[api/html/](src/api/html/)、[api/input/](src/api/input/) |
| Fetch、XHR、Headers、Request、Response | [api/fetch/](src/api/fetch/)；共用 body 和 headers 包装器在 mod.rs，资源交付在 network.rs |
| Web Streams、队列策略、编解码与压缩流 | [api/streams/](src/api/streams/)（`readable.rs`、`writable.rs`、`transform.rs`、`pipe.rs`、`builtin.rs`）；流式编码与压缩原语在 [primitives/streams.rs](../web/src/primitives/streams.rs) |
| WebSocket、CloseEvent | [成员和发送预算](src/api/websocket/mod.rs)、[事件交付](src/api/websocket/delivery.rs)、[握手和传输](../core/src/websocket/)、[帧与协议校验](../web/src/network/websocket/)、[CloseEvent 构造](src/api/events/event.rs) |
| EventSource | [状态与事件交付](src/api/event_source.rs)、[流式重连传输](../core/src/event_source.rs)、[SSE 解析与 URL/MIME 校验](../web/src/network/event_source.rs) |
| Worker、MessagePort、结构化克隆 | [api/messaging/](src/api/messaging/)：经典与模块 worker 创建（入口图加载在 [document/modules/](src/document/modules/)），transfer 验证，publish 提交，broker 排队，delivery 交付 |
| CSSOM、媒体查询、Canvas、几何、时钟 | [style.rs](src/api/style.rs)（含 `MediaQueryList` 变化跟踪与 `DOMRectList` 缓存）；`@media`、`MediaList` 与级联在 [web/style/](../web/src/dom/tree/style/)；[canvas/](src/api/canvas/)、[geometry.rs](src/api/geometry.rs)、[timers.rs](src/api/timers.rs)、[performance.rs](src/api/performance.rs) |
| Crypto、SubtleCrypto、CryptoKey | [api/crypto.rs](src/api/crypto.rs)；算法实现与 JWK/序列化在 [primitives/crypto/](../web/src/primitives/crypto/) |
| HTML 解析、脚本、样式表与加载屏障 | [document/](src/document/)；跨 Realm 任务选择在 [runtime/tasks.rs](src/runtime/tasks.rs) |
| 显式 Web API 覆盖 | [目录、登记与递归检查](src/overrides.rs)、[接收者、原生访问与身份回收](src/overrides/instances.rs)、[host-client 作用域票据](../host-client/src/overrides.rs) |
| 句柄、对象可达性、退役和关闭 | [runtime/objects.rs](src/runtime/objects.rs)、[graph.rs](src/runtime/graph.rs)、[lifecycle.rs](src/runtime/lifecycle.rs) |
| 引擎输入、类型化结果、回调命令、资源票据、脚本操作桥 | [bridge/](src/bridge/)（含 `script_ops.rs`）；不要按接口名新增 ABI |

## 新增成员

1. 先核对目标 IDL 和实际声明接口。已有领域在原模块补签名与行为。普通成员优先用 `members!` 把参数和无捕获执行函数写在同一处，参考 [Element](src/api/dom/element.rs)。同类只读字段可复用 [Fetch](src/api/fetch/mod.rs) 的 `getters!`。共享复杂转换的操作保留领域 `signature` 与 `execute`。新增领域在 [api/mod.rs](src/api/mod.rs) 中的 `domains!` 登记。链接器按声明接口、成员名和动作检查唯一性，重复登记会使计划构建失败。普通树操作优先复用 [tree::signature](../web/src/dom/tree/mod.rs) 和 `Tree::invoke`；需要包装器身份或 Realm 的操作在领域模块加 `dom_signature`，由 [api/dom/mod.rs](src/api/dom/mod.rs) 链接。
2. 需要回调或重入时，让 [linker/effects.rs](src/linker/effects.rs) 同时选定参数形状和 `Effect`，由 [api/events/mod.rs](src/api/events/mod.rs) 执行。离开 Rust 借用后才调用 JS。不能给每个 API 新增一个 C++ 分支。
3. 使用 `ObjectStore::typed` 读取对象，`project_mut` 调用领域的品牌校验后再修改。普通值由 `insert` 登记。有附属状态时用 `insert_owned` 指定 `Cleanup`，迟建的关联调用 `track`。附加事件状态另用 `track_effects` 登记，可与主状态并存。对象 GC 只释放对应句柄；Realm 退役停止该文档的工作，仍可达的旧包装器按语义保留；Session 关闭解除跨 owner 关联，其余字段由 Rust 析构。只在需要的结束点接入，不重复释放。
4. 运行 `--find` 和相关行为测试。全量构建与 Chrome 对照见 [开发规范](../../../docs/development/DEVELOPMENT.md)。
