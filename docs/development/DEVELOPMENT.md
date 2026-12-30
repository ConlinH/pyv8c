# 开发规范

> 先读 [AGENTS.md](../../AGENTS.md)。新增普通成员若需要改 C++ 或 ABI，先说明缺少哪种通用 V8 能力、由谁拥有状态、何时释放。不能把方法名改成专用枚举绕过边界。

本文件用于约束新增功能，使实现继续符合[当前架构](ARCHITECTURE.md)。如果需求似乎必须打破以下边界，先更新架构方案并说明所有权变化，再开始改功能代码。

维护已有接口先用 [bindings 的 --find](../../src/rust/bindings/README.md) 查目标 IDL 对应的执行模块。查询的是声明该成员的接口，例如 Element.id；同一个属性的 getter 和 setter 可以走不同的执行入口。

## 新增 Web API 的步骤

1. **确认接口定义和版本。** 检查目标 idls/<版本>.zip 中的 exposure、继承、成员种类、签名和描述符。IDL 负责声明浏览器表面，不直接实现行为；不要在运行时临时重写 IDL 或用 profile override 代替正式实现。
2. **确认状态所有者。** 值运算和活动 DOM 的纯 Rust 算法放 src/rust/web/。src/rust/core/ 负责解析初始文档、请求、导航和生命周期。bindings 会话负责挂载、节点身份和释放，SDK/host-client 协调公开操作。不要把状态复制到 C++。
3. **优先走通用绑定计划。** 在 Rust bindings/Web capability 中声明成员、参数与结果，由 linker 关联 IDL。已有类型组合的普通方法不新增 C++ method switch、固定 ABI 字段或 Python 转发。
4. **只在 V8 确实需要时加 adapter。** 对 JS 对象身份、回调、Promise resolver、特殊属性拦截、跨 Realm wrapper 等 V8 能力，C++ 只做转换与执行；Rust 仍决定业务状态、route、校验、调度和生命周期。
5. **把未实现状态写清楚。** 正确安装形状不代表接口可用。缺少实现时使用[统一占位策略](IDL.md#未实现成员)，不增加成员级空方法。不要把非法构造、参数错误、显式覆盖异常或领域返回的 NotSupportedError 转成占位值。
6. **补最小行为回归并更新覆盖说明。** 覆盖正常输入及相关 receiver、异常、身份、关闭/导航替换场景。更新 ../FEATURES.md，写明哪些还未实现。

## 所有权、并发与错误

- V8 与 Realm 只能由对应 owner 执行。不得在 owner 中同步等待另一个尚未完成的 owner 操作，也不得引入嵌套事件循环泵来绕过等待。
- 排队操作使用现有绝对 deadline、operation ticket、取消和关闭机制；重试/转发不能重置预算。迟到结果只释放资源，不执行已关闭或已替换文档的脚本。
- 调用 JavaScript 前释放 Rust 状态锁和可变借用。JS 异常、Rust 错误、C++ 异常及 V8 termination 分层处理；任何语言异常都不能 unwind 越过 C ABI。普通 JS listener 异常按事件规则报告，不能与宿主故障混淆。
- 所有跨 DLL 输入必须说明是同步借用还是转移所有权；分配内存必须由所属 DLL 的释放函数释放。详情见[ABI 文档](ABI.md)。
- Web API 默认实现不得回调 Python。只有用户通过 `register()` 显式登记的 Python 类、loader 或 interceptor 可进入 Python，而且应通过既有受控入口和生命周期机制。

## 目录放置

生产代码按[架构职责表](ARCHITECTURE.md#职责与代码位置)放置；新增成员先按[接口名定位领域模块](../../src/rust/bindings/README.md#按-js-成员查源码)。`src/abi/` 存放跨 DLL 和引擎内部 Rust/C++ 共用的契约，不为普通成员新增专用 ABI。`src/rust/web/` 不依赖 V8、Python 或完整执行组。

- Rust 回归放在所属 crate，C++ 引擎测试放 `src/tests/`，公开 API 测试放 `tests/python/`。优先验证可观察行为，避免复制实现逻辑。
- 本机浏览器行为对照归入 [tests/chrome/](../../tests/chrome/README.md)。按领域命名，优先扩展同领域脚本。构建、采集、生成、性能测量和 TLS 协议分析留在 `tools/`。

## 依赖准备

首次从源码构建前，按[上游构建指南](../../tools/upstream/README.md)准备 V8 SDK。已有 SDK 时运行 `python -m tools.upstream v8 --check` 验证本地链接输入。只有重新生成 IDL 定义时才需要 Chromium 的 Blink 绑定。

三平台都需要 Git、Perl、CMake 3.24+、Ninja、LLVM 和 rustup。仓库根目录的 `rust-toolchain.toml` 固定 Rust 1.100.0、Clippy 和 rustfmt。使用常规 CPython 3.15 安装 `maturin==1.14.1`、`uv`、`ruff` 和 `pytest`。

- Windows x64 使用 Visual Studio C++ 工具链和 Windows SDK，构建 BoringSSL 需要在 PATH 中提供 NASM。
- Linux x86_64 的发行包在 Ubuntu 22.04 上构建，需要 GCC、libclang、`auditwheel` 和 `patchelf`。
- macOS 15 arm64 使用 Xcode 和 Homebrew LLVM。确保 `llvm-ar` 和 `llvm-objcopy` 在 PATH 中。

首次构建或更新锁文件后，先在根目录运行：

    python tools/fetch_rust.py
    python tools/check_layout.py

只有准备依赖需要联网。脚本优先检查离线缓存，缺失时通过临时浅仓库获取 btls-sys 指定的 BoringSSL 提交。正式构建从 Cargo 的 Git 检出导出独立副本，让 btls-sys 在副本内打补丁和编译。Clippy、Rust 测试与 wheel 共用 `python-target/boringssl` 下的库和头文件。不要自行设置 `BORING_BSSL_*`，也不要并行向同一构建目录写入。

升级网络依赖时，按上游锁文件一起核对 core 的 wreq、根清单中的 btls 三个包、http2 和 netty 的完整 Git 修订。核对 btls-sys 中 `deps/boringssl` 的 gitlink，按需更新 `tools/fetch_rust.py` 的 `REVISION`。检查 Cargo.lock 的变更范围及实际启用的 feature，然后运行下方完整验收、[本地 HTTPS 回环](NETWORK-TESTING.md)和整页对照。生产依赖图以根工作区为准，`tools/tls` 只包含正式 wheel 的本机回环验证、Chrome profile 生成脚本和测试夹具，不进入生产依赖图。

## 验收流程

先运行受影响的定向测试，再扩大范围。日常增量路径复用已有 build 目录：

    pwsh -NoProfile -File tools/verify-incremental.ps1 -BuildDirectory build/runtime-ninja

默认只构建绑定、Realm 及默认 Rust crate，不重建 V8、Engine SDK 或 wheel。只改网络策略时，可指定 core，与完整构建共用 `python-target`：

    pwsh -NoProfile -File tools/verify-incremental.ps1 -BuildDirectory build/runtime-ninja -RustPackage pyv8c-core -Clippy

涉及 C ABI、发布产物、依赖图、导航或跨语言生命周期时，使用完整 SDK 验收：

    pwsh -NoProfile -File tools/verify.ps1 -BuildDirectory build/runtime-ninja -Repeat 1

Python 开发工具与构建解释器使用常规 CPython 3.15。PyO3 固定 `abi3-py311`，Python 包（含类型声明）必须可由 3.11 解析。下限来自 `typing.Self`、`Unpack` 和异常 `add_note`；不依赖类型回移包。日常用 `./build.ps1 -BuildDirectory build/runtime-ninja -Wheel`，只需 3.15。完整验收另准备 3.11，两套 visit 环境都需安装 pytest；发布验证可重复 `--python` 加入常规 3.12、3.13、3.14。使用 wheel 文件名中的 `cp311-abi3` 和 METADATA 中的 `Requires-Python: >=3.11` 共同校验兼容范围。

涉及 Python API 或跨语言调用时，改用下面的完整流程。第一步已包含 SDK 验收，无需再单独运行 verify.ps1。从本次构建的 staging.json 取 wheel，避免误用旧产物。每步成功后再运行下一步。

    ./build.ps1 -BuildDirectory build/runtime-ninja -Repeat 1 -Wheel -VerifyPython build/visit311/Scripts/python.exe
    $runtimeWheel = (Get-Content -Raw -Encoding utf8 build/runtime-ninja/staging.json | ConvertFrom-Json).wheel
    build/visit315/Scripts/python.exe tools/verify_python.py --python build/visit315/Scripts/python.exe --python build/visit311/Scripts/python.exe --wheel $runtimeWheel --output build/runtime-ninja/python-verification.json
    build/visit315/Scripts/python.exe tools/audit_pyo3.py --build build/runtime-ninja --native build/runtime-ninja

构建时运行 wheel 自检。verify_python.py 在两个干净环境运行公开 API 测试，audit_pyo3.py 核对两个解释器加载同一份扩展及 SDK、源码、资源的一致性。

### 三平台 wheel

三平台编译仅手动触发。在 [GitHub Actions 的 wheels.yml 页面](https://github.com/ConlinH/pyv8c/actions/workflows/wheels.yml) 点击 **Run workflow**，选择 `pyv8c-rust` 分支后运行。也可在仓库目录执行 `gh workflow run wheels.yml --ref pyv8c-rust`。推送和 PR 仍会自动执行[源码检查](../../.github/workflows/source-checks.yml)，不编译 wheel。

[构建工作流](../../.github/workflows/wheels.yml)按平台执行一次 `python tools/verify_native.py --v8-root <V8目录> --wheel`。它先尝试只读还原平台匹配的 V8 SDK，未命中时从固定版本源码构建。还原与新构建都要经过 SDK 清单检查、Realm、两版 IDL、Rust 和 SDK 消费者测试。

在 3.11、3.12、3.13、3.14、3.15 五个常规 CPython 环境中分别准备 pip 和 pytest。给上面的 `tools/verify_python.py` 传入 `--pip`，逐个用 `--python` 指定这五个解释器。脚本创建新虚拟环境，用 pip 离线安装同一个本地 wheel，核对安装路径与文件摘要，再运行 `tests/python`。最后给 `tools/audit_pyo3.py` 加上 `--release`，检查版本集合、平台标签和许可文件。macOS 还检查架构、签名和动态库引用。

成功的 wheel 和验证报告分别保存在 Actions 的 `wheel-<runner>` 与 `reports-<runner>` 中。工作流不发布到 PyPI，也不运行 `tests/chrome`。需要浏览器行为对照时单独运行下方命令。

### 本机 Chrome 对照

从仓库根目录使用 [tests.chrome.runner](../../tests/chrome/README.md)。驱动解释器安装 `websockets>=15`，目标解释器使用本轮 wheel。多版本目录结构、CDP 连接、缓存校验和结果排查统一见[对照说明](../../tests/chrome/README.md)。

```powershell
$py = "build/visit315/Scripts/python.exe"
& $py -m tests.chrome.runner --dev dom
& $py -m tests.chrome.runner --check --refresh dom events
& $py -m tests.chrome.runner --full --chrome-root build/verification
```

日常改动跑相关场景，功能完成用 `--check` 核对两个解释器。通用协议、执行模型、跨 Realm 生命周期和阶段验收使用 `--full` 实时采集两版 Chrome。焦点场景需保持测试窗口在前台；禁止用旧缓存掩盖采集失败。

### 提交前检查

修改 ABI 或 Rust/C++ 通用布局后运行：

    python tools/check_layout.py

在提交前至少检查：

- cargo fmt --all --check、受影响 crate tests/Clippy、git diff --check；
- 公开 wheel、SDK source manifest、IDL/Environment 文件来自当前源码版本；
- 同源 Profile 隔离、Realm/跨 Realm 身份、close/navigation 竞态及迟到回调；
- README、IDL、ABI 和覆盖率文档没有过时路径、旧字段名或无证据的兼容性声明。

## 禁止的捷径

- 不引入隐藏的运行时回退或旧 API 兼容别名。
- 不通过扩大测试排除、放宽断言、延长超时来把失败改成通过。先定位失败或证明是夹具问题，再修复并复测。
- 不用站点专用脚本、环境伪装常量、批量探针一致或日志减少代替通用浏览器语义。
- 不在 src/cpp 为普通 Web API 堆叠业务 switch，也不在 src/rust/web 引入页面/V8/网络全局状态。
- 不声称接口已经实现，除非它的 route、正常行为、错误行为和必要生命周期都有可复现证据。
