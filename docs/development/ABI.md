# 原生 ABI 与所有权

pyv8c 有公开 SDK ABI 和仅供 Engine 内部使用的桥接 ABI。ABI 是跨 DLL 边界，不是新增 Web API 的路由表；普通成员的操作槽由 Rust bindings linker 在计划中建立。

## 接口范围

| 用途 | 声明 | 规则 |
| --- | --- | --- |
| Python/Rust Host SDK | [host_abi.h](../../src/abi/host_abi.h) | nr_* 导出；Host ABI 版本当前为 16。Browser/Profile/Page 与操作票据在 Rust SDK 管理。 |
| 资源提交视图 | [resource_abi.h](../../src/abi/resource_abi.h) | 只传请求数据和受控 hook 回调；URL/header/body view 按声明借用。 |
| Engine 内部 C ABI | [host.h](../../src/abi/host.h) | 内部版本 `0x4e520017`。`nr_engine_profile_create` 和 `nr_engine_profile_destroy` 在引擎 DLL 内配对分配与释放不透明句柄，登记同步 Cookie 读写与 `FetchResource`（供 Worker 同步脚本导入，轮询退出标记并可取消）回调；`nr_engine_profile_storage_load` 与 `nr_engine_profile_storage_export` 仅在 Rust 内导入/导出 Profile 级 `localStorage` UTF-16 JSON 快照（导出前已释放全部锁）。`nr_engine_create` 只在调用期间借用该句柄，页面与 Worker 会话在 Rust 内取得共享引用。每个 Engine 创建参数包含执行体 ID、入口 URL 及 owner 唤醒回调；页面使用 ID 0。源码和 URL 在调用中借用；唤醒及日志回调上下文由 Host 持有至 `nr_engine_destroy` 返回，日志 sink 只把普通 UTF-8 数据发布进 Browser 进程内日志队列，不调用 JS/Python。`nr_engine_eval` 通过 `mode` 选择结果转换：`0=Discard`、`1=ToString`、`2=Boolean`（返回 `"1"`/`"0"`）、`3=JSON.stringify`、`4=WorkerEntry`（顶层未捕获 JS 异常经 `ReportError` 派发并上报）。`nr_engine_promise` 以操作票据保留、读取或撤销当前文档中的异步执行结果。读取未兑现的 Promise 返回状态 3，完成和撤销都会移除句柄，提交新文档时清除旧句柄。`nr_engine_selector_matches` 在不进入 V8、不创建活节点包装器的前提下查询当前文档选择器，返回 `1`/`0`/`-1`（错误经 `sink` 借出）。`nr_engine_input` 在 owner 线程转发结构化 JSON 输入命令（`position`/`move`/`down`/`up`）至 Rust `bindings_input` 并通过既有 `Effect::Commands` / `RunCommands` 执行事件序列。Trace 配置带模式，首次文档提交前生效；Web API Trace 记录在 owner 上编码后借用日志 sink 交给 Browser writer，sink 返回是否已发布，不能把 V8 Handle 或计划内指针传出调用。导航提交携带从发起到提交的单调耗时（纳秒）。`nr_engine_task_wait` 返回距下个截止时间的纳秒数，`UINT64_MAX` 代表无任务，`UINT64_MAX - 1` 表示 owner 需提取资源命令，`UINT64_MAX - 2` 为一次性顶层加载完成通知，`UINT64_MAX - 3` 要求 owner 有序退出，`UINT64_MAX - 4` 为一次性顶层 `DOMContentLoaded` 完成通知。`nr_engine_task_run` 在 owner 上最多执行一个到期任务。`nr_engine_commit` 成功时通过既有 `sink` 同步借出已提交文档的 UTF-8 JSON `{"url","origin"}`。 |
| IDL Binding Plan | [bridge.h](../../src/abi/bridge.h) | 内部计划版本 19。SameObject 与 Promise 同时声明时，在接收者的私有槽保留 Promise。一次性 Callback 由 Rust 决定实参位置、参数和任务票据；V8 只在目标 Context 保管函数，调用前取出，未执行的随 Context 释放。`Interface` 为 56 字节。构造槽与实例调用槽 `call_slot` 各自独立，后者只引用已有方法。延迟安装、内建错误原型、`NonMasking` 和实例标志各占一字节。实例标志控制不可检测性和安全检查。参数标志区分有限单精度、有限双精度、无限制数值、宽松字典转换、可变视图（`MutableView = 2048`）、视图捕获（`CaptureView = 4096`）与内部槽视图回读（`ReadInternalView = 8192`），`Parameter::Kind` 末尾支持 `ArrayIndexOrText` 与通用 `Overloads`/`Overload` 多重载分派。`ShapeIn` 包含 `Positional` 以及通用注册/构造输入形状（`RegisterClass`/`SuperConstruct`/`RegistryText`/`RegistryLookup`/`RegistryNode`），`ServiceReply` 末尾携带 `reactions` 标记供 Rust 通知排干自定义元素反应队列。Window 和 DedicatedWorker 选择独立的全局接口表，Realm 服务调用携带非零 Realm ID，非全局接收者传 0。`LoadStep`（保持 112 字节、`result` 偏移 48）新增 `CompileModule`/`EvaluateModule`/`SettleImport` 动作；新增 `ModuleAttr`（32 字节）、`ModuleRequestInput`（40 字节）与 `bindings_module_compiled`/`bindings_module_dep`/`bindings_module_meta_url`/`bindings_module_resolve`/`bindings_dynamic_import` 五个通用模块桥接入口。动态导入通过 V8 宿主选项传递来源 URL 和 Rust 生成的凭据标记。模块图、Import Map、MIME 与生命周期归 Rust 拥有，C++ 仅持有 V8 `Module` 句柄并在 Realm 退役与会话析构时释放。公开 `host_abi.h`（16）、内部 `host.h`（`0x4e520017`）与 `engine_resources.h` 保持不变。接口行给出延迟安装资格、内建原型及按操作区分的索引/具名属性策略，Service、Data、Effect 槽按起点和数量引用同一份只读参数表，回调输入类型在链接阶段确定。最少实参数、单例缓存位置和 Promise 返回契约分别存放。 |
| Trace 快照 | [trace.h](../../src/abi/trace.h) | `TraceControl`（24 字节）借出 Rust 记录器持有的只读绑定槽与探针掩码，切换开关不重建，随会话释放。槽低四位选择调用目标，高四位标记仅采集异常；探针低六位选择操作，最高位请求同步借用键名进行过滤。`TraceInput`（200 字节，偏移 192 为可空的双帧指针，指向执行帧和可选具名调用帧；每个 `TraceFrame` 为 48 字节，行列从 1 开始，0 表示未知）、`TraceProperty` 和键值切片仅在同步记录时借用。`TraceValue`（40 字节）的 object 槽对原生对象表示已有 ID，对数组和视图表示长度。V8 只在详细模式读取栈位置。Rust 在 owner 上完成脱敏和编码，Host sink 在返回前复制编码字节；日志线程出队后解码并渲染，不跨线程持有 V8 引用。可选接口探针掩码由 Rust 记录器持有，建页后只读，关闭时释放。 |
| 数据对象 | [data.h](../../src/abi/data.h) | `Route::Data` 的 `Slot.first/count` 引用参数树顶层连续区间，`required` 是最低参数数。`DataArg` 描述输入片段（含 `Serialized` 结构化克隆字节，`Missing` 载荷 `1` 区分显式 `undefined` 与省略实参），`DataItem`（32 字节）、`DataField`（40 字节，支持数值/布尔/原生对象普通记录字段）与 `Iteration`（72 字节，含 `objects[2]`）支持字符串/原生对象混合返回与迭代，`DataReply`（56 字节）描述返回值（含 `Objects`、`Items`、`Record`、`Retained`、`BindView`、`ObjectView`、`Serialized`、`WriteView`、`Observable` 可观察数组、`RunScripts` 同步脚本游标并经 `bindings_next_script` 拉取执行、`ScheduleCallback`/`CancelCallback` 通用 Context 回调表、`FrozenNumbers`/`FrozenObjects` 冻结数组返回）及按 `brand` 选择视图类型的 `Bytes`，以及需要释放的原生存储（经 `bindings_data_drop` 释放）；`DataReply::Bind` 在输入捕获 `Callable` 时写入 `ObserverCallbackKey`，`DataReply::Objects` 在 `related != 0` 时对每个元素执行 `RetainRelated`；补充 `bindings_drain_links` 与 `bindings_observable_sync` 同步对象图边与可观察数组写入。数组代理只传槽位、接收者、键、描述符和单项输入，Rust 返回拒绝、异常或提交后的长度；`Settle` 支持异步兑现 `Json` 与 `Boolean`。 |
| V8 effects | [effects.h](../../src/abi/effects.h) | Rust 决定事件路径、监听器顺序、回调检查点、观察记录 ID 批次、微任务事件（`bindings_microtask_event`）、动作续体（`bindings_effect_continue`）、输入命令执行（`bindings_input`）、帧步进（`Task.frame` 复用 24 字节尾部填充，`FrameStep` 40 字节，含 Rust 下发的检查点标志，观察记录由独立的 `DataReply` 持有至本步结束；调用方在成功包装后移交身份，提前退出仅释放尚未消费的新对象；帧结束显式传递完成状态及 `bindings_frame_step`/`bindings_frame_end`/`bindings_discard_frame_callback` 通用帧执行入口）及任务选择，C++ 执行 V8 操作。自定义元素定义与反应排干通过通用注册入口（`bindings_default_registry`/`bindings_define_begin`/`bindings_define_commit`/`bindings_super_construct`/`bindings_construct_fallback`/`bindings_begin_reactions`/`bindings_drain_reaction`/`bindings_reaction_result`/`bindings_end_reactions`）和 `ReactionStep`（184 字节，`links` 偏移 120，含通用 `DispatchEvent` 步进用于节点移除时的同步 `blur`/`focusout`）完成，原型与构造器属性名、读取条件、参数形态由 Rust 下发，嵌套回调使用独立的反应批次，C++ 不硬编码 Web API 名称或成员路由。`Effect::StoreDetail` 写回内部槽位；`Effect::handler` 为 `uint8_t`（`0` 普通监听、`1` 常规 handler、`2` 五参数错误 handler）；`bindings_script_error` / `bindings_error_details` / `bindings_finish_error_event` 在脚本或任务未捕获异常时借用错误元数据创建、派发并按 `defaultPrevented` 向父执行体转发事件（`currentScript` 在派发后由 `ScriptScope` 恢复）。内部 Engine ABI（`host.h`）为 `0x4e520017`，公开 Host SDK ABI（`host_abi.h`）保持版本 `16` 不变。 |

Rust 镜像位于 src/rust/sdk/、src/rust/host-client/、src/rust/bindings/ 等对应组件。tools/check_layout.py 审查正式源码边界和独立 crate 的依赖图；跨语言结构的 size、alignment 与关键 offset 由 C++ static_assert 和对应 Rust/ABI 编译测试锁定。

## 内存和线程

- C ABI 输入 view 只在同步调用期间借用，除非契约明确转移所有权。异步提交需要复制普通数据或取得明确所有权，不能保留调用方栈指针。
- `ServiceInput` 中的 UTF-16 由本次 C++ 调用帧持有，节点只传包装器 ID。转换可能重入 JS，不能在转换期间持有 Rust 的树借用。Rust 按计划重新校验标签与对象归属。返回文本在下次服务调用前复制到 V8，构造或抛出对象时由包装器接管句柄。
- `nr_engine_catalog_idl` 一次校验输入并返回版本和可覆盖槽位，字节仅在 sink 内有效。Host 按 Browser 保存只读目录，首次按名查询时构造索引。环境覆盖在 Profile 冻结时已生效，`fixed` 与 `callback` 同为空仅标记 Trace 来源，由 Rust 校验所属槽位；实际读取仍走原生 getter。
- `Slot.access` 标明普通调用、同源限定和允许跨源调用。`bindings_remote_keys` 按接口借出只读的 `RemoteProperty` 数组，随绑定计划销毁。`bindings_remote` 按操作、目标 Realm 和属性返回一条 32 字节描述，拒绝时不输出任何目标数据。V8 函数模板仅保存槽位，在调用方 Context 中物化，实际接收者每次重验。`bindings_access_error` 将异常句柄交给调用方包装器。`bindings_service` 对需要转换实参的受保护操作额外传递发起调用的 Realm ID，Rust 据此复核导航权限。
- `bindings_index` 和 `bindings_named` 在 `read=false` 时只查询存在性及访问异常。`bindings_set_named` 复用 `ServiceInput` 与 `ServiceReply`。`AllKeys` 允许新建属性，其他写入先查询名称是否受支持。转换完成后提交名称和 UTF-16、null 或表示删除的 `Missing`。Rust 在转换后重新检查有效性，处理写入、异常和观察者引用边。
- `ServiceReply.links` 是 Rust 会话借出的 `ObjectLink` 数组，下一次服务或集合查询前由 C++ 同步消费，不跨回调保留。Rust 选择节点所属分组、集合根和同一对象关系，V8 以堆内引用实现。静态列表按「列表、组件根」统计成员数，移动时只增量发送首个成员的 `Retain` 和最后一个成员的 `Release`，先保活新根再断开旧边。GC 弱回调只释放句柄，不重写待消费的边。
- `ServiceReply::Strings` 使用 UTF-16 码元：数量、各字符串的长度均为两个码元（低字在前），每段长度后紧随原文。键枚举直接构造数组，保留空串和孤立代理项。`Slot.cache == absent` 标记不可变接收者属性，V8 校验接收者后可从包装器私有槽取值。子窗口尺寸等动态值不使用这个缓存。
- `DataReply::ExternalBytes` 的 `size` 是 Rust 会话当前计入的外部容量；`ServiceReply.external_changed` 表示操作同时改变容量，消费完返回值后再读取当前总量。只有 Rust 借用结束后才能调用 V8 `ExternalMemoryAccounter::Increase`。弱回调不调用记账 API，GC 尾声仅按实际回收量执行 `Decrease`，关闭时先注销回调并清零余额。
- `bindings_mount` 关联 Realm ID、Window 包装器与文档。`bindings_event_path` 的路径和 `bindings_observer_batch` 的批次均为 Rust 借出的 ID 切片。C++ 在执行任何 JS 回调前将对应包装器保存为当前作用域内的 V8 Local，不跨回调持有切片或 Rust 借用。
- 调用 `ObjectLink` 的 `Create` 动作创建包装器。`Enqueue` 在共享队列的根 Context 发起通知微任务，`Notify` 复用已排队的通知。观察记录保留目标、兄弟和静态节点列表，不能提前释放被移除的节点。断开观察清除未取走的记录，不影响 JS 已取得的记录。
- `DataArg` 的文本长度按 UTF-16 码元计，字节长度按视图的有效范围计。所有可能触发 JS 的转换先结束，再借用缓冲区。Rust 不保留该指针。`DataReply.storage` 由 Rust 分配，C++ 的 `DataResult` 析构时调用 `bindings_data_drop`。返回的 JS 可写数据不会引用已释放的 Rust 内存。
- 读取票据和只读快照保存在 Rust 的 Realm 时间线。`bindings_begin_task` 每次只取一个任务，返回定时器 ID、resolver 票据和结果，或待执行的动作序列或截止信号。取走 resolver 后才进入 JS。中止与 Realm 退役清除未交付读取和对应的强引用。`bindings_next` 借出的 UTF-8 片段必须在调用迭代回调前转成 V8 字符串。
- `nr_engine_commit` 只安装文档快照。`bindings_begin_task` 选择目标 Realm 和任务，加载任务通过 `bindings_begin_load` / `bindings_load_step` / `bindings_end_load` 分步执行。独立的执行编号隔离嵌套调用。`LoadStep` 中源码、文件名和 DOM 关联只借用到下一次重入前，V8 在执行前完成转换。子 Context 挂载直接消费 Rust 预留的快照。`nr_engine_cancel_load` 中止本轮加载并清理对应脚本引用。
- `nr_engine_resources` 通过同步 sink 借出 `EngineResourceCommand`：请求类型、票据、字符串跨度、header 表和正文跨度；取消使用独立类型。它不再序列化请求元数据。sink 只分离普通数据，借用结束后才提交网络，不能重入引擎。
- `nr_engine_resource_complete` 在 owner 上借入 `EngineResourceResponse`。元数据仅在调用期间有效；正文使用 `EngineBuffer` 的不可变数据地址、长度、不透明 owner 和释放函数。Fetch/XHR 接收方通过清空输入的 buffer 取得所有权；失败、过期票据或无需保留的文档资源由调用方释放。保留的 Blob、切片和 clone 共享该快照，最后一次释放只调用分配 DLL 的释放函数。可写 JS ArrayBuffer 仍复制，不能直接共享可写内存。两个资源入口都不执行 JS。
- Engine 资源线协议定义在 `src/abi/engine_resources.h` 和 `engine_resources.rs`。Bytes/Header/Command/Buffer/Response 分别为 16/32/192/32/112 字节；Rust 镜像由两侧直接包含同一源文件。View 生命周期和释放函数构成契约，不传 Rust Vec/Arc 布局。公开 SDK 的 `resource_abi.h` 不受此内部协议调整影响。
- `DataReply.related` 按结果类型携带关联标记、需保活的对象 ID、缓存版本或 Actions 所属 Realm。`EffectCommand` 数组须在进入 V8 前复制；会随回调重入改变的事件序列由 `bindings_next_action` 逐步提供。每步都在 Rust 借用结束后才调用 JS。V8 在取走票据、信号完成或 Realm 退役时释放对应的根。
- `nr_engine_profile_create` 登记同步 Cookie 读写回调（`ReadCookies` 与 `WriteCookies`）。宿主通过共享引用保证不透明 Cookie 表地址在引擎会话销毁前有效；引擎不解引用该地址。读取按 URL 返回脚本可见 UTF-8 数据，宿主在调用输出 sink 前释放表锁，sink 只在本次调用中复制数据；写入同步借用 `(url, line)` UTF-8 跨度，由宿主按脚本规则（拦截 `HttpOnly` 与控制字符、按可信来源处理 `Secure`）更新 Cookie 表并在解锁后记录诊断日志。两者均不得调用 JS/Python 或触发 loader。
- `Delivery` 为 72 字节。`event.handle` 同时标识传输租约和事件对象；前者在 `bindings_finish_message` 归还，后者的 source 和 origin 跟随包装器释放。`Detail` 传递原值，`DetailSlot` 的 value 指定内部载荷槽；V8 不根据用户值形状选择分支。
- `LoadStep::RejectTypeError` 消费原 Realm 的 resolver。Rust 先取消旧票据，再按序返回动作，批末标记是否需要检查点。C++ 在栈允许时执行，导航提交前 Rust 重新检查文档和导航身份。
- `bindings_clone_step` 接收阶段、V8 事实标志和带长度的可选 UTF-8 错误信息，由 Rust 返回准入或异常。`bindings_clone_object` 生成接收端句柄。序列化过程暂存的句柄由当前调用管理，交给 `State::Wrap` 后由包装器接管。中途失败释放未交接的句柄，传输列表的原缓冲区只在接收结果创建成功后分离。
- `bindings_stub` 同步校验并记录占位调用。只有可构造接口返回新对象句柄，由调用方绑定到 V8 创建的实例，按普通包装器的弱回调释放。普通访问不保留参数和 JS 值。
- HostReply 数据属于产生它的 Runtime DLL。读取后必须通过 nr_reply_free() 恰好释放一次，不得用 Python、Rust 或另一个 CRT 的 allocator 释放。
- 回调参数及输出必须按长度读取，不能依赖 NUL 结尾。零长度 buffer 按结构契约处理。
- Runtime/Engine opaque pointer 必须在使用期间存活；close 后销毁，禁止与 destroy 并发访问。owner 检查不能修复悬空指针。
- [PyO3 回调表](../../src/rust/pyv8c/src/callbacks.rs)只在主解释器扩展内持有回调引用。显式覆盖、loader、interceptor 和异步完成通知的闭包持有不可复制的 CallbackId。调用时先附加解释器，在锁内取本地引用，解锁后才执行 Python 或格式化异常。闭包销毁时撤销 ID，在锁外释放引用，包含取消和提交失败。
- JS/V8 Handle、Context、Python object 不跨线程。跨线程只交付 bytes、字符串、ID、ticket、deadline 和取消通知。
- 宿主请求只发布一次完成结果。`Operation::result_ref` 在操作存活期间借用不可变响应，PyO3 和 SDK 在各自的返回边界复制；取消、超时或释放某个等待者不能移动其他等待者的结果。
- Rust panic 或 C++ exception 不得穿过 C ABI；JS exception 和 V8 termination 在 owner 执行边界转换与传播。

## 模块加载与求值

Rust [document/modules](../../src/rust/bindings/src/document/modules/mod.rs) 按 Realm 保存模块映射、凭据、编译依赖和待完成票据。`fetch.rs` 负责请求和校验，`graph.rs` 仅判断依赖图能否提交求值，`bridge.rs` 接收引擎回报。图就绪不代表顶层 `await` 已完成。

编译时 `LoadStep.result.handle` 携带凭据标记。V8 将最终 URL 和该标记作为宿主选项，用于动态导入时回传，并使相同配置的内联脚本可复用编译缓存。模块身份仍由 Rust 的 Realm 内映射决定。C++ 只保存 Realm 内的模块、JSON 值和编译异常句柄。静态和动态入口共用 V8 求值 Promise，不维护独立的 Promise 缓存。执行 JS 后重新确认 Context 身份，退役时释放对应的句柄容器。

## 修改 ABI 时

1. 先证明现有结构或通用计划不足，避免为单个 Web API 增加字段/函数。
2. 同步修改 C++ 声明、Rust 镜像、调用方、所有权说明、版本号和布局/行为测试。不得让两侧静默采用不同结构版本。
3. 用 python tools/check_layout.py 和受影响的 C++/Rust 测试验证；跨 DLL ownership 变化还需跑完整 tools/verify.ps1 及 wheel audit。
4. 更新本文件和调用方文档，并记录兼容性策略。当前原则是不保留未明确批准的旧 ABI fallback。

内部 ABI 不是 Python 公共 API。用户不应构造 Runtime 指针、手动调用 nr_* 或保留跨调用的借用指针。

## Engine 文本返回约定

Engine Sink 只在同步回调期间借出有效 UTF-8，字节由引擎持有，不跨 DLL 转移分配器所有权。结果中嵌入的 NUL 由长度保留；JS 孤立 UTF-16 代理由 V8 编码为 U+FFFD。Rust 接收端使用受检验证后复制，非法 UTF-8 报内部协议失败，不在 C ABI 回调中 unwind。C++ 直接将编码结果写入所属 DLL 的 std::string，调用方完成复制后才释放。

同步 owner 调用的单消费者完成通道仅在 Rust Host 内部传递 String 所有权，不改变 Engine C ABI。异步 Operation 仍保存不可变 Slot，多等待者可重复读取；超时或关闭通过相同票据移除待交付者，迟到结果只释放。


## 自动诊断日志回调

内部 Engine ABI 0x4e520017 沿用 0x4e520011 的 LogSink 消息约定，没有增加日志布局或新的 Web API opcode。level=0 为显式 Web API Trace（空帧通知记录器失败，进入日志错误状态），1–4 保留原文本诊断；5/6 为自动 TRACE/DEBUG 的 UTF-8 JSON 信封 {name, fields}，7/8 是对应级别的 enabled 查询，text=null、len=0，不发布记录。

Rust bindings 在字段转换前查询级别，再同步借出 JSON 字节。Host sink 校验信封、附加 Host 线程元数据，应用自动日志过滤与限长后交给现有 LogContext。只有普通数据跨过回调，缓冲区在返回后仍由 bindings 释放；LogContext 的 Arc 保活到 nr_engine_destroy 返回。查询不执行 JS/Python，不获取 owner 状态锁。发布错误由 LogContext 记为 automatic_failure，后续 stats/flush/close 可见，不因没有 Python 等待者而消失。
