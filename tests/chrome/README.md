# 本机 Chrome 行为对照

在仓库根目录执行 `python -m tests.chrome.runner`。只访问回环页面，使用临时用户目录。对照独立于 `tests/python`，不会随日常 pytest 自动启动 Chrome。

## 快速使用

```powershell
$py = "build/visit315/Scripts/python.exe"
& $py -m pip install "websockets>=15"
$env:PYV8C_CHROME_ROOT = "build/verification"
& $py -m tests.chrome.runner --list
& $py -m tests.chrome.runner --dev dom
& $py -m tests.chrome.runner --check dom forms
& $py -m tests.chrome.runner --check --refresh dom events
& $py -m tests.chrome.runner --full
```

| 用途 | 参数 | Python 与 Chrome |
| --- | --- | --- |
| 开发 | `--dev` | 默认校验 DOM，可指定一个或多个场景。单个 Python、默认 IDL |
| 功能验收 | `--check` | 两种 Python、默认 IDL。不指定场景则跑全部 |
| 阶段验收 | `--full` | 全部 IDL、全部场景、全部 Trace 模式、两种 Python。忽略历史缓存，逐版实时采集 |

不指定分级参数时，单解释器运行所列场景，省略场景则运行全部。可用 `--list` 查看当前场景，默认将 `integration` 展开成 4 项。默认使用 `build/runtime-ninja/verify-315` 和 `verify-311` 下的解释器。单环境找不到默认解释器时使用驱动自身。用 `--python` 指定安装目标 wheel 的解释器，双环境需重复传入两条路径。只有驱动机实时采集原型和整页需要安装 [websockets](https://websockets.readthedocs.io/en/stable/reference/sync/client.html)。

默认 IDL 来自 `idls/default.txt`。Windows 按 `<根目录>/chrome<主版本>/chrome-win64/chrome.exe` 查找浏览器。根目录默认为 `build/verification`，可用 `--chrome-root` 或 `PYV8C_CHROME_ROOT` 更换。macOS 默认使用本机 Google Chrome。指定单版本时可用 `--idl`、`--chrome`（或 `PYV8C_IDL`、`PYV8C_CHROME`），`--environment` 可指定环境 JSON。命令行优先。即使在 `--full` 下，指定 IDL 也只运行该版本。跑全矩阵前检查环境变量。

## 浏览器复用与隔离

启动前核对四段版本，首次实时采集时检查进程和就绪信号。Windows 沙箱需要安装目录的读取和执行权限。启动失败时修正安装路径或目录权限，禁止关沙箱或改用不匹配的版本。

- `prototypes` 和 `integration` 通过 [cdp.py](cdp.py) 直接发送 CDP 命令。临时目录、动态回环调试端口、独立 BrowserContext，按主框架和 loader 等待加载。沿用 IDL 采集的 `--disable-field-trial-config`，避免内置实验改变暴露面。三种 Trace 模式共享同一份整页观测，深度属性另采一页。
- 其余普通页面共享一次直接启动的 Chrome，每项使用独立标签页和回环 URL，页面自己上报结果。保留 `webdriver === false`、焦点和可见性检查，不开调试端口。每项结束关闭标签页、清理回环 Cookie。涉及焦点用 `--refresh dom events` 并保持测试窗口在前台。
- `storage` 和 `storage_restore` 各使用独立临时用户目录，各启动两次 Chrome，核对真实关闭和重开。完整默认顺序下每版共启动 6 次 Chrome。切换启动方式或出现异常会释放共享进程。
- 在同一轮里两个 Python 共享 Chrome 观测，目标 wheel 始终逐项在新进程中执行。共享进程不能保证浏览器缓存及权限完全隔离，排查场景相互影响用 `--isolated`。这会为每份实时观测启动独立 Chrome，并禁用磁盘参考读写。

## 选择场景

| 场景 | 核对内容 |
| --- | --- |
| `prototypes` | 空白文档下的 Window 原型链、键顺序、描述符、函数长度和内建方法身份 |
| `integration` | 整页导航、加载、DOM、事件、脚本、网络、布局、属性行为与 Trace |
| `navigation`、`content` | 重定向、分阶段加载、空白页、注入文档、相对资源与异常恢复 |
| `modules` | 静态和动态模块、顶层等待、Import Map、JSON 模块、凭据继承、脚本摘要校验与 data URL |
| `network` | 跨源请求、响应、Cookie 及 fetch 包装器 |
| `events`、`dom` | 命中测试、焦点、事件、Window、Document 与 iframe，使用前台窗口 |
| `storage`、`storage_restore` | 以不恢复、恢复会话 Cookie 两种策略分别关闭和重开用户目录 |
| `forms`、`form_data` | 表单控件、状态选择器、Cookie、FormData 与 XHR 上传 |
| `performance` | Performance、事件、AbortSignal、摘要和动态脚本 |
| `messaging` | 属性集合、文件、消息、结构化克隆、Worker 与通道 |
| `rendering`、`shadow_dom` | CSSOM、几何、Canvas、SVG、Shadow DOM、自定义元素与高级表单 |

## 结果与复用

报告写入 `<输出目录>/<Chromium 完整版本>/`，默认输出目录为 `build/chrome/results`。每版的 `summary.json` 记录条件、耗时、来源和结果路径，双环境报告分别位于 `315/`、`311/`。启动成本计入该组首项，整轮计入清理时间。普通差异继续执行，启动预检失败停止该版本。以本轮汇总为准，差异、超时、启动或清理失败均返回非零。

- `live` 表示实时采集，`shared` 表示本轮共享，`cache` 表示跨轮复用。只有 `prototypes`、`forms`、`form_data`、`shadow_dom` 自动跨轮复用。含焦点观测的 `dom` 和 `events`、网络、渲染、计时、重启等每轮实采。场景类型和缓存策略统一登记在 `references.py`；测试包内任一 Python 源文件变化都使磁盘缓存失效。
- 默认参考目录为 `build/chrome/references`。按 Chrome 路径、版本、可执行文件和运行库标识、IDL、显式环境文件、系统环境及关联测试源码校验。内容损坏或输入变化自动重新采集。复用时重新绑定原页面端口，历史端口被占用则重新实采并标记 `live-rebind`。本轮共享时无法恢复原端口会报错。不会替换结果中的 URL。
- 外部设备、字体、桌面状态等无法全部纳入缓存键。环境变动或要确认真实 Chrome 行为时用 `--refresh`。需要不同缓存目录时用 `--cache-dir`，报告路径用 `--output` 指定。不要将 pyv8c 输出当作参考。

存储对照比较**相同的会话策略**。本机 Chrome for Testing 145、154 的 `chrome://prefs-internals` 显示 `session.restore_on_startup=1`（继续上次会话），pyv8c 默认不恢复。Chrome 的实验配置会影响启动偏好，因此两侧各用默认值不一定是同一条件。Chrome 在关闭时已按此偏好决定是否删除会话 Cookie，不能仅在第二次启动指定恢复。

| 场景 | Chrome 两次启动参数 | pyv8c 两次创建 Profile |
| --- | --- | --- |
| `storage` | `--disable-features=SessionRestoreInfobar`（新标签页，偏好值 5） | `persist_session_cookies=False` |
| `storage_restore` | `--enable-features=SessionRestoreInfobar:continue_session/true`，第二次另加 `--restore-last-session` | `persist_session_cookies=True` |

报告的 `chrome_session_policy` 记录参数。写入后将 Chrome 登录页的历史地址改为空白端点，避免恢复标签页时重复写入。除逐项比较请求头、`document.cookie`、localStorage 和 sessionStorage 外，还独立校验两种策略应保留的 Cookie 与 HttpOnly 可见性。若 Chrome 后续版本忽略该参数，策略检查会失败。

仅 `prototypes` 和 `integration` 支持分步采集与复用。`--trace-mode` 可选 `off`、`bindings`、`deep`、`all`。默认 `all` 在同一次采集上比较前三种模式，并用独立页面核对深度属性。`deep` 同样包含该独立页面。

```powershell
& $py -m tests.chrome.runner prototypes integration --capture-only --cache-dir build/chrome/manual
& $py -m tests.chrome.runner prototypes integration --check --reuse-reference --cache-dir build/chrome/manual
```

手动复用必须指定与采集相同的 Chrome、IDL 和参考目录，缺失或失效直接报错。变更页面、探针、IDL 或浏览器后重新采集。原型检查只证明接口形状，行为仍需实际页面验证。

## WebSocket 回环对照

[websocket.py](websocket.py) 和 [Python 测试](../python/test_websocket.py) 共用[回环服务端](../support/websocket.py)。用 `--check --refresh websocket` 对照真实收发、枚举赋值、分片、协议失败和关闭事件。服务端观察到的关闭帧与页面收到的 `CloseEvent` 分开验证，前者见 [Rust 传输测试](../../src/rust/core/tests/websocket.rs)。框架发送上限只在 Python 回归中检查。

## 新增对照

- 优先扩展同领域模块。独立场景用功能命名，在 [runner.py](runner.py) 的 `CASES` 登记并提供 `run(trial)`，返回包含 `passed` 和 `diffs` 的报告。
- 直接启动的 Chrome 用 [fixture.py](fixture.py) 管理进程、临时目录、回环服务和关闭。用 `trial.serve()` 绑定页面服务，调用一次 `trial.observe()` 获取 Chrome 结果，宿主执行与断言放在采集回调之外。普通页面可使用 [page.py](page.py) 的 `run_probe`，为领域资源扩展 `PageHandler`。Chrome 和 wheel 共享测试表达式及数据。涉及加载顺序时保留独立屏障。
- 原型探针集中在 [prototypes.py](prototypes.py)。[integration.py](integration.py) 复用探针并核对完整页面。不要让运行时代码依赖测试包。
- 不通过删减失败项目、修改超时、隐藏环境差异或重录预期获得通过。不要将报告或本机浏览器加入 Git。
