# 原生 ABI 与所有权

Python 扩展与公开 SDK 分别调用 Rust `host-client`。Host 通过 Engine ABI 调用引擎 DLL；引擎内部另有 C++ 和 Rust 的桥接协议。普通 Web API 由 Rust 链接器建立操作槽，不为每个成员添加 ABI 入口。

## 接口范围

| 边界 | 声明 | 职责 |
| --- | --- | --- |
| 公开 SDK（16） | [host_abi.h](../../src/abi/host_abi.h)、[resource_abi.h](../../src/abi/resource_abi.h) | Browser、Profile、Page、操作票据、请求视图和回调 |
| Host 与 Engine（`0x4e52001b`） | [host.h](../../src/abi/host.h)、[engine_resources.h](../../src/abi/engine_resources.h) | 会话、执行、导航、调度与资源交接 |
| 绑定计划（22） | [bridge.h](../../src/abi/bridge.h) | 接口、成员、参数、安装和调用契约（含 `Route::Script`、`Parameter::Promise`、`LoadStep::Effect`、`Positional` `Number` 转换） |
| 引擎内数据与动作 | [data.h](../../src/abi/data.h)、[effects.h](../../src/abi/effects.h)、[script_ops.h](../../src/abi/script_ops.h) | 转换输入、包装结果、执行回调、帧动作、宏任务效果、Promise 拒绝钩子与通用 pull-step 脚本操作桥 |
| 引擎内 Trace | [trace.h](../../src/abi/trace.h) | 过滤掩码和同步借用的调用快照 |

字段、枚举和偏移以头文件及对应的 Rust 声明为准。两侧用编译断言和测试核对大小、对齐与关键字段位置。

## Engine 会话与任务

- `nr_engine_profile_create` / `nr_engine_profile_destroy` 配对管理不透明句柄。`nr_engine_create` 只在调用期间借用句柄，页面和 Worker 会话在 Rust 内取得共享引用。Profile 的 `localStorage` 通过 `nr_engine_profile_storage_load` / `nr_engine_profile_storage_export` 导入导出 UTF-16 JSON 快照，输出前释放锁。
- 创建会话时传入执行体 ID（页面为 0）、入口 URL 和 owner 唤醒回调。源码和 URL 仅在调用中借用。Host 保持唤醒及日志回调上下文存活至 `nr_engine_destroy` 返回。Worker 同步脚本导入通过 `FetchResource` 请求，等待时检查退出标记。
- `nr_engine_eval` 的 `mode` 决定结果：0 丢弃，1 转字符串，2 返回布尔文本 `"1"` 或 `"0"`，3 使用 `JSON.stringify`，4 执行 Worker 入口并通过 `ReportError` 上报未捕获异常。
- `nr_engine_promise` 按操作票据保留、读取或撤销结果。未兑现时读取返回状态 3，完成或撤销后移除句柄。提交新文档时清除旧句柄。
- `nr_engine_selector_matches` 直接查询当前文档，不进入 V8 或创建包装器。返回 1、0 或 -1，错误通过 sink 传出。`nr_engine_input` 在 owner 上把位置、移动、按下和抬起命令交给 Rust，由 V8 桥执行返回的事件序列。
- `nr_engine_commit` 接收导航发起至提交的单调耗时（纳秒），成功时通过同步 sink 返回含 `url` 和 `origin` 的 UTF-8 JSON。文档提交与加载完成是两个不同的时点。

`nr_engine_task_run` 每次最多执行一个到期任务。`nr_engine_task_wait` 通常返回距下个截止时间的纳秒数，另保留以下信号：

| 返回值 | 含义 |
| --- | --- |
| `UINT64_MAX` | 无任务 |
| `UINT64_MAX - 1` | 提取资源命令 |
| `UINT64_MAX - 2` | 顶层加载完成，通知一次 |
| `UINT64_MAX - 3` | owner 有序退出 |
| `UINT64_MAX - 4` | 顶层 `DOMContentLoaded` 完成，通知一次 |

## 绑定与动作

- **绑定计划**：Window 与 DedicatedWorker 选择不同的全局接口表。`Interface` 的构造槽与实例调用槽 `call_slot` 分离。Service、Data 和 Effect 通过起点和数量引用同一份只读参数表；最低实参数、缓存位置、返回契约分别存放。参数表描述重载、数值限制、字典转换和视图读写。
- **身份与回调**：同时声明 SameObject 和 Promise 时，接收者私有槽保存 Promise。一次性回调的参数和任务票据由 Rust 决定。V8 在目标 Context 保存函数，调用前取出，未执行的随 Context 释放。
- **数据转换**：`DataArg::Missing` 的载荷 1 表示显式 `undefined`，与省略实参区分。`DataReply` 指定返回形状和存储。`Objects` 的 `related` 非零时逐项保活关联对象；`Bytes` 按 `brand` 选择视图。`DataField::kind`（结构大小仍为 40 字节）支持通用字段类型 `0=Number`、`1=Boolean`、`2=Object`、`3=Utf8Text`、`4=Uint8Array`、`5=Json`（Rust 侧由 `Storage::Fields { fields, _buffers }` 保活字段字节缓冲区至 V8 拷贝完成）。`Return::OwnedTypeError(String)` 复用 `DataReply::TypeError` 与 `Storage::Bytes` 抛出动态 `TypeError` 消息（不改动 C++ ABI）。可观察数组的写入由 Rust 校验，返回拒绝、异常或提交后的长度。`Action::Set` 的枚举属性参数自动标记 `PERMISSIVE`，非法值下发 `DataArg::Missing` 由 Rust 静默忽略；`Overloads` 歧义消解支持 `ArrayBuffer`（与 `ArrayBufferView` / `Native` 并列）。
- **事件与帧**：Rust 决定任务、事件路径、监听顺序和检查点。`Effect::handler` 的 0、1、2 分别表示普通监听器、常规处理器、五参数错误处理器。未捕获异常按 `defaultPrevented` 决定是否转发给父执行体。`FrameStep` 的观察记录由独立的 `DataReply` 持有至本步结束；成功包装后移交身份，提前退出只释放未消费的新对象。帧结束时回报完成状态。`DataReply::EffectTask` 与 `EffectCommand::StoreSerialized`（`bindings_effect_task` / `bindings_serialized_payload`）支持宏任务效果派发与结构化克隆载荷写回；`DataReply::RejectionTask` 与 5 个通用 Promise 拒绝钩子（`bindings_promise_rejected` / `bindings_promise_handled` / `bindings_microtasks_completed` / `bindings_begin_rejection_event` / `bindings_finish_rejection`）在每 Context `RejectionKey()` Map 中固定活 Promise 句柄并在派发或 Realm 退役时释放。
- **自定义元素**：`ServiceReply.reactions` 通知执行反应队列。Rust 通过 `ReactionStep` 下发属性名、读取条件、实参和同步事件动作，嵌套回调用独立批次。C++ 不维护成员路由。
- **通用脚本操作桥（`Route::Script`）**：[script_ops.h](../../src/abi/script_ops.h) 定义 64 字节 `ScriptStep` 与 `ScriptFeedback`（`id0` 偏移 16，`data` 偏移 48），以及 `bindings_script_{alloc,enter,reaction,callback,step,end,drop,effect}` 入口。Rust 拥有全部 `ValueId`、队列、引用计数与延续闭包；C++ 只在所属 Context 的 `ValueKey()`（`RealmKey() + 8`）`v8::Map` 中暂存活 V8 值并执行 `ScriptOpKind` 通用原语（属性读取、函数调用、类型转换、异步迭代器原型、`ArrayBuffer::Detach` 视图转移、Promise 与 `JSON::Parse`），不路由任何 Web API 成员名。Realm 退役时随 `ClearRealmHandles` 清空 `ValueKey()`。

## 内存和线程

### 调用边界与宿主句柄

- C ABI 输入 view 只在同步调用期间借用，除非契约明确转移所有权。异步提交需要复制普通数据或取得明确所有权，不能保留调用方栈指针。
- `HostReply` 数据属于生成它的 SDK。读取后必须通过 `nr_reply_free()` 恰好释放一次，不得用 Python、Rust 或另一个 CRT 的 allocator 释放。
- 回调参数及输出必须按长度读取，不能依赖 NUL 结尾。零长度 buffer 按结构契约处理。
- Runtime/Engine opaque pointer 必须在使用期间存活；close 后销毁，禁止与 destroy 并发访问。owner 检查不能修复悬空指针。
- [覆盖调用](../../src/abi/override.h)中 `OverrideEntry` 为 56 字节。Engine 注册时复制脚本和固定值，借用由宿主会话持有的单一回调指针和数据，直至会话销毁。Python 类成员在 owner 栈上借用 access 和 frame；独立的原生 SDK 回调只收发 JSON，不获取访问能力。V8 Local 表只存在于当前调用栈。Rust 在当前线程发布唯一票据，进入 JS 时暂时撤销它，回调返回或异常时销毁。禁止把 frame、操作函数或对象引用放进异步任务。公开 SDK 的 JSON 回调 ABI 不变。
- 类扩展的登记标记由 Rust 解析，区分构造后初始化、实例调用和静态方法。跨层传递的是接收者 ID 与调用期值，不传 Python 实例。原始成员调用仍使用 IDL 的接收者和参数转换。Rust 在包装器释放或 Realm 退役时收集 ID，owner 在执行边界通过 `nr_engine_drain_extensions` 取走整批并用保留票据 0 通知宿主清理。Page 关闭时解除剩余引用；批量关闭时，等最外层关闭锁释放后才销毁 Python 扩展对象。V8 弱回调不调用 Python。直接调用可调用对象与调用其原型方法可复用同一原生槽位，递归检查单独标识入口。BigInt 使用带符号十六进制值，不借用 V8 引用或调整 Python 整数限制。
- [PyO3 回调表](../../src/rust/pyv8c/src/callbacks.rs)只在主解释器扩展内持有回调引用。显式覆盖、loader、interceptor 和异步完成通知的闭包持有不可复制的 CallbackId。调用时先附加解释器，在锁内取本地引用，解锁后才执行 Python 或格式化异常。闭包销毁时撤销 ID，在锁外释放引用，包含取消和提交失败。
- JS/V8 Handle、Context、Python object 不跨线程。跨线程只交付 bytes、字符串、ID、ticket、deadline 和取消通知。
- 宿主请求只发布一次完成结果。`Operation::result_ref` 在操作存活期间借用不可变响应，PyO3 和 SDK 在各自的返回边界复制；取消、超时或释放某个等待者不能移动其他等待者的结果。
- Rust panic 或 C++ exception 不得穿过 C ABI；JS exception 和 V8 termination 在 owner 执行边界转换与传播。

### 接收者、访问控制与包装器

- `ServiceInput` 中的 UTF-16 由本次 C++ 调用帧持有，节点只传包装器 ID。转换可能重入 JS，不能在转换期间持有 Rust 的树借用。Rust 按计划重新校验标签与对象归属。返回文本在下次服务调用前复制到 V8，构造或抛出对象时由包装器接管句柄。
- `nr_engine_catalog_idl` 一次校验输入并返回版本和可覆盖槽位，字节仅在 sink 内有效。Host 按 Browser 保存只读目录，首次按名查询时构造索引。环境覆盖在 Profile 冻结时已生效，无固定值、回调或脚本的条目仅标记 Trace 来源，由 Rust 校验所属槽位；实际读取仍走原生 getter。
- `Slot.access` 标明普通调用、同源限定和允许跨源调用。`bindings_remote_keys` 按接口借出只读的 `RemoteProperty` 数组，随绑定计划销毁。`bindings_remote` 按操作、目标 Realm 和属性返回一条 32 字节描述，拒绝时不输出任何目标数据。V8 函数模板仅保存槽位，在调用方 Context 中物化，实际接收者每次重验。`bindings_access_error` 将异常句柄交给调用方包装器。`bindings_service` 对需要转换实参的受保护操作额外传递发起调用的 Realm ID，Rust 据此复核导航权限。
- `bindings_index` 和 `bindings_named` 在 `read=false` 时只查询存在性及访问异常。`bindings_set_named` 复用 `ServiceInput` 与 `ServiceReply`。`AllKeys` 允许新建属性，其他写入先查询名称是否受支持。转换完成后提交名称和 UTF-16、null 或表示删除的 `Missing`。Rust 在转换后重新检查有效性，处理写入、异常和观察者引用边。
- `ServiceReply.links` 是 Rust 会话借出的 `ObjectLink` 数组，下一次服务或集合查询前由 C++ 同步消费，不跨回调保留。Rust 选择节点所属分组、集合根和同一对象关系，V8 以堆内引用实现。静态列表按「列表、组件根」统计成员数，移动时只增量发送首个成员的 `Retain` 和最后一个成员的 `Release`，先保活新根再断开旧边。GC 弱回调只释放句柄，不重写待消费的边。
- `ServiceReply::Strings` 使用 UTF-16 码元：数量、各字符串的长度均为两个码元（低字在前），每段长度后紧随原文。键枚举直接构造数组，保留空串和孤立代理项。`Slot.cache == absent` 标记不可变接收者属性，V8 校验接收者后可从包装器私有槽取值。子窗口尺寸等动态值不使用这个缓存。
- `DataReply::ExternalBytes` 的 `size` 是 Rust 会话当前计入的外部容量；`ServiceReply.external_changed` 表示操作同时改变容量，消费完返回值后再读取当前总量。只有 Rust 借用结束后才能调用 V8 `ExternalMemoryAccounter::Increase`。弱回调不调用记账 API，GC 尾声仅按实际回收量执行 `Decrease`，关闭时先注销回调并清零余额。
- `bindings_stub` 同步校验并记录占位调用。只有可构造接口返回新对象句柄，由调用方绑定到 V8 创建的实例，按普通包装器的弱回调释放。普通访问不保留参数和 JS 值。

### 任务、事件与消息

- `bindings_mount` 关联 Realm ID、Window 包装器与文档。`bindings_event_path` 的路径和 `bindings_observer_batch` 的批次均为 Rust 借出的 ID 切片。C++ 在执行任何 JS 回调前将对应包装器保存为当前作用域内的 V8 Local，不跨回调持有切片或 Rust 借用。
- 调用 `ObjectLink` 的 `Create` 动作创建包装器。`Enqueue` 在共享队列的根 Context 发起通知微任务，`Notify` 复用已排队的通知。观察记录保留目标、兄弟和静态节点列表，不能提前释放被移除的节点。断开观察清除未取走的记录，不影响 JS 已取得的记录。
- `DataArg` 的文本长度按 UTF-16 码元计，字节长度按视图的有效范围计。所有可能触发 JS 的转换先结束，再借用缓冲区。Rust 不保留该指针。`DataReply.storage` 由 Rust 分配，C++ 的 `DataResult` 析构时调用 `bindings_data_drop`。返回的 JS 可写数据不会引用已释放的 Rust 内存。
- 读取票据和只读快照保存在 Rust 的 Realm 时间线。`bindings_begin_task` 每次只取一个任务，返回定时器 ID、resolver 票据和结果，或待执行的动作序列或截止信号。取走 resolver 后才进入 JS。中止与 Realm 退役清除未交付读取和对应的强引用。`bindings_next` 借出的 UTF-8 片段必须在调用迭代回调前转成 V8 字符串。
- `DataReply.related` 按结果类型携带关联标记、需保活的对象 ID、缓存版本或 Actions 所属 Realm。`EffectCommand` 数组须在进入 V8 前复制；会随回调重入改变的事件序列由 `bindings_next_action` 逐步提供。每步都在 Rust 借用结束后才调用 JS。V8 在取走票据、信号完成或 Realm 退役时释放对应的根。
- `Delivery` 为 72 字节。`event.handle` 同时标识传输租约和事件对象；前者在 `bindings_finish_message` 归还，后者的 source 和 origin 跟随包装器释放。`Detail` 传递原值，`DetailSlot` 的 value 指定内部载荷槽；V8 不根据用户值形状选择分支。`Delivery.flags` 通用标志包含 `Failed = 1`、`Utf8Text = 2`（直接构造 UTF-8 JS 字符串）、`ArrayBuffer = 4`（拷贝为新 `ArrayBuffer`）、`NativeObject = 8`（包装单个 `objects[0]` 原生对象）和 `ReleaseHold = 16`（派发结束后从 `TimerKey()` Map 删除 `BigInt(target)` 以解除对象保活）。
- `LoadStep::RejectTypeError` 消费原 Realm 的 resolver。Rust 先取消旧票据，再按序返回动作，批末标记是否需要检查点。C++ 在栈允许时执行，导航提交前 Rust 重新检查文档和导航身份。
- `bindings_clone_step` 接收阶段、V8 事实标志和带长度的可选 UTF-8 错误信息，由 Rust 返回准入或异常。`bindings_clone_object` 生成接收端句柄。序列化过程暂存的句柄由当前调用管理，交给 `State::Wrap` 后由包装器接管。中途失败释放未交接的句柄，传输列表的原缓冲区只在接收结果创建成功后分离。

### 导航与资源

- `nr_engine_commit` 只安装文档快照。`bindings_begin_task` 选择目标 Realm 和任务，加载任务通过 `bindings_begin_load` / `bindings_load_step` / `bindings_end_load` 分步执行。独立的执行编号隔离嵌套调用。`LoadStep` 中源码、文件名和 DOM 关联只借用到下一次重入前，V8 在执行前完成转换。子 Context 挂载直接消费 Rust 预留的快照。`nr_engine_cancel_load` 中止本轮加载并清理对应脚本引用。
- `nr_engine_resources` 通过同步 sink 借出 `EngineResourceCommand`：请求类型、票据、字符串跨度、header 表和正文跨度；取消使用独立类型。sink 只分离普通数据，借用结束后才提交网络，不能重入引擎。
- `nr_engine_resource_complete` 在 owner 上借入 `EngineResourceResponse`。元数据仅在调用期间有效；正文使用 `EngineBuffer` 的不可变数据地址、长度、不透明 owner 和释放函数。Fetch/XHR 接收方通过清空输入的 buffer 取得所有权；失败、过期票据或无需保留的文档资源由调用方释放。保留的 Blob、切片和 clone 共享该快照，最后一次释放只调用分配 DLL 的释放函数。可写 JS ArrayBuffer 仍复制，不能直接共享可写内存。两个资源入口都不执行 JS。
- Engine 资源线协议定义在 `src/abi/engine_resources.h` 和 `engine_resources.rs`。Bytes/Header/Command/Buffer/Response 分别为 16/32/192/32/112 字节；Rust 镜像由两侧直接包含同一源文件。新增 `NAVIGATE = 7`（`flags` 编码 `NAV_PUSH`/`NAV_REPLACE`/`NAV_RELOAD`/`NAV_TRAVERSE`，`url`/`referrer` 与 `source` 携带目标历史条目 ID）与 `URL_SYNC = 8`（同文档 URL 变更同步至 `State.url`）；另支持 `WORKER_MODULE = 2` 标记、`SSE_CONNECT = 12`（`SSE_WITH_CREDENTIALS_FLAG = 1`，响应类型 `SSE_OPEN = 9`..`SSE_CLOSED = 12`）与流式全双工资源命令 `WS_CONNECT = 9` / `WS_SEND = 10`（`WS_BINARY_FLAG = 1`）/ `WS_CLOSE = 11`（`WS_HAS_CODE_FLAG = 2`）与响应类型 `WS_OPEN = 3`..`WS_CLOSED = 8`（仅终态 `WS_CLOSED` / `SSE_CLOSED` 释放宿主资源票据，不向 C++ 桥或 ABI 引入 WebSocket 或 EventSource 成员路由）。View 生命周期和释放函数构成契约，不传 Rust Vec/Arc 布局。
- `nr_engine_profile_create` 登记同步 Cookie 读写回调（`ReadCookies` 与 `WriteCookies`）。宿主通过共享引用保证不透明 Cookie 表地址在引擎会话销毁前有效；引擎不解引用该地址。读取按 URL 返回脚本可见 UTF-8 数据，宿主在调用输出 sink 前释放表锁，sink 只在本次调用中复制数据；写入同步借用 `(url, line)` UTF-8 跨度，由宿主按脚本规则（拦截 `HttpOnly` 与控制字符、按可信来源处理 `Secure`）更新 Cookie 表并在解锁后记录诊断日志。两者均不得调用 JS/Python 或触发 loader。

## 模块加载与求值

Rust [document/modules](../../src/rust/bindings/src/document/modules/mod.rs) 按 Realm 保存模块映射、凭据、编译依赖和待完成票据。`fetch.rs` 负责请求和校验，`graph.rs` 仅判断依赖图能否提交求值，`bridge.rs` 接收引擎回报。图就绪不代表顶层 `await` 已完成。

编译时 `LoadStep.result.handle` 携带凭据标记。V8 将最终 URL 和该标记作为宿主选项，用于动态导入时回传，并使相同配置的内联脚本可复用编译缓存。模块身份仍由 Rust 的 Realm 内映射决定。C++ 只保存 Realm 内的模块、JSON 值和编译异常句柄。静态和动态入口共用 V8 求值 Promise，不维护独立的 Promise 缓存。执行 JS 后重新确认 Context 身份，退役时释放对应的句柄容器。

## Engine 文本返回约定

Engine Sink 只在同步回调期间借出有效 UTF-8，字节由引擎持有，不跨 DLL 转移分配器所有权。结果中嵌入的 NUL 由长度保留；JS 孤立 UTF-16 代理由 V8 编码为 U+FFFD。Rust 接收端使用受检验证后复制，非法 UTF-8 报内部协议失败，不在 C ABI 回调中 unwind。C++ 直接将编码结果写入所属 DLL 的 std::string，调用方完成复制后才释放。

同步 owner 调用的单消费者完成通道仅在 Rust Host 内部传递 String 所有权，不改变 Engine C ABI。异步 Operation 仍保存不可变 Slot，多等待者可重复读取；超时或关闭通过相同票据移除待交付者，迟到结果只释放。

## Trace 与诊断日志

`TraceControl` 借出 Rust 记录器持有的只读槽位和探针掩码，随会话释放。`filtered` 的第 8–13 位按 `TraceProperty::Kind` 指定需要栈顶位置的探针。`TraceInput`、`TraceProperty`、栈帧和键值切片只在同步记录时有效。详细模式下，V8 提供执行帧与可选的具名调用帧，行列从 1 开始，0 表示未知。其他风格按掩码提供栈顶位置，供 Rust 关联赋值探针。

跨事件关联只保留位置、身份和属性名副本。`TraceInput.flags` 的第 4 位表示属性名被截断，此时不参与关联。第 5 位表示已确认不存在的 GET。Host 根据 Browser 的输出目标确定是否只写文本。仅文本时，Rust 在编码前跳过已识别的内部探针。启用 JSONL 时保留探针并标明来源，控制台在格式化时跳过它们。Host 在返回前复制字节，日志线程只处理普通数据。

`LogSink` 的 `level` 为 0 时传递显式 Web API Trace（空帧表示记录失败），1–4 为文本诊断，5/6 为自动 TRACE/DEBUG 的 UTF-8 JSON 记录 `{name, fields}`，7/8 只查询相应级别是否开启（`text=null, len=0`），不发布记录。

Rust 在字段转换前查询日志级别。查询不执行 JS 或 Python，也不获取 owner 状态锁。Host 校验记录、附加线程信息并应用过滤与长度限制。`LogContext` 记录发布失败，后续 `stats`、`flush` 和 `close` 可以看到错误。

## 修改 ABI 时

1. 先证明现有结构或通用计划不足，避免为单个 Web API 增加字段/函数。
2. 同步修改 C++ 声明、Rust 镜像、调用方、所有权说明、版本号和布局/行为测试。不得让两侧静默采用不同结构版本。
3. 用 `python tools/check_layout.py` 和受影响的 C++/Rust 测试验证；跨 DLL ownership 变化还需跑完整 `tools/verify.ps1` 及 wheel audit。
4. 更新本文件和调用方文档，并记录兼容性策略。当前原则是不保留未明确批准的旧 ABI fallback。

内部 ABI 不是 Python 公共 API。用户不应构造 Runtime 指针、手动调用 `nr_*` 或保留跨调用的借用指针。
