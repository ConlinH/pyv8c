# pyv8c 开发必读

改动前读 [架构边界](docs/development/ARCHITECTURE.md#不能越过的边界) 和 [开发规范](docs/development/DEVELOPMENT.md)。以下约束适用于整个仓库，包括新增 API、重构、性能优化与生成代码。

修改 Rust 绑定先查 [bindings 目录与成员定位](src/rust/bindings/README.md)，按功能领域放置签名与实现；不要在桥接层按成员名新增分派。

**验收红线：已有参数、结果和引擎能力足够时，新增普通 Web API 只改 Rust。** 若必须改 C++ 或 ABI，先指出缺少的通用引擎能力、所有权、释放路径；不能把成员名换成枚举绕过约束。

1. Rust 是浏览器状态和行为的唯一所有者。IDL 链接器决定签名、字典顺序、可空性、默认值、版本策略和返回契约。校验、传输规则、记录顺序、调度及退役均由 Rust 决定。
2. C++ 只处理 V8：按计划转换、读取真实对象状态、保持包装器身份、保活句柄、执行引擎动作。不维护第二套业务队列、方法路由、字典或生命周期。Promise resolver 不能代替任务调度；宿主回调与嵌套 JS 的检查点不同。
3. 默认 Web API 不进 Python。显式覆盖、loader、interceptor 与宿主完成通知使用受控入口。跨线程只传数据、ID 和票据；禁止传活 DOM、V8 句柄、Context 或 Python 对象。owner 检查文档身份、取消和关闭。回调前释放锁与 Rust 可变借用，终止期间不启动新 JS。
4. 暴露、占位、覆盖和原生行为分开统计。按风险补最小行为回归，检查异常顺序、重入、导航与关闭。用同一页面串行对照匹配版本的 Chrome，不用反射结果代替行为。
5. Chrome 行为对照统一放在 [tests/chrome/](tests/chrome/README.md)，从仓库根目录用 `python -m tests.chrome.runner` 串行运行。原型和整页用 [CDP](tests/chrome/cdp.py) 直连临时 Chrome，普通页面保留回环 HTTP 上报，不引入 Playwright。按功能命名，复用页面、浏览器生命周期和报告逻辑。不要在 `tools/` 新建 Web API 对照入口，或让普通 pytest 依赖 Chrome。
6. Chrome 分级验收。日常开发用 `--dev <场景>` 跑改动领域和对应的 Rust、Python 定向测试。功能完成用 `--check <场景>` 核对两个 Python，按风险选择 IDL。通用绑定协议、跨 Realm 生命周期、执行模型变更、阶段验收及发布前用 `--full` 对两版 IDL 和两种 Python 重新实时采集。缓存只可复用经过校验的 Chrome 观测；pyv8c 每次实跑。涉及焦点时用 `--refresh dom events`，网络时序与存储重启必须实时核对。多版本路径用 `--chrome-root`。采集失败不能沿用旧结果。详见 [分级验收](tests/chrome/README.md)。
7. 优先复用 `build/runtime-ninja` 增量构建。跨语言改动按开发规范验证同一 `cp311-abi3` wheel 的常规 CPython 3.15 / 3.11（开发与构建默认 3.15）。禁止放宽断言、延长超时、扩大排除或重录基线掩盖回退。保留用户改动；legacy/ 仅供参考。
