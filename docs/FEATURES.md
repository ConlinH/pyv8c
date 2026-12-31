# 功能范围与限制

本页按可使用的功能描述当前范围。V8 提供 JavaScript 语言内建，pyv8c 提供部分浏览器行为；IDL 能暴露的接口多于已实现的接口。未实现成员遵循[占位规则](ENVIRONMENT.md#未实现成员)，[固定值、Python 类与 JS 覆盖](ENVIRONMENT.md#显式覆盖-web-api)不计为默认能力。

## 文档与脚本

- **导航与加载**：HTTP(S) 导航支持重定向和 Cookie。页面在解析到脚本时只暴露已挂载的节点；支持 `document.currentScript`、`baseURI`、`readyState`、`DOMContentLoaded` 和 `load`。`goto()` 默认等待顶层 load 回调结束，也可[指定更早的返回阶段](USAGE.md#等待页面就绪)。
- **经典脚本**：支持内联、外链、阻塞、`defer`、`async` 和动态插入脚本，包括 `data:` / `blob:` URL、空 `src` 报错、经典 MIME 参数剥离与动态脚本的 `async` 设置。
- **模块脚本**：支持 `<script type="module">`、多份 import map 合并、动态 `import()`、顶层 `await`、JSON 模块 `with { type: "json" }`、`import.meta.url` / `resolve`、CORS、凭据、严格 MIME 与失败缓存。经典 `nomodule` 脚本不执行。
- **脚本元素与错误**：支持 `textContent`、`innerText`、`crossOrigin`、`referrerPolicy`、`fetchPriority`、`integrity`、`charset`、`event`、`htmlFor` 和 `HTMLScriptElement.supports()`。语法、链接、执行和顶层 await 拒绝等未捕获错误可触发 Window 的 `ErrorEvent`，支持五参数 `window.onerror`。

外链经典脚本及模块首次加载时按 `integrity` 校验解码前的响应字节。支持 SHA-256、SHA-384 和 SHA-512，多项摘要只比较最强的受支持算法，任一匹配即可。无法识别的非空摘要配置按失败处理。该范围不包含 Import Map 的 `integrity` 表和通用 Fetch 完整性校验。模块内的静态与动态导入继承该模块的凭据模式，模块图已编译时仍须等待顶层 `await`。`data:` 的片段不参与正文解码。

iframe 支持初始空文档、srcdoc、HTTP(S) 导航、窗口关系、窗口代理身份及同源访问检查。移除或替换会使旧文档的任务和请求失效。每棵页面树最多 1,000 个 iframe、嵌套 32 层。

跨源父子窗口可以读取 `window`、`self`、`frames`、`top`、`parent`、`length`、`closed`、`opener`，按索引或 iframe 名称访问子窗口，并通过 `postMessage` 通信。跨源 `contentDocument` 和 `frameElement` 返回 `null`。访问目标窗口的 `document`、`name` 或读取 `location.href` 会抛出 `SecurityError`。属性查询、描述符和枚举遵循独立的跨源访问规则。

父窗口可用 `child.location = url`、`child.location.href = url` 或 `child.location.replace(url)` 导航后代 iframe；顶层与同源窗口支持 `window.location = url`、`document.location = url`、`location.href = url`、`location.{protocol, host, hostname, port, pathname, search, hash} = ...`、`location.assign(url)`、`location.replace(url)` 与 `location.reload()`，支持 HTTP(S)、`about:blank` 及同文档片段导航，相对地址按发起文档解析，同回合多次顶层赋值按后写胜出并保留同源 `window.name` 与 `document.referrer` / HTTP `Referer`。同一活动文档的 `window.location` 和 `document.location` 指向同一对象，离线文档的 `location` 为 `null`。替换文档后，已保存的窗口代理按新来源检查权限，旧 Location 不能导航新文档。尚未实现用户激活授权和独立浏览器窗口管理。嵌入窗口上的 `focus()`、`blur()` 和 `close()` 不会切换系统焦点或关闭页面。

HTML 完整缓冲后解析，不支持流式分词、`document.write`。未实现 HTML 内联事件属性、CSS 模块（`with { type: "css" }`）、模块源阶段导入、完整 CSP/MIME/sandbox、站点隔离或完整 Window 错误事件。

## Window 与 Navigator

文档中的元素可以通过 `window["元素ID"]` 访问。`form`、`img`、`embed` 和 `object` 还支持按 `name` 查找。已有全局属性优先，同名子窗口优先于元素。多个匹配元素按文档顺序组成实时 `HTMLCollection`，移除或改名后自动更新。Shadow DOM 内部元素不会作为窗口命名属性暴露。

`window.clientInformation` 和 `window.navigator` 在同一个 Window 中返回同一个 Navigator。各 iframe 使用各自的 Navigator。这里只实现了读取，尚未实现给 `clientInformation` 赋值时用普通自有属性替换访问器的行为。

`navigator.plugins`、`navigator.mimeTypes` 和 `navigator.pdfViewerEnabled` 由[环境配置](ENVIRONMENT.md#插件和设备快照)共同决定。支持 `PluginArray`、`Plugin`、`MimeTypeArray` 的索引、具名访问、迭代及只读属性，`MimeType.enabledPlugin` 返回所属插件。`refresh()` 保留静态快照。`navigator.connection` 和 `navigator.getBattery()` 分别读取 `navigator.connection` 和 `navigator.battery` 配置，不生成设备变化事件。同一个 Navigator 的 `getBattery()` 复用同一 Promise，不同 Window 的对象和 Promise 相互独立。

## DOM、选择器与表单

支持普通 light DOM 节点的创建、插入、移动、移除、替换、克隆、导入、跨文档收养、`normalize`、`isEqualNode`、`compareDocumentPosition` 及命名空间查询（`lookupNamespaceURI` / `lookupPrefix` / `isDefaultNamespace`），节点身份在移动和收养时保留。支持常规属性、`getAttributeNames()`（返回可变数组）、`*AttributeNS`、文本、邻接遍历、选择器、`classList`（`DOMTokenList`，含 `[PutForwards=value]`、索引与迭代；`supports()` 按空支持表抛 `TypeError`）、`dataset`（`DOMStringMap`，含 camelCase 互转、删除、枚举、`SyntaxError`/`InvalidCharacterError` 校验及变更通知）、`innerHTML` / `outerHTML` / `insertAdjacentHTML` / `insertAdjacentElement` / `insertAdjacentText`（HTML 片段解析会标记 `<script>` 不执行）以及 `HTMLElement.{title, lang, dir}`。

`HTMLAnchorElement` 的 `href` 与字符串转换按所属文档当前的基准 URL 解析，`getAttribute("href")` 保留属性原文。支持读取 `origin`，读写 `protocol`、`username`、`password`、`host`、`hostname`、`port`、`pathname`、`search`、`hash`。允许写入的组件会把序列化地址写回 `href`，即使序列化值没变。`mailto:` 等不透明 URL 不接受主机、端口和路径写入，也不产生对应属性变更通知。缺少 `href` 或地址无法解析时，写入组件不会创建或覆盖链接。支持 `HTMLMetaElement.content` 属性反射。

`Document` 支持 `characterSet`/`charset`/`inputEncoding`、`contentType`、`compatMode`、`scrollingElement`、`domain`、`referrer`、`hidden`/`visibilityState`/`hasFocus`、`dir`、`location` 以及实时 `[SameObject]` 的 `scripts`/`forms`/`images`/`links`。`Window` 支持 `origin`、`isSecureContext`、`name`、`location` 与 `history`；`Location` 支持地址分量读取与写入、`toString()`、`assign()`、`replace()` 和 `reload()`（同文档片段变更同步派发 `popstate`、异步派发 `hashchange`），`History` 支持 `length`、`state`（结构化克隆与缓存身份）、`scrollRestoration`（按条目继承与恢复）、`pushState()`、`replaceState()`、`back()`、`forward()` 和 `go()`（含跨文档导航与状态恢复）；支持 `PopStateEvent`、`HashChangeEvent` 与 `Window`/`HTMLBodyElement`/`HTMLFrameSetElement` 上的 `onpopstate`/`onhashchange` 处理器反射。

`document.all` 是可直接调用的实时 `HTMLAllCollection`。它有独立原型，`typeof document.all` 返回 `"undefined"`，布尔值为假，与 `null` 宽松相等，与 `undefined` 严格不等。直接调用和 `item()` 优先按数组索引查询，`namedItem()` 始终按名称查询。多个元素命中同一名称时，返回实时 `HTMLCollection`。查无结果时，方法返回 `null`，属性访问得到 `undefined`。

`querySelectorAll()` 返回静态 NodeList；`childNodes`、`children`、`getElementsBy*` 及 `scripts`/`forms`/`images`/`links` 返回会跟随树及相关属性变化的集合；`Element.attributes` / `NamedNodeMap`、`Attr`、`Document.createAttribute*` 与 `Element.*AttributeNode*` 支持实时同步、`NonMasking` 命名属性访问、命名空间属性与归属/冲突异常（`InUseAttributeError`、`NotFoundError`、`InvalidCharacterError`）。`HTMLInputElement.files` 与 `FileList` 支持按 `type="file"` 切换失效、`[SameObject]`、索引/迭代与 `item()`。支持 `:scope`、`:target` 及常用表单状态伪类（含 `form="id"` 关联的 `:default` 和 `<form>` `:valid`/`:invalid`）。`HTMLFormElement`、`HTMLInputElement`、`HTMLTextAreaElement`、`HTMLSelectElement`、`HTMLOptionElement`、`HTMLButtonElement`、`HTMLLabelElement`、`HTMLFieldSetElement`、`HTMLOptGroupElement` 支持常用值、属性反映、`form`/`labels`/`list`/`control` 关联、`elements`/`options`/`selectedOptions`（含 `HTMLFormControlsCollection`、`HTMLOptionsCollection`、`RadioNodeList` 及表单/下拉框索引和具名访问）以及派发可取消 `reset` 事件（含 `onreset` 与重入保护）的 `form.reset()`。

这些功能不包含 `HTMLOptionsCollection.add`/`HTMLSelectElement.add`、完整 HTML5 容错分词或全部 DOM API。

表单按控件的 `id` 或 `name` 查找时，命名属性可以遮蔽原型属性。例如表单含有 `<input name="action">` 时，`form.action` 读到该控件，`form.action = "/save"` 仍会更新提交地址，原始属性可用 `form.getAttribute("action")` 读取。控件改名后，表单保留已读取的旧名称，直到控件解除关联。`form.elements.namedItem()` 只查询当前名称。

## Shadow DOM、Custom Elements 与高级表单

- **Shadow DOM**：支持 `ShadowRoot`、`Element.attachShadow()`（`open`/`closed`、`delegatesFocus`、`slotAssignment`、`clonable`、`serializable` 与宿主标签白名单/`NotSupportedError` 校验）、`Element.shadowRoot`、`Node.getRootNode({ composed })`、shadow-including `Node.isConnected`、`Element.slot`、`Element`/`Text.assignedSlot`、`HTMLSlotElement.{name, assign, assignedNodes, assignedElements}`（含 `flatten` 与 `manual` 预分配）、微任务 `slotchange` 事件、`ShadowRoot.{host, mode, delegatesFocus, slotAssignment, clonable, serializable, innerHTML, styleSheets, onslotchange, adoptedStyleSheets, activeElement}`、事件路径重定向与 `composedPath()`（含 closed shadow 隐藏规则）以及 shadow 作用域 CSS 级联（`:host`、`:host(...)`、`::slotted(...)`、flat-tree 继承与布局）。
- **构造样式表**：支持 `new CSSStyleSheet(init)`、`replaceSync(text)`、`replace(text)` Promise、`@import` 规则忽略与非构造表 `NotAllowedError`，以及 `Document.adoptedStyleSheets` / `ShadowRoot.adoptedStyleSheets`（`ObservableArray<CSSStyleSheet>`，保留 Proxy 身份并实时驱动样式更新）。
- **Custom Elements**：支持 `window.customElements` 与 scoped `new CustomElementRegistry()`、`define`/`get`/`getName`/`whenDefined`/`upgrade`、154 的 `Document`/`ShadowRoot`/`Element.customElementRegistry`、`HTMLElement` `[HTMLConstructor]` (`super()`)、`:defined` 伪类、升级时序与 `define` 属性读取顺序、构造异常捕获并上报 `window.onerror` 后回退为 `HTMLUnknownElement`，以及 `connectedCallback`/`disconnectedCallback`/`adoptedCallback`/`attributeChangedCallback` 生命周期回调（含解析期元素升级）。
- **DOM 解析与遍历**：支持 `DOMParser.parseFromString`（`text/html`、`text/xml`、`application/xml`、`application/xhtml+xml`、`image/svg+xml`，无效 MIME 抛 `TypeError`，XML 解析错误生成 `<parsererror xmlns="http://www.w3.org/1999/xhtml">`，脚本标记为惰性不执行）与 `XMLSerializer.serializeToString`（命名空间合成、HTML void ` />`、非 HTML 空元素 `/>`）；支持 `AbstractRange`、`NodeRange`（154）、`StaticRange`、`Range`（`START_TO_START`..`END_TO_START`、边界校验与比较、实时响应 `CharacterData` / `splitText` / 插入 / 移除、`deleteContents`、`extractContents`、`cloneContents`、`insertNode`、`surroundContents`、`cloneRange`、`createContextualFragment`、`getBoundingClientRect`/`getClientRects`）、`Selection`（`window.getSelection() === document.getSelection()`、`ShadowRoot.getSelection()`、`direction`、`addRange`/`removeRange`/`removeAllRanges`/`empty`/`collapse`/`setPosition`/`collapseToStart`/`collapseToEnd`/`extend`/`setBaseAndExtent`/`selectAllChildren`/`deleteFromDocument`/`containsNode`/`getComposedRanges`）、`CharacterData.{substringData, appendData, insertData, deleteData, replaceData}`、`Text.{splitText, wholeText}`，以及 `NodeFilter`、`TreeWalker`、`NodeIterator`（支持函数与 `{ acceptNode }` 对象过滤器、异常传播、重入 `InvalidStateError`、`FILTER_REJECT` 与 `FILTER_SKIP` 区分及 `NodeIterator` 移除前实时修正）。
- **高级表单**：支持 `FormDataEvent`、`SubmitEvent`、`ValidityState`（全部 11 项只读标志）、`willValidate`、`validationMessage`、`setCustomValidity`、`checkValidity`、`reportValidity`（派发可取消不冒泡的 `invalid`）、`HTMLFormElement.{requestSubmit, submit}`、`new FormData(form)` 同步派发 `formdata` 事件及重入保护（`InvalidStateError`），以及 `HTMLElement.click()`（派发非受信 `PointerEvent`，支持 checkbox/radio/button/`<label>` 默认动作与 `preventDefault()` 回滚）。
- **页面交互与 UI 事件**：支持 `UIEvent`、`FocusEvent`、`MouseEvent`（含完整 `EventModifierInit`、`getModifierState`）、`PointerEvent`（含 `getCoalescedEvents`/`getPredictedEvents` 空快照）、`KeyboardEvent`（含 `initKeyboardEvent`、`key`/`code`/`location`/`repeat`/`isComposing`/`charCode`/`keyCode`/`which`、完整 `EventModifierInit` 与 `DOM_KEY_LOCATION_*` 常量）、`WheelEvent`（含 `deltaX`/`deltaY`/`deltaZ`/`deltaMode`、`wheelDelta*`、154 的 `momentum` 与 `DOM_DELTA_*` 常量）、`InputEvent`（含可空 `data`、`inputType`、`isComposing`、`dataTransfer` 与 `getTargetRanges()` 空快照）、常用 `on*` 处理器属性（含 `onkeydown`/`onkeyup`/`onkeypress`/`onwheel`/`onbeforeinput`）、`HTMLElement.{focus, blur}`、`Document`/`ShadowRoot.{activeElement, elementFromPoint, elementsFromPoint}`（含 `z-index` 层叠、`pointer-events: none` 继承/覆盖与 Shadow DOM 重定向）、`:hover`/`:active`/`:focus`/`:focus-within`，以及宿主 `page.hover`、`page.click`、`page.press`、`page.type`、`page.fill`、`page.mouse.{move, down, up, click, wheel}` 和 `page.keyboard.{down, up, press, type, insert_text}`（共享指针与修饰键状态、遮挡检查/`force`、`delay` 中止、`keydown`→`keypress`→`beforeinput`→`input`→`keyup`/`change` 序列、滚轮 `scroll` 及跨文档取消）。

## 事件、观察者与时间

支持 EventTarget、DOM 树捕获/目标/冒泡、传播停止、默认动作取消、`Event.timeStamp`、`Event.initEvent`、`CustomEvent` / `initCustomEvent`、`ErrorEvent`（构造器、`message`/`filename`/`lineno`/`colno`/`error`/`isTrusted`）、`PromiseRejectionEvent`（含 `promise` Promise 化与必填校验、`reason`、`Window`/`HTMLBodyElement`/`HTMLFrameSetElement`/`WorkerGlobalScope` 上的 `onunhandledrejection`/`onrejectionhandled` 反射，以及基于 V8 回调与微任务完成钩子的真实 `unhandledrejection`/`rejectionhandled` 生命周期，覆盖 `iframe`、Worker 与顶层 `await` 不重复上报）、事件属性和回调重入。派发路径在开始时确定，监听器内移动节点不改变本轮路径。MutationObserver 支持观察选项、记录队列、takeRecords、disconnect 和微任务交付。

支持 `requestAnimationFrame` / `cancelAnimationFrame`（含 Window 上的 `webkitRequestAnimationFrame` / `webkitCancelAnimationFrame` 及 `DedicatedWorkerGlobalScope` 上的 `requestAnimationFrame` / `cancelAnimationFrame`）、`ResizeObserver` / `ResizeObserverEntry` / `ResizeObserverSize`（支持 `content-box`/`border-box`/`device-pixel-content-box`、`writing-mode`、冻结数组与深度限制循环错误通知）以及 `IntersectionObserver` / `IntersectionObserverEntry`（支持 `root`/`rootMargin`/`scrollMargin`/`thresholds`/`delay`/`trackVisibility`、`takeRecords()`、滚动容器偏移与裁剪、零面积交集及同帧 `rAF -> ResizeObserver -> IntersectionObserver` 投递顺序）。

观察者会在交付前复查订阅，回调内断开、取消或取走记录会影响后续通知。交集观察首次采样无需等待 delay，后续按上一次采样节流。可见性判断覆盖已实现的布局、裁剪和 CSS 可见性、透明度，未模拟完整合成器遮挡。父页的尺寸观察也跟踪同源子文档和嵌套视口的变化。

支持 setTimeout/setInterval、取消、参数及字符串处理、嵌套定时器、`performance.now`、`timeOrigin`、`toJSON`、`mark` / `measure` / `clearMarks` / `clearMeasures` / `getEntries*`（按 `startTime` 排序并保持包装器身份、`detail` 结构化克隆与缓存）、`clearResourceTimings`、`setResourceTimingBufferSize`、`onresourcetimingbufferfull` 以及 `PerformanceEntry`/`PerformanceMark`/`PerformanceMeasure`。文档替换或关闭会清理旧文档任务与时间线。

帧回调由运行时时钟驱动，不模拟显示器刷新和合成器绘制。未实现后台节流、资源与导航计时条目自动采集、`Performance.{navigation, timing, memory, eventCounts, interactionCount}` 及触摸输入。

## 页面网络

| 接口 | 支持范围 |
| --- | --- |
| Headers | 名称和值校验、读写、删除、迭代、forEach 及请求/响应保护规则 |
| FormData | 构造（含 `HTMLFormElement` 与 `submitter` 校验、fieldset/datalist/checkbox/hidden `_charset_`/空 file/image submitter）、append/set（含Blob转File、重命名保留 lastModified、原地替换去重、显式 `undefined` 区分）、delete/get/getAll/has、keys/values/entries/forEach 及 multipart/form-data 序列化与解析 |
| Request、Response | 构造、克隆、头和元数据、支持 FormData 正文与一次性 text/json/blob/bytes/arrayBuffer/formData 正文读取 |
| Fetch | HTTP(S)、本 Realm 的 Blob URL、CORS 与预检、凭据、重定向、响应过滤和取消 |
| AbortController、AbortSignal | reason 身份、throwIfAborted、abort/any/timeout、事件及监听器解绑 |
| XMLHttpRequest | 异步 open/send/abort、状态和响应头、overrideMimeType（含 charset 解码与跨 open 保留）、upload 上传进度事件（`XMLHttpRequestUpload`）、文本/JSON/ArrayBuffer/Blob、超时与事件 |
| WebSocket、CloseEvent | `Window` / `DedicatedWorker` 上的真实 RFC 6455 `ws://` / `wss://` 客户端；支持 URL 解析与协议校验、`Origin` / `Cookie` / `Set-Cookie` 共享、`Sec-WebSocket-Protocol` 协商、`USVString` / `Blob` / `ArrayBuffer` / `ArrayBufferView` 发送、`binaryType`（`blob`/`arraybuffer`）动态切换、`bufferedAmount`、分片重组、自动 `Pong`、`close(code, reason)` 校验（`[Clamp]`）及 `CloseEvent` |
| EventSource | `Window` / `DedicatedWorker` 上的 Server-Sent Events 客户端；支持 `#fragment` 保留、`withCredentials`、跨源 CORS（不触发预检 `OPTIONS`）、重定向（`301`/`308` 更新重连 URL，`es.url` 保留原始地址，`MessageEvent.origin` 使用响应来源）、UTF-8 BOM 剥离、`\r\n`/`\r`/`\n` 分块解析、注释、单前导空格剥离、自定义 `event:`、`id:`（含 NUL 忽略与无 `data:` 更新）、`retry:` 重连与 `Last-Event-ID`、`Cookie`/`Set-Cookie` 共享 |

WebSocket 的行为和资源限制如下。

- `wss://` 使用 Profile 的 [TLS 配置](NETWORK-TLS-PRESETS.md#websocket-握手)，只通过 HTTP/1.1 Upgrade 建连。握手含 HTTP 升级，限时 5 秒。握手失败、超时或在 `CONNECTING` 期间主动关闭时，依次触发 `error` 和 `close`。连接建立后不设空闲读取超时，单帧写入和刷新合计最多 30 秒，发出关闭帧后最多等 5 秒。
- 对端的帧违反协议或文本不是有效 UTF-8 时，页面收到 `error` 和非正常 `close`（`code=1006`、`reason=""`、`wasClean=false`）。线路上的错误应答码不作为对端的关闭码。JS 执行超时不会销毁连接，文档退役或页面关闭会取消传输。
- pyv8c 限制每条连接最多积压 4,096 条待确认的发送消息，合计正文最多 64 MiB，空消息也占一条。超限时取消发送并异步报告 `error` 和 `close`（1006）。接收端单条消息含所有分片最多 64 MiB。这些上限是框架的资源策略。
- `CLOSING` 和 `CLOSED` 期间调用 `send()` 不发送数据，丢弃的字节仍计入 `bufferedAmount`，独立于待发送字节。给 `binaryType` 赋无效字符串会保留原值，字符串转换异常仍向调用方传播。

导航、子资源、Worker 加载、Fetch、XHR、CORS 预检、WebSocket 握手和宿主 `page.request()` 共用 Profile 网络会话与 Cookie。不同 Profile 的 Cookie、连接池和 TLS 会话缓存隔离。`document.cookie` 支持按文档 URL 读写当前 Cookie，排除 `HttpOnly` 并拒绝脚本写入、覆盖或删除 `HttpOnly` 与控制字符，`Secure` 在 HTTPS 及回环来源（`localhost`/`*.localhost`/回环 IP）可用；离线/退役文档静默忽略，非顶层空来源抛 `SecurityError`，并记录带 `source` 的 `pyv8c.cookie` 日志。宿主请求不套用页面脚本的 CORS 规则。

响应完整缓冲后交付，不支持同步 XHR、XML 文档响应、完整缓存和全部 RequestInit 策略。非空 integrity 请求被拒绝。XHR 不提供逐块下载/上传进度（上传进度在提交与完成/中止/错误时报告完整载荷）；responseXML 等未实现。WebSocket 不协商 `permessage-deflate` 压缩（`extensions` 恒为 `""`），不支持 HTTP/2 扩展 CONNECT（RFC 8441）。配置与网络隔离详见[网络文档](NETWORK.md)。

## 数据对象与 Streams

支持 URL、URLSearchParams、Blob、File、TextEncoder、TextDecoder、atob/btoa、带 ArrayBuffer 转移的 structuredClone，以及完整 Web Streams（`Window` 与 `DedicatedWorker`）：

- **基础流与队列策略**：`ReadableStream`（默认与 `type: "bytes"`、`locked`、`getReader`、`cancel`、`tee`、`values` / `Symbol.asyncIterator`、`pipeTo`、`pipeThrough`）、`ReadableStreamDefaultReader`、`ReadableStreamDefaultController`、`ReadableStreamBYOBReader`、`ReadableByteStreamController`、`ReadableStreamBYOBRequest`（`respond` / `respondWithNewView` 与缓冲区转移分离）、`WritableStream`、`WritableStreamDefaultWriter`、`WritableStreamDefaultController`（真实 `AbortSignal`）、`TransformStream`、`TransformStreamDefaultController`、`ByteLengthQueuingStrategy`、`CountQueuingStrategy`（每 Realm 缓存 `size` 函数）。
- **编解码与压缩流**：`TextEncoderStream`（拆分 UTF-16 代理对合并）、`TextDecoderStream`（拆分 UTF-8 字节、`fatal`、`ignoreBOM`）、`CompressionStream`、`DecompressionStream`（`gzip`、`deflate`、`deflate-raw`）。
- **与 Blob / Fetch 集成**：`Blob.stream()`、`Response.body`、`Request.body`（含 `new Response(stream)`、`new Request(url, { method, body: stream, duplex: "half" })`、`clone()`、`bodyUsed` 与一次性 `text`/`json`/`arrayBuffer`/`bytes`/`blob`/`formData`）。

未支持 Blob URL 跨文档共享、跨源隔离共享缓冲区或 Stream 转移。`fetch()` 响应正文目前仍由传输层完整收齐后封装为流。MessagePort 转移见下一节。

## Worker 与消息

- **DedicatedWorker（经典与模块）**：支持经典与 `{ type: "module", credentials, name }` 模块 Worker；支持 HTTP(S)、Blob 和 data URL 入口（`data:` 拥有不透明 `"null"` 来源，模块 Blob/data 按严格 JS MIME 校验）、静态/动态 `import()`、JSON 模块 `with { type: "json" }`、顶层 `await`、`import.meta.url` / `resolve`、`credentials: "omit" | "same-origin" | "include"` 及同步阶段早期消息暂存。模块 Worker 中调用 `importScripts()` 抛 `TypeError`，跨源 HTTP(S) Worker 抛 `SecurityError`。经典 Worker 的同步 `importScripts()` 先校验所有 URL，再顺序拉取并校验状态和 JS MIME；遇到错误即停止，可随 `terminate()` 或 `close()` 取消。
- **通信**：支持 Window 与 Worker 消息、MessageChannel、MessagePort、结构化克隆及端口转移。转移撤销旧绑定并保留未读消息。BroadcastChannel 按 Profile 和来源隔离，不透明来源按文档标识隔离；不向自身发送，关闭后发送抛 `InvalidStateError`。
- **事件**：支持 `MessageEvent`、`initMessageEvent()`、`lastEventId`、`source` 校验及冻结的 `ports`。Worker 向 Window 发送的消息中 `event.source` 为 `null`。未被 `self.onerror` 阻止的运行时未捕获异常（含模块运行时异常和顶层 `await` 拒绝）转发给 `worker.onerror`（`ErrorEvent`），入口或静态依赖加载失败及模块编译/语法错误则派发普通 `Event("error")`。

未实现 SharedWorker、ServiceWorker 以及跨 owner WindowProxy 消息 source。

## 样式与布局

支持行内声明、style 元素、HTTP(S) 外链样式表（含 `HTMLLinkElement.crossOrigin` 与基于 `Access-Control-Allow-Origin` 的跨源 CORS CSSOM 开放）、`@media` 嵌套规则与动态级联求值、`CSSGroupingRule`/`CSSConditionRule`/`CSSMediaRule`（含 `insertRule`/`deleteRule`/`conditionText`/`parentRule`/`parentStyleSheet`）、`MediaList`（含索引访问、`mediaText`、`appendMedium`/`deleteMedium` 与 `[PutForwards=mediaText]`）、`MediaQueryList.{onchange, addListener, removeListener}`、`MediaQueryListEvent` 及视口变化自动派发 `change` 事件、CSSOM 规则读取与编辑（含 `StyleSheet.title`、`CSSStyleSheet.{addRule, removeRule}`、`CSS.escape()`、`CSS.supports()`）、常用属性和简写、级联继承、var/calc、相对单位、块布局、Flex、有限 Grid 和二维变换。

`getComputedStyle()` 保留的对象会读取变更后的值；`getBoundingClientRect()` 及矩形列表是读取时的快照。支持常用 offset/client/scroll 几何（含 `Element.{scrollTop, scrollLeft}` 读写及按 `overflow` 与 `scroll* - client*` 夹紧）。无 `crossorigin` 的跨源样式表可以应用，但读取 `cssRules`/`rules` 抛 `SecurityError`；带 `crossorigin` 且服务器返回匹配 `Access-Control-Allow-Origin` 时开放 CSSOM 读写，缺失或不匹配时触发 `error` 且 `sheet === null`。

文本宽度为近似值。未实现完整行内排版、字体塑形、绘制、其他 at-rule（`@media` 之外）、伪元素和完整 CSS 属性表。Grid 仅处理有界显式轨道。布局盒深度上限为 96，超过时对应子树不生成盒，DOM 不截断。

## 存储、绘图与媒体查询

| 功能 | 支持范围 | 限制 |
| --- | --- | --- |
| localStorage/sessionStorage | 同一 Profile 同源共享 localStorage；sessionStorage 按顶层页面隔离。支持字符串键值、具名和数字属性、查询、删除、清空及[可选持久化](USAGE.md#会话持久化) | 每来源 10 MiB，默认仅内存；sessionStorage 不落盘。无第三方分区和 storage 事件；键序可能与 Chrome 不同 |
| DeprecatedStorageQuota | 同一 Navigator 的 `webkitTemporaryStorage` 和 `webkitPersistentStorage` 共用对象，无全局构造器。`queryUsageAndQuota()` 按当前来源返回用量和配额；`requestQuota()` 返回请求量与上限的较小值，不改变配额。 | 使用 Storage 的 10 MiB 模型，不查询真实磁盘；错误回调只提供错误名。 |
| StorageManager | `navigator.storage`（`[SameObject]`，`Window`/`WorkerNavigator`）：`estimate()`（实时来源用量与 10 MiB 配额）、`persisted()` / `persist()`（返回 `false`）；不透明来源与已退役文档拒绝为 `TypeError` | `getDirectory()` 仍为占位 |
| Crypto / SubtleCrypto | `window.crypto` / `self.crypto`、`crypto.subtle`（`[SameObject]`）：`randomUUID()`、`getRandomValues()`（整数视图校验与 64 KiB 上限）、完整 12 个 `SubtleCrypto` 操作（`digest`、`generateKey`、`importKey`、`exportKey`、`encrypt`、`decrypt`、`sign`、`verify`、`deriveBits`、`deriveKey`、`wrapKey`、`unwrapKey`）、`CryptoKey` 四属性（`algorithm`/`extractable`/`type`/`usages`，每次返回非冻结新对象及 RSA `Uint8Array` `publicExponent`、规范 `usages` 顺序）及 `structuredClone`/`postMessage` 克隆；覆盖 `SHA-1/256/384/512`、`AES-CTR/CBC/GCM/KW`（128/256）、`HMAC`、`PBKDF2`、`HKDF`、`ECDSA`/`ECDH`（P-256/384/521）、`Ed25519`、`X25519`、`RSASSA-PKCS1-v1_5`、`RSA-PSS`、`RSA-OAEP`（含二进制 `Uint8Array` label）与 `raw`/`spki`/`pkcs8`/`jwk` | `NavigatorUAData` 等仍为占位 |
| 几何值对象 | `DOMPoint`/`DOMPointReadOnly`（含 `matrixTransform`）、`DOMRect`/`DOMRectReadOnly`、`DOMMatrix`/`DOMMatrixReadOnly`（2D/4x4、CSS transform 解析、序列化、Float32/64 转换、不可逆 NaN 矩阵与结构化克隆）及 `DOMQuad`（`[SameObject]` `p1`–`p4`、`getBounds()`、`toJSON()` 与结构化克隆） | `DOMMatrix` 仅解析绝对 CSS 长度（px/cm/mm/Q/in/pt/pc），拒绝百分比与相对单位 |
| Canvas 2D | 纯色/渐变填充与描边（`CanvasGradient` 线性/径向/锥形）、路径与 `isPointInPath`、二维变换栈、`lineWidth`/`lineCap`/`lineJoin`/`miterLimit`/`setLineDash`/`getLineDash`/`globalCompositeOperation`/`shadow*`/`imageSmoothing*`、`getContextAttributes()`、`isContextLost()`、`ImageData`（创建/读取/写回）、透明度、状态栈、重置和 PNG 导出 | 单边最多 32767 像素、面积最多 4096²；无文字、图片、pattern、`Path2D`、阴影/混合全量栅格化、WebGL 或其他编码 |
| SVG | `SVGPoint`/`SVGRect`/`SVGMatrix`、`SVGSVGElement.viewBox`（`SVGAnimatedRect` 与实时 `baseVal`/只读 `animVal`）、`getCTM()`/`getScreenCTM()`/`nearestViewportElement`/`farthestViewportElement`、二维变换、基础形状与分组的 `getBBox` 快照 | 未覆盖 path、文本、百分比、`preserveAspectRatio` 非默认模式或动画值 |
| matchMedia | 常用尺寸、方向、宽高比、分辨率与颜色位数；保留列表按当前视口重新求值 | 无自动 change 通知、旧式监听器、系统偏好和样式表内 @media 规则 |

## TLS 与运行诊断

支持 TLS 1.2/1.3、自定义 CA、套件顺序、支持组、签名算法、key shares、已有扩展排列、GREASE、ALPN/ALPS、会话恢复及 Brotli 证书压缩等配置。后端可配置名称、ClientHello 实际发送和最终协商是不同层次；完整字段与约束见 [TLS 文档](NETWORK-TLS-PRESETS.md)。尚未开放 HTTP/3、HTTP/2 SETTINGS、任意原始扩展载荷或 ClientHello 字节模板。

运行诊断支持[日志](LOGGING.md)、[Web API Trace](TRACE.md)及[占位统计](ENVIRONMENT.md#未实现成员)。深度 Trace 可能影响 seal/freeze 等属性操作；需要此类语义时使用 bindings 模式。

新增功能的实现分类和审计方法见[开发覆盖文档](development/COVERAGE.md)。
