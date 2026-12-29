# IDL 定义、加载与绑定

日常运行直接使用 [idls/](../../idls/) 的版本归档，不读取 Chromium 源码。`definitions.json` 描述接口与成员，`exposure.json` 描述目标版本可见的接口形态。语言、屏幕等值来自独立的 [Environment](../ENVIRONMENT.md)，不参与接口暴露决策。

## 运行链

    idls/<version>.zip
      manifest.json + definitions.json + exposure.json
                   │
                   ▼
    Rust IDL loader ── 校验版本、摘要、结构和 exposure
                   │
                   ├── 目标 Realm + Rust Web capabilities
                   ▼
    Rust bindings linker ── 生成只读 Realm Binding Plan
                   │
                   ▼
    C++ 通用 V8 installer ── 模板、描述符、原型、globalThis
                   │
                   ▼
    JavaScript 调用 ── C++ 转换 ── Rust capability

主要实现位置：

- IDL 归档校验：[archive.rs](../../src/rust/idl/src/archive.rs)；标准定义与签名：[definition.rs](../../src/rust/idl/src/definition.rs)。
- Rust [链接计划](../../src/rust/bindings/src/linker/mod.rs)按启动依赖决定安装时机。全局对象及祖先、特殊布局和要捕获的内建函数在脚本之前安装。普通接口首次访问构造器或首次包装实例时，由 [EnsureBrand](../../src/cpp/bridge/installer.cpp) 在目标 Realm 补齐继承链。脚本删除或遮蔽全局名称不会改变内部品牌。
- 普通 DOM 成员从 [Rust 签名](../../src/rust/web/src/dom/tree/mod.rs) 出发，由[参数链接器](../../src/rust/bindings/src/linker/parameters.rs)核对 IDL 类型、必选项、重载与默认值。未匹配或存在歧义就拒绝构建计划。已支持的类型见 [service.rs](../../src/rust/web/src/protocol/service.rs)。
- 调用时，[V8 适配器](../../src/cpp/bridge/service.cpp)先验证接收者和最少实参，再按顺序读取参数。[Rust 会话](../../src/rust/bindings/src/bridge/service.rs)解析句柄，调用领域实现。转换错误保留 JS 原异常，领域错误可返回 [DOMException](../../src/rust/web/src/primitives/exception.rs)，由当前方法所属 Realm 包装并抛出。
- 节点和集合通过统一对象句柄返回。`NodeList`、`HTMLCollection` 的特殊属性模式在链接时确定，V8 [索引与具名拦截器](../../src/cpp/bridge/indexed.cpp)与深度 Trace 共用入口，[Rust 集合桥](../../src/rust/bindings/src/bridge/indexed.rs)调用与 `item`、`namedItem` 相同的查询逻辑。版本差异由 [DomRules](../../src/rust/web/src/dom/tree/mod.rs) 选择，与 Profile 环境无关。
- [样式服务](../../src/rust/web/src/dom/tree/style/view.rs)按 IDL 验证 Element 品牌、可空参数、默认值和 PutForwards 写入。链接器识别具名拦截器，普通 JS 属性不强制字符串化。样式属性、索引、规则及矩形列表复用[通用 V8 拦截器](../../src/cpp/bridge/indexed.cpp)；属性名映射、只读错误、版本差异和实际业务均留在 Rust。
- [事件和观察者](../../src/rust/bindings/src/linker/effects.rs)在链接时核对选项字典，按基类到子类、同层字段名字序生成转换表。V8 按表读取，Rust 决定如何使用这些值。回调、JS 对象引用和序列按类型转换，不在 C++ 维护另一份字段名表。
- [数据对象](../../src/rust/bindings/src/api/mod.rs)将可信签名链接为共享的参数表，按需组合序列、记录、字典、联合、字节视图与写回描述。Rust 保留分组并在整个序列转换后校验参数对。V8 负责 Web IDL 转换、包装器、迭代回调和对象图序列化。URL、二进制内容及编解码状态由 Rust 持有。

## 选择版本

使用示例见[选择 IDL 版本](../ENVIRONMENT.md#选择-idl-版本)。

省略 idl_path 时使用随包默认版本。Profile 的 environment 覆盖环境值，不改变 Browser 的 IDL。不同 Browser 可以加载不同 IDL；相同输入的只读计划可共享，V8 对象和动态覆盖不在计划中共享。

[覆盖目录](../../src/rust/bindings/src/overrides.rs)与运行时使用相同的准入规则。`profile.web_api_overrides.configure()` 先验证整批输入，再合并环境值。环境覆盖沿用真实的原生读取路径，例如同一 Navigator 返回同一个冻结的 `languages` 数组。非环境覆盖不会重建网络会话；只有 User-Agent 或 Accept-Language 改变时才更新会话。

## 新增或更新定义包

1. 用 [IDL 离线工具](../../tools/idl/README.md) 从目标 Chromium 源码和生成绑定提取完整定义。`python -m tools.idl.build` 生成仅含 manifest 和 definitions 的定义包，不需要 Chrome 或环境文件。
2. 用[同版本 Chrome](../../tools/environment/README.md) 采集接口暴露信息，生成带 exposure 的运行包。普通环境快照单独保存在 `envs/`。
3. 运行 `python -m tools.environment.verify` 检查归档配对，再运行[覆盖审计](COVERAGE.md#生成报告)及 Chrome 对照。不要直接编辑正式 ZIP 或手写 exposure。

## 未实现成员

运行时占位结果、提醒和诊断见[用户文档](../ENVIRONMENT.md#未实现成员)。占位不能计为行为实现；显式覆盖和真实实现的错误继续按原路径传播。

## Chrome 对照与复核

[统一对照入口](../../tests/chrome/README.md) 的 `prototypes` 比较接口形态、属性顺序与描述符，`integration` 验证本地页面运行行为。先定向检查，再根据[验收范围](DEVELOPMENT.md#本机-chrome-对照)选择完整对照。反射一致不能代替行为验证。

```powershell
build/visit315/Scripts/python.exe -m tests.chrome.runner --check prototypes integration --idl idls/154.0.8030.0.zip --chrome-root build/verification
```

[按 JS 成员定位源码](../../src/rust/bindings/README.md#按-js-成员查源码) · [实现分类与覆盖报告](COVERAGE.md)
