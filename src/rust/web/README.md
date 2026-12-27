# `pyv8c-web` 语义内核

`pyv8c-web` 保存不依赖 V8、Python、C++ 和完整页面执行组的浏览器语义。它实现 DOM、CSS、几何、网络数据模型、事件模型和基础值；IDL 安装、V8 包装器、任务调度和页面生命周期分别属于 `bindings`、C++ adapter、`core` 和 `host-client`。

## 从 JavaScript 成员定位实现

先使用 `src/rust/bindings` 的离线 `coverage --find` 找到绑定入口，再沿着入口进入本 crate：

```text
Document.createElement()       bindings/api/dom/document.rs
                               web/dom/tree/create.rs

Element.id                     bindings/api/dom/element.rs
                               web/dom/tree/dom_helpers/{attributes,nodes}.rs

getComputedStyle()             bindings/api/style.rs
                               web/css facade -> web/dom/tree/style/

CanvasRenderingContext2D       bindings/api/canvas/
                               web/dom/tree/canvas/{mod,surface}.rs

Response.status                bindings/api/fetch/response.rs
                               web/network/http/mod.rs
```

`bindings` 负责成员签名和调用目标，`web` 负责共享语义。不要在本 crate 为每个 IDL 成员复制一份方法路由。

## 目录职责

| 目录 | 内容 |
| --- | --- |
| `primitives/` | 二进制、编码、异常、加密和通用值 |
| `object/` | 原生对象、结构化克隆和能力登记 |
| `dom/` | 文档快照以及 DOM 树、节点、集合、表单、Shadow DOM |
| `css.rs` | CSS/布局的稳定领域入口；实现仍与 DOM 树共享所有权 |
| `graphics/geometry/` | Matrix、Point、Rect、Quad 等几何类型 |
| `network/` | HTTP、Headers、FormData 等纯数据模型 |
| `runtime/` | 事件、观察者、计时器、存储和环境 |
| `protocol/` | bindings 与 web 共用的参数和返回值协议 |
| `tests/` | 语义回归测试；只覆盖可观察的核心行为 |

`dom/tree` 仍是 DOM 的实现内部目录。它拥有树的私有状态，因此 CSS 通过 `css.rs` 暴露稳定入口，但没有复制第二份树或样式缓存。

## 依赖边界

```text
primitives -> object / dom -> css / graphics / network -> runtime / protocol
```

- 本 crate 不引用 V8、Python 或 C++。
- 真实请求、导航、页面关闭和 owner 调度由 `core`/`host-client` 管理。
- `bindings` 可以调用 `web`，`web` 不依赖 `bindings`。
- CSS 使用 DOM 所有权提供的视图，不创建平行 DOM 状态。

新增语义时，先判断它属于哪个领域；只有跨领域的共享数据模型才放入 `protocol` 或 `primitives`。不要为了缩短文件而创建只包含一个函数的模块，也不要把业务逻辑放回 bridge 或 C++。
