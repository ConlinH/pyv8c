# IDL 定义、加载与绑定

IDL 包独立描述 Chromium 版本的接口表面，Environment 文件描述普通浏览器环境。运行时不会隐式读取 Chromium checkout；Browser 在构造时选择 IDL 包，之后该 Browser 使用同一份包。

## 运行链

    idls/<version>.zip
      manifest.json + definitions.json + exposure.json
                   │
                   ▼
    Rust IDL loader ── 校验版本、摘要、结构和 exposure
                   │
                   ├── Environment + Rust Web capabilities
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
- C++ 通用 V8 安装和绑定调用：src/cpp/bridge/；计划只在借用期间使用。
- 离线构建工具：[tools/idl/README.md](../../tools/idl/README.md)。
- 同版本 Chrome 环境采集：[tools/environment/README.md](../../tools/environment/README.md)。

当前仓库有 145.0.7632.162 和 154.0.8030.0 两份运行包。ZIP 当前包含 manifest.json、definitions.json、exposure.json。定义包可以离线从 Chromium Web IDL 生成；exposure.json 的采集需要对应版本 Chrome。生成完整定义不依赖 env.json；普通环境配置在 envs/<版本>.json。

## 选择版本

    from pyv8c.sync_api import Browser

    with Browser(idl_path=r"idls/145.0.7632.162.zip") as browser:
        profile = browser.new_profile()
        page = profile.new_page()
        print(page.evaluate("globalThis === window"))

省略 idl_path 时使用随包默认版本。Profile 的 environment 覆盖环境值，不改变 Browser 的 IDL。不同 Browser 可以加载不同 IDL；相同输入的只读计划可共享，V8 对象和动态覆盖不在计划中共享。

[覆盖目录](../../src/rust/bindings/src/overrides.rs)与运行时使用相同的准入规则。`profile.web_api_overrides.configure()` 先验证整批输入，再合并环境值。环境覆盖沿用真实的原生读取路径，例如同一 Navigator 返回同一个冻结的 `languages` 数组。非环境覆盖不会重建网络会话；只有 User-Agent 或 Accept-Language 改变时才更新会话。

## 新增或更新定义包

日常开发使用已有 idls/ 归档。需要更新时先读工具说明；推荐单入口生成定义：

    python -m tools.idl.build --help
    python -m tools.idl.build

定义生成完成后，以完全匹配的 Chrome 采集 exposure，使用 tools.environment.verify 检查 IDL 与 Environment 配对，再运行绑定/反射对照。不要直接编辑正式 ZIP、手写 exposure，也不要把编译产生的临时文件当作版本归档。

## 未实现成员

运行时占位结果、提醒和诊断见[用户文档](../ENVIRONMENT.md#未实现成员)。占位不能计为行为实现；显式覆盖和真实实现的错误继续按原路径传播。

## Chrome 对照与复核

通过[统一入口](../../tests/chrome/README.md)先用匹配版本的 Chrome 采集独立原型和整页结果，再用安装本轮 wheel 的解释器比较。每个版本单独串行运行。以下命令共用同一输出目录。

    build/visit315/Scripts/python.exe -m tests.chrome.runner prototypes integration --capture-only --idl idls/154.0.8030.0.zip --chrome build/verification/chrome154/chrome-win64/chrome.exe --output build/chrome/reference
    build/visit315/Scripts/python.exe -m tests.chrome.runner prototypes integration --reuse-reference --idl idls/154.0.8030.0.zip --python build/runtime-ninja/verify-315/Scripts/python.exe --output build/chrome/reference

3.15t 对照将 Python 路径改为 build/runtime-ninja/verify-315t/Scripts/python.exe。145 需将 IDL 与 Chrome 路径分别换成 145 版本。该工具核对反射及本地 HTTP fixture 的分段建树、经典脚本顺序、iframe 导航和跨源限制、生命周期、节点变更与收养、选择器及集合、事件、微任务、URL、Blob/File、编解码、结构化克隆、迭代、几何、Fetch、异步 XHR、取消和跨源响应过滤结果；它不是所有 Web API 的全面兼容测试。

## 重要区分

- **IDL reflection**：安装正确接口、属性、函数长度、描述符和顺序；它不代表行为已经实现。
- **Rust capability**：绑定 linker 认可的真实行为入口。缺少 capability 时应保留明确占位。
- **V8 adapter**：只为 V8 专有身份、回调、Promise 和特殊属性安装服务，不承载普通领域逻辑。
- **Environment**：Navigator、Screen、语言等运行设置；不能用来伪造某个接口存在或替代 IDL。

成员级实现状态见[桥接覆盖文档](../FEATURES.md)。
