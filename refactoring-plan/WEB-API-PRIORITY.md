# Web API 开发优先级

本文是当前 Web API 建设的执行顺序。统计来自当前 IDL 154 和 145 绑定计划，不把接口暴露、原型反射、V8 内建或占位返回当作行为实现。

## 当前基线

使用以下命令重新生成统计：

    python -m tools.idl.audit --archive idls/145.0.7632.162.zip --output build/web-api-priority/145.json
    python -m tools.idl.audit --archive idls/154.0.8030.0.zip --output build/web-api-priority/154.json

154.0.8030.0 的当前统计：

| 项目 | 数量 |
| --- | ---: |
| 接口 | 917 |
| 安装成员 | 11,093 |
| 调用槽 | 9,723 |
| 动作记录 | 13,886 |
| 可归为真实默认行为的动作 | 739 |
| 普通占位 | 8,102 |
| Promise 占位 | 394 |
| 非法构造限制 | 550 |
| 反射记录 | 4,073 |
| V8 内建、别名和全局引用 | 95 |

真实默认行为 739 条由以下能力组成：

| 能力 | 数量 | 主要职责 |
| --- | ---: | --- |
| rust_service | 307 | DOM、文档、加载、样式和运行时服务调用 |
| rust_data | 208 | URL、Request、Response、Blob、XHR 等数据读取和转换 |
| rust_effect | 97 | 事件、定时器、AbortSignal、消息和生命周期效果 |
| v8_builtin | 67 | 已验证的 V8/JavaScript 内建能力 |
| rust_value | 34 | 环境值、常量和简单类型返回 |
| environment | 22 | Browser/Profile 环境值 |
| rust_dictionary | 4 | 字典参数和配置结构 |

145.0.7632.162 的统计是 896 个接口、10,761 个安装成员、9,370 个调用槽、13,477 个动作记录和 733 条真实默认行为。普通占位 7,772 条，Promise 占位 394 条，非法构造限制 528 条。

739 条行为记录只用于衡量当前链接结果，不能解释成“实现了 739 个完整 API”。一个接口的 getter、setter、方法、构造器和继承成员分别计数；一个接口仍可能同时包含已实现成员和占位成员。

## 选择顺序

优先级由四个因素决定：页面加载是否依赖、调用频率、能否复用现有 Rust 状态、是否能用本地 Chrome fixture 稳定验收。新增普通成员应优先走现有 Rust capability 和通用绑定，不为单个成员增加 C++ switch 或 Python 默认回调。

### P0：页面基本闭环

目标是让常见页面脚本可以完成 DOM 查询、修改、导航状态读取和基本表单操作。

1. Document、Node、Element 的高频缺口：createElement、文本和属性操作、append/insert/remove/replace、clone、parent/children、querySelector/querySelectorAll、getElementById、classList、dataset、innerHTML/textContent。
2. Window、Location、Navigator 的高频缺口：location 读写、origin、href、pathname、search、hash、history 基本读取、语言和 userAgent 一致性。
3. HTMLElement、HTMLInputElement、HTMLTextAreaElement、HTMLSelectElement、HTMLButtonElement：value、checked、selected、disabled、name、form 关联和已接入的状态伪类。
4. document.cookie 的读写、HttpOnly 过滤、当前文档 URL 查询和 Cookie 事件记录。

154 当前已有 Window 34 条、Document 41 条、Node 25 条、Element 42 条、HTMLInputElement 22 条和 Navigator 11 条真实成员；仍有大量占位，因此 P0 不是重写这些类，而是补齐最常用的缺口并合并重复路径。

验收重点：本地页面的创建、查询、移动、删除、重插、表单状态修改、导航替换、旧 Realm 失效和跨 Realm 包装器身份。每个新增成员至少有一个正常结果和一个非法接收者或关闭后的失败结果。

### P1：脚本运行时与异步基础

目标是让应用框架的初始化和异步控制流稳定运行。

1. Performance：补齐 performance.now、timeOrigin 已有实现周围的常用读取，明确 navigation/resource/timing 等未实现项继续占位。
2. EventTarget、CustomEvent、AbortController/AbortSignal：补齐事件属性、reason、timeout/any、throwIfAborted 和取消后的资源释放。
3. Promise 返回成员：优先补齐已有 Rust 服务可以直接兑现的 Promise，不把占位 Promise 当成完成；失败、取消、关闭和迟到结果必须有明确结果。
4. 动态 classic script：补齐插入脚本、async/defer 的边界，以及脚本错误和文档替换后的取消。
5. 模块脚本和动态 `import()` 已支持模块图、Import Map、JSON 模块、顶层 `await`、失败传播和文档取消。[功能边界](../docs/FEATURES.md)及[模块 ABI](../docs/development/ABI.md)记录当前范围。

当前 EventTarget、MutationObserver、定时器和 AbortSignal 已有 Rust 入口，后续工作应围绕缺口和生命周期边界，而不是重新建立调度器。

#### 模块脚本整改 M1–M8（已完成）

| 批次 | 交付 |
| --- | --- |
| M1 | 将 V8 模块句柄归入 Realm 的独占容器。执行 JS 后检查 Context 身份，覆盖模块移除自身 iframe。 |
| M2 | 从引用模块继承凭据模式。外链脚本按响应字节检查摘要，覆盖正确、错误摘要和跨源动态导入。 |
| M3 | 静态与动态路径统一调用 V8 求值，依赖处于顶层等待时也使用引擎返回的 Promise。 |
| M4 | data URL 去除片段后先百分号解码，再按需使用与 atob 共用的 Base64 解码逻辑。 |
| M5 | Rust [模块目录](../src/rust/bindings/src/document/modules/)分离编排、依赖图、请求和引擎回报。 |
| M6 | 完成后移除调度记录。图检查改用迭代遍历，缓存完整编译成功的图，调度唤醒仅查询就绪队列。 |
| M7 | 使用显式信号协调等待和加载。macOS 退出命令异常时仍执行进程终止与等待。 |
| M8 | 使用 `build/runtime-ninja` 增量构建。Rust 73 项、原生 3 组、SDK 2 组、Python 3.15 的 65 项测试通过，PyO3 审计通过。 |

本机 Chrome 145.0.7632.162、154.0.8030.0 分别与 Python 3.15 串行对照，两组均通过 19/19。验收记录存放在本地 `build/m1-m8/`，最终对照见 `final-chrome-315/`。

Python 3.15 运行 10 个页面、30 次文档加载和 300 个 iframe 求值中自移除，覆盖导航和关闭时仍未结束的顶层等待。macOS 退出异常在 Windows 上模拟了命令超时和缺失，尚未进行 macOS 真机测试。

**模块专项耗时**（毫秒，越低越好）。同机以 `d8e5cc3` 为基线，旧、新、新、旧依次启动独立进程，每进程预热一次后测五轮。表中是每个版本十轮耗时的中位数，包含执行和等待完成，不包含建页。仅代表本地模块负载。

| 负载 | 3.15 原版 | 3.15 修复后 |
| --- | ---: | ---: |
| 80 个依赖的同一模块导入 1,000 次 | 66.01 | 45.15 |
| 顺序插入并移除相同源码的内联模块 2,000 次 | 89.19 | 82.06 |

V8 将宿主选项计入编译缓存匹配。每次编译都传唯一模块 ID 会让相同源码失去复用机会，因此只传最终 URL 和凭据标记。在 Python 3.15 下交替检查八次不同凭据配置，确认缓存命中不改变跨源结果。

### P2：网络数据与表单提交

目标是覆盖登录、API 请求和常见前端数据封装。

1. FormData：构造、append/set/delete/get/getAll/has、键值迭代、Blob/File 条目和 Request body 交付。
2. Request/Response：补齐仍占位的 body、clone、redirect、responseURL、headers 和错误状态；保持一次性正文和跨 Realm 身份。
3. XMLHttpRequest：补齐当前 5 个占位成员，重点是 responseType、事件顺序、timeout、abort 和关闭期间迟到结果。
4. Fetch：补齐 RequestInit 常用字段和非流式响应边界；Streams、同步 XHR 等继续明确占位。
5. WebSocket：先实现 HTTP/1.1 握手、open/message/error/close 顺序和关闭竞态，复用现有 Rust Transport；不先承诺完整扩展协商。

当前 URL、URLSearchParams、Headers、Blob、File、Request、Response、XHR、Fetch 已有较多 Rust 行为，P2 以收尾和组合验证为主。FormData 是当前网络闭环中最明显的常用缺口。

### P3：集合、消息和 Worker

目标是让复杂应用的集合、跨 Realm 通信和 Worker 初始化可用。

1. NodeList、HTMLCollection、DOMTokenList、NamedNodeMap 和 FileList：明确静态集合与活集合，保持节点移动、属性修改和跨 Realm wrapper 身份。
2. MessagePort/MessageChannel：继续收敛转移、关闭、队列保留和 event.source 行为。
3. DedicatedWorker：补齐 Worker fetch、经典 importScripts、脚本失败状态和父页面关闭期间的等待；module Worker、SharedWorker、ServiceWorker 分开排期。
4. structuredClone：补齐 Transferable 失败原子性、MessagePort 重复转移和跨 Realm 结果身份。
5. BroadcastChannel：只有在执行组和来源身份规则稳定后再实现，不能用页面间 Python 共享对象代替。

当前 Worker、MessageChannel、MessagePort 和 structured clone 已有 Rust 基础，P3 重点是缺口与生命周期，而不是重新设计 owner 调度。

### P4：CSS、几何和 Canvas/SVG

目标是支撑常见组件库的尺寸、样式和简单绘图需求。

1. CSSStyleDeclaration、CSSStyleSheet、CSS.supports：补齐常用属性、规则编辑、var/calc 失效和 ShadowRoot 边界。
2. DOMRect、DOMMatrix、getClientRects、getBoundingClientRect、offset/client/scroll：统一布局快照和变换矩阵，避免 Python 与 Rust 双重计算。
3. CanvasRenderingContext2D：先补渐变、路径矩形、颜色、尺寸重置和常用状态属性；文字、图片、WebGL 另列范围。
4. SVG 基础几何：SVGPoint、SVGMatrix、SVGRect、viewBox 和已验证的 getCTM/getBBox 子集。
5. ResizeObserver、IntersectionObserver：依赖稳定布局失效和微任务交付后再实现，不能先返回固定几何值。

154 当前 CanvasRenderingContext2D 有 10 条真实成员但仍有 90 条普通占位；DOMMatrix 有 60 条占位；这批工作要按可验证子集推进，不宣称完整渲染兼容。

### P5：Shadow DOM、Custom Elements 和高级表单

目标是支持需要组件封装的页面，但会引入新的树边界和生命周期复杂度。

1. ShadowRoot、attachShadow、slot、事件重定向和 composedPath。
2. CustomElementRegistry、customElements.define/get/whenDefined、升级时机和构造异常。
3. FormDataEvent、ValidityState、约束验证、表单提交和 label/default action。
4. CSSStyleSheet 构造样式表与 adoptedStyleSheets，在样式所有权稳定后实现。

这批不能通过把 Shadow DOM 当作普通 light DOM 节点解决。必须先固定树边界、事件路径和样式继承的 Rust 数据模型。

### P6：低优先级和高成本领域

以下接口不阻塞大多数页面加载，应在常用 API 稳定后按真实需求立项：

- WebGL/WebGL2：154 当前约 378 个动作记录几乎全部占位，需独立图形后端和资源生命周期，不能用 Canvas 矩形占位冒充。
- HTMLMediaElement、AudioContext、MediaSource、WebRTC：涉及设备、时钟、编解码和线程模型，暂不列入普通页面闭环。
- WebGPU、XR、SpeechRecognition、RTCPeerConnection：依赖外部设备或复杂协议，保持占位并记录限制。
- SharedWorker、ServiceWorker、完整 WebTransport、完整 Streams、WebCodecs：等待网络和 Worker 基础稳定后另行评估。

## 第一轮实施批次

接下来不按 IDL 文件顺序实现，而按可交付闭环推进：

| 批次 | 范围 | 主要结果 |
| --- | --- | --- |
| WAPI-0 | 生成当前 145/154 覆盖报告和常用接口缺口清单 | 固定统计，避免把反射当行为 |
| WAPI-1 | Document/Node/Element/Window/Location 高频缺口 | DOM 查询、修改、导航状态和关闭失效 |
| WAPI-2 | 表单值状态与 Cookie | input/textarea/select/button、document.cookie、状态伪类 |
| WAPI-3 | Performance、Abort、Promise 成员和动态 classic script | 初始化与取消生命周期闭环 |
| WAPI-4 | FormData、Request/Response、XHR 缺口 | 常见 API 请求与表单提交 |
| WAPI-5 | Worker/MessagePort/集合收尾 | 跨 Realm、转移和 Worker 生命周期 |
| WAPI-6 | CSSOM、几何、Canvas/SVG 子集 | 组件布局和基础绘图 |
| WAPI-7 | Shadow DOM、Custom Elements、高级表单 | 组件页面闭环 |
| WAPI-8 | WebSocket、WebGL、媒体和高级协议按需求单独立项 | 不把高成本领域混进常用 API 批次 |

每个批次先从当前覆盖报告选出具体成员，再在 Rust 所属模块完成状态、参数转换和错误；只有需要 V8 身份、回调或特殊内部槽位时才修改通用 C++ adapter。完成后更新覆盖报告和功能限制文档，运行受影响 Python/Rust 测试及同版本 Chrome fixture。

## 不纳入默认目标

本计划不承诺一次实现全部 IDL，也不把占位成员改成静默成功。未实现成员继续保留反射形状、返回 undefined 或兑现 undefined 的 Promise，并输出已有提醒；非法接收者、参数错误、真实实现错误和执行终止继续按原语义传播。


## 帧调度与布局观察者：280be7f 审查整改 M1–M12（已完成）

本批以 51158b8 为改动前基线。未新增公开接口，不改变 IDL 暴露与 Python API。对应 [Rust 观察者](../src/rust/web/src/runtime/layout_observers/)、[帧执行](../src/rust/bindings/src/runtime/frames.rs)、[Chrome 对照页](../tests/chrome/observers.py)。

| 项目 | 实施与验证范围 |
| --- | --- |
| M1 | ResizeObserver 按登记项暂存尺寸，交付前复查。前一个回调断开另一个观察者后，旧批次不再调用它。 |
| M2 | IntersectionObserver 取消订阅同步移除待发记录，takeRecords 与回调消费同一份记录。互相取消只比较通知数量。 |
| M3 | 首次立即采样，后续按上次采样时间节流，极大 delay 做有界时钟换算，保留 getter 的原值。 |
| M4 | trackVisibility 比较可见性变化，结合 CSS 可见性和祖先透明度；不覆盖完整合成器遮挡。 |
| M5 | 以排序后的阈值计算索引。Chrome 145/154 在 ratio=0.5、threshold=0.9 时均报告 isIntersecting=false；保留零面积和边界接触测试。 |
| M6 | 按目标文档和嵌套视口的祖先文档记录布局版本；收养、样式表、节点插入和 Realm 退役触发失效。父页面观察子页宽度，不依赖父页面另一次修改。 |
| M7 | 中断当前帧时丢弃未执行 ID 和未交付样本，保留下一帧。原生测试用 TerminateExecution 和弱句柄检查 GC 及恢复。 |
| M8 | 分开 Web 几何与订阅、IDL 与对象身份、Rust 帧游标。覆盖率审计直接检查新模块路径。 |
| M9 | FrameStep 只发动作及检查点，记录由独立 DataReply 持有。C++ 在回调创建 Realm 执行，提前退出时仅回收未包装的新对象。 |
| M10 | rAF 取消用存活 ID 集合和几何压缩，避免逐次扫描队列；ID 回绕时清理旧槽。 |
| M11 | 按 Realm 分组，查找下一次唤醒只检查依赖文档版本和缓存截止时间，不遍历全部目标。 |
| M12 | 无布局变化且未到采样时间时跳过计算。创建顺序由有序表维护，阈值只在配置时排序，按需生成 Entry，复用祖先路径。 |

增量验收：Rust 81 项、原生 3 组、SDK 2 组通过。相同 cp311-abi3 wheel 在 CPython 3.11 和 3.15 各 77 项通过，PyO3 审计通过。本机 Chrome 145.0.7632.162、154.0.8030.0 各 40/40（含两种 Python）；新增观察者场景在修改前失败，修改后通过。

### 局部性能复测

Windows、CPython 3.15、单页，改动前 → 改动后。分别按旧、新、新、旧启动独立进程，每个进程每档五次，报告每版十次样本的中位数。取消阶段由同一段 JS 内的 performance.now() 计时，不含创建成本。

| 回调数 | 登记（ms） | 取消（ms） |
| ---: | ---: | ---: |
| 500 | 0.20 → 0.25 | 0.40 → 0.30 |
| 2,000 | 1.00 → 1.00 | 3.30 → 1.15 |
| 4,000 | 2.10 → 1.90 | 10.85 → 2.40 |
| 8,000 | 3.70 → 3.70 | 39.05 → 4.55 |
| 16,000 | 7.25 → 6.90 | 144.80 → 9.25 |

同一目标、不同 ResizeObserver 数量，初次交付后保持布局不变，连续 16 帧，核验未重复通知且再次改变宽度后全部收到更新。使用 QueryProcessCycleTime 测整个进程（含等待与宿主开销），不是线程 CPU 时间。墙钟受帧节拍和系统调度影响，不能外推为整页吞吐增益。

| 观察者数 | 百万 CPU 周期 | 墙钟（ms） |
| ---: | ---: | ---: |
| 0 | 13.87 → 12.61 | 480.5 → 474.3 |
| 500 | 21.88 → 13.30 | 470.8 → 480.7 |
| 2000 | 44.45 → 13.92 | 464.6 → 467.3 |

本地复测脚本与原始数据：`build/abi3/m1m12/`；构建、双端验证、审计和对照日志：`build/abi3/m1m12-*.log`。
