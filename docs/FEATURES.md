# 功能范围与限制

本页按可使用的功能描述当前范围。V8 提供 JavaScript 语言内建，pyv8c 提供部分浏览器行为；IDL 能暴露的接口多于已实现的接口。未实现成员遵循[占位规则](ENVIRONMENT.md#未实现成员)，显式 Python 覆盖不计为默认能力。

## 文档与脚本

HTTP(S) 导航支持重定向、Cookie、HTML 解析、内联与外链经典脚本、阻塞脚本、defer、async 及动态插入脚本。脚本按解析插入点观察已挂载的 DOM；`goto()` 在顶层 load 回调结束后返回。支持 `document.currentScript`、`baseURI`、DOMContentLoaded、readyState 变化和加载事件属性。

iframe 支持初始空文档、srcdoc、HTTP(S) 导航、窗口关系、窗口代理身份及同源访问检查。移除或替换会使旧文档的任务和请求失效。每棵页面树最多 1,000 个 iframe、嵌套 32 层。

跨源父子窗口可以读取 `window`、`self`、`frames`、`top`、`parent`、`length`、`closed`、`opener`，按索引或 iframe 名称访问子窗口，并通过 `postMessage` 通信。跨源 `contentDocument` 和 `frameElement` 返回 `null`。访问目标窗口的 `document`、`name` 或读取 `location.href` 会抛出 `SecurityError`。属性查询、描述符和枚举遵循独立的跨源访问规则。

父窗口可用 `child.location = url`、`child.location.href = url` 或 `child.location.replace(url)` 导航后代 iframe，支持 HTTP(S)，相对地址按发起文档解析。同一活动文档的 `window.location` 和 `document.location` 指向同一对象，离线文档的 `location` 为 `null`。替换文档后，已保存的窗口代理按新来源检查权限，旧 Location 不能导航新文档。尚未实现顶层脚本导航、用户激活授权、会话历史和独立浏览器窗口管理。嵌入窗口上的 `focus()`、`blur()` 和 `close()` 不会切换系统焦点或关闭页面。

HTML 完整缓冲后解析，不支持流式分词、`document.write`、模块图和模块脚本。未实现 HTML 内联事件属性、完整 CSP/MIME/sandbox、站点隔离或完整 Window 错误事件。模块未实现时，经典 `nomodule` 脚本按 classic fallback 执行。

## DOM、选择器与表单

支持普通 light DOM 节点的创建、插入、移动、移除、替换、克隆、导入及跨文档收养，节点身份在移动和收养时保留。支持属性、文本、邻接遍历、选择器和基本命名空间操作。

`querySelectorAll()` 返回静态 NodeList；`childNodes`、`children`、`getElementsBy*` 返回会跟随树及相关属性变化的集合。支持 `:scope` 及常用选择器。input、textarea、select、option、button、fieldset、optgroup 支持已接入的值和状态字段，状态选择器与表单状态一致。

`document.all` 是可直接调用的实时 `HTMLAllCollection`。它有独立原型，`typeof document.all` 返回 `"undefined"`，布尔值为假，与 `null` 宽松相等，与 `undefined` 严格不等。直接调用和 `item()` 优先按数组索引查询，`namedItem()` 始终按名称查询。多个元素命中同一名称时，返回实时 `HTMLCollection`。查无结果时，方法返回 `null`，属性访问得到 `undefined`。

这些功能不包含完整表单校验与交互、自定义元素升级、Shadow DOM 或全部 DOM API。

## 事件、观察者与时间

支持 EventTarget、DOM 树捕获/目标/冒泡、传播停止、默认动作取消、CustomEvent、事件属性和回调重入。派发路径在开始时确定，监听器内移动节点不改变本轮路径。MutationObserver 支持观察选项、记录队列、takeRecords、disconnect 和微任务交付。

支持 setTimeout/setInterval、取消、参数及字符串处理、嵌套定时器、performance.now 与 timeOrigin。文档替换或关闭会清理旧文档任务。

未实现 Shadow DOM 事件重定向、完整 UI 事件族、完整 Performance Timeline、后台节流和渲染帧调度。

## 页面网络

| 接口 | 支持范围 |
| --- | --- |
| Headers | 名称和值校验、读写、删除、迭代、forEach 及请求/响应保护规则 |
| Request、Response | 构造、克隆、头和元数据、一次性 text/json/blob/bytes/arrayBuffer 正文读取 |
| Fetch | HTTP(S)、本 Realm 的 Blob URL、CORS 与预检、凭据、重定向、响应过滤和取消 |
| AbortController、AbortSignal | reason 身份、throwIfAborted、abort/any/timeout、事件及监听器解绑 |
| XMLHttpRequest | 异步 open/send/abort、状态和响应头、文本/JSON/ArrayBuffer/Blob、超时与事件 |

导航、子资源、Worker 加载、Fetch、XHR、CORS 预检和宿主 `page.request()` 共用 Profile 网络会话与 Cookie。不同 Profile 的 Cookie、连接池和 TLS 会话缓存隔离。`document.cookie` 按文档 URL 查询当前 Cookie，排除 HttpOnly。宿主请求不套用页面脚本的 CORS 规则。

响应完整缓冲后交付，不支持正文 Streams、FormData、同步 XHR、XML 文档响应、完整缓存和全部 RequestInit 策略。非空 integrity 请求被拒绝。XHR 不提供逐块下载/上传进度；upload、overrideMimeType、responseXML 等未实现。配置与网络隔离详见[网络文档](NETWORK.md)。

## 数据对象

支持 URL、URLSearchParams、Blob、File、TextEncoder、TextDecoder、atob/btoa，以及带 ArrayBuffer 转移的 structuredClone。URL 与 searchParams 双向更新；Blob/File 在创建时快照字节，读取方法返回 Promise。同一文档可创建、读取和撤销 Blob URL；撤销不影响已取得的读取快照。

未支持 Blob.stream/textStream、Blob URL 跨文档共享、跨源隔离共享缓冲区或 Stream 转移。MessagePort 转移见下一节。

## Worker 与消息

支持经典 DedicatedWorker 的 HTTP(S)、Blob 和 data URL 入口、Window 与 Worker 的消息、MessageChannel/MessagePort、结构化数据及端口转移、错误通知和终止。端口转移撤销旧绑定并保留未读消息，关闭和导航会取消相关任务。DedicatedWorker 发送到 Window 的消息中 `event.source` 为 null。

未实现 module Worker、SharedWorker、ServiceWorker、importScripts、Worker 内 Fetch 等网络 API，以及跨 owner WindowProxy 消息 source。

## 样式与布局

支持行内声明、style 元素、HTTP(S) 外链样式表、CSSOM 规则读取与编辑、常用属性和简写、级联继承、var/calc、相对单位、块布局、Flex、有限 Grid 和二维变换。

`getComputedStyle()` 保留的对象会读取变更后的值；`getBoundingClientRect()` 及矩形列表是读取时的快照。支持常用 offset/client/scroll 几何。跨源样式表可以应用，但未授权的 cssRules/rules 读取抛 SecurityError，目前不能通过 ACAO 开放其 CSSOM。

文本宽度为近似值。未实现完整行内排版、字体塑形、绘制、通用 at-rule、伪元素、构造样式表和完整 CSS 属性表。Grid 仅处理有界显式轨道。布局盒深度上限为 96，超过时对应子树不生成盒，DOM 不截断。

## 存储、绘图与媒体查询

| 功能 | 支持范围 | 限制 |
| --- | --- | --- |
| localStorage/sessionStorage | 按来源隔离、字符串键值、具名和数字属性、查询/删除/清空；同一 Profile 同源共享 localStorage，sessionStorage 按顶层页面隔离 | 仅在内存，每来源 10 MiB 配额；无跨进程持久化、第三方分区和 storage 事件；键序可能与 Chrome 不同 |
| Canvas 2D | 纯色矩形、清除、透明度、状态栈、重置和 PNG 导出 | 仅 alpha 上下文选项；单边最多 32767 像素、面积最多 4096²；无文字、图片、渐变、WebGL 或其他编码 |
| SVG | SVGPoint/SVGRect/SVGMatrix、二维变换、基础形状与分组的 getBBox 快照 | 未覆盖 path、文本、百分比或嵌套 viewBox |
| matchMedia | 常用尺寸、方向、宽高比、分辨率与颜色位数；保留列表按当前视口重新求值 | 无自动 change 通知、旧式监听器、系统偏好和样式表内 @media 规则 |

## TLS 与运行诊断

支持 TLS 1.2/1.3、自定义 CA、套件顺序、支持组、签名算法、key shares、已有扩展排列、GREASE、ALPN/ALPS、会话恢复及 Brotli 证书压缩等配置。后端可配置名称、ClientHello 实际发送和最终协商是不同层次；完整字段与约束见 [TLS 文档](NETWORK-TLS-PRESETS.md)。尚未开放 HTTP/3、HTTP/2 SETTINGS、任意原始扩展载荷或 ClientHello 字节模板。

运行诊断支持[日志](LOGGING.md)、[Web API Trace](TRACE.md)及[占位统计](ENVIRONMENT.md#未实现成员)。深度 Trace 可能影响 seal/freeze 等属性操作；需要此类语义时使用 bindings 模式。

新增功能的实现分类和审计方法见[开发覆盖文档](development/COVERAGE.md)。
