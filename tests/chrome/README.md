# 本机 Chrome 行为对照

在仓库根目录执行 `python -m tests.chrome.runner`。只访问回环页面，使用临时用户目录。对照独立于 `tests/python`，不会随日常 pytest 自动启动 Chrome。

## 快速使用

```powershell
python -m tests.chrome.runner --list
python -m tests.chrome.runner dom
python -m tests.chrome.runner dom events storage
python -m tests.chrome.runner dom events --isolated
```

不指定场景时串行运行全部 16 个场景。`integration` 默认展开为 4 项检查，完整一轮共 19 项。`--python` 选择安装了目标 wheel 的解释器，默认使用启动命令的解释器。`prototypes` 和 `integration` 要求启动命令的解释器安装 Playwright，运行 wheel 的解释器无需安装它。

默认 IDL 来自 `idls/default.txt`。Windows 默认在 `build/verification/chrome<主版本>/chrome-win64/chrome.exe` 查找浏览器，macOS 默认使用已安装的 Google Chrome。可通过 `--chrome`、`--idl` 或环境变量 `PYV8C_CHROME`、`PYV8C_IDL` 明确指定路径。命令行优先，版本必须与运行包完全一致。`--environment` 可指定普通环境 JSON。

下面的命令使用双 ABI 验收环境中的 wheel。为不同解释器指定独立输出目录，避免覆盖结果。

```powershell
build/visit315/Scripts/python.exe -m tests.chrome.runner --chrome build/verification/chrome154/chrome-win64/chrome.exe --idl idls/154.0.8030.0.zip --python build/runtime-ninja/verify-315/Scripts/python.exe --output build/chrome/315
```

切换至 3.15t 时改用 `verify-315t` 和 `build/chrome/315t`。Chrome 145 对应 `chrome145` 和 `idls/145.0.7632.162.zip`。本机 Chrome 沙箱需要对安装目录具有读取和执行权限。焦点测试需要可交互桌面，运行中请保持测试窗口在前台。

## 浏览器复用与隔离

默认串行执行，连续的同类场景共用 Chrome 进程。默认全量顺序在正常完成时启动 6 次 Chrome，分别用于以下三组检查。

- 原型和整页采集共用一次 Playwright 启动。每次采集创建并关闭独立 BrowserContext。不同 Trace 模式复用同一份整页数据。
- 11 个普通页面共用一次直接启动的 Chrome。每项在新的顶层标签页中打开独立回环 URL，清除 opener 和来源引用。控制页仅在本轮临时用户目录中为自己的回环地址允许弹出标签页，未启用远程调试。每项结束后关闭标签页并通过 `Clear-Site-Data` 清理回环 Cookie，包括 HttpOnly。焦点用例在空白标签页可见且获得焦点后才开始导航。
- `storage` 和 `storage_restore` 各启动两次，分别验证真实关闭和重开。它们使用各自的临时用户目录。

每项仍在独立的目标 Python 子进程执行。单独运行普通场景时直接启动 Chrome。其中 DOM 和事件对照仍通过控制页准备前台标签页。按需指定多个场景时保留输入顺序，切换启动方式或发生执行异常时释放共享进程。普通标签页共享临时 Profile，缓存、权限等状态不保证与新进程相同。验证进程级状态或排查用例相互影响时使用 `--isolated`，逐次独立启动 Chrome。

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

报告写入 `<输出目录>/<Chromium 完整版本>/`，默认输出目录为 `build/chrome`。`summary.json` 记录本轮条件、总耗时、单项耗时和报告路径。共享浏览器的启动时间计入该组首项，总耗时包含最后的资源清理。失败时继续运行其余项目，任一差异、超时或异常都会让最终退出码非零。以本轮汇总列出的文件为准。

存储对照比较**相同的会话策略**。本机 Chrome for Testing 145、154 的 `chrome://prefs-internals` 显示 `session.restore_on_startup=1`（继续上次会话），pyv8c 默认不恢复。Chrome 的实验配置会影响启动偏好，因此两侧各用默认值不一定是同一条件。Chrome 在关闭时已按此偏好决定是否删除会话 Cookie，不能仅在第二次启动指定恢复。

| 场景 | Chrome 两次启动参数 | pyv8c 两次创建 Profile |
| --- | --- | --- |
| `storage` | `--disable-features=SessionRestoreInfobar`（新标签页，偏好值 5） | `persist_session_cookies=False` |
| `storage_restore` | `--enable-features=SessionRestoreInfobar:continue_session/true`，第二次另加 `--restore-last-session` | `persist_session_cookies=True` |

报告的 `chrome_session_policy` 记录参数。写入后将 Chrome 登录页的历史地址改为空白端点，避免恢复标签页时重复写入。除逐项比较请求头、`document.cookie`、localStorage 和 sessionStorage 外，还独立校验两种策略应保留的 Cookie 与 HttpOnly 可见性。若 Chrome 后续版本忽略该参数，策略检查会失败。

仅 `prototypes` 和 `integration` 支持分步采集与复用。`--trace-mode` 可选 `off`、`bindings`、`deep`、`all`。默认 `all` 在同一次采集上比较前三种模式，并用独立页面核对深度属性。`deep` 同样包含该独立页面。

```powershell
build/visit315/Scripts/python.exe -m tests.chrome.runner prototypes integration --capture-only --chrome build/verification/chrome154/chrome-win64/chrome.exe --idl idls/154.0.8030.0.zip --output build/chrome/reference
build/visit315/Scripts/python.exe -m tests.chrome.runner prototypes integration --reuse-reference --idl idls/154.0.8030.0.zip --python build/runtime-ninja/verify-315t/Scripts/python.exe --output build/chrome/reference
```

变更页面、探针、IDL 或浏览器后重新采集。原型检查只证明接口形状，行为仍需实际页面验证。

## 新增对照

- 优先扩展同领域模块。独立场景用功能命名，在 [runner.py](runner.py) 的 `CASES` 登记并提供 `run()`，返回包含 `passed` 和 `diffs` 的报告。
- 直接启动的 Chrome 用 [fixture.py](fixture.py) 管理进程、临时目录、回环服务和关闭。普通页面可使用 [page.py](page.py) 的 `run_probe`，为领域资源扩展 `PageHandler`。Chrome 和 wheel 共享测试表达式及数据。涉及加载顺序时保留独立屏障。
- 原型探针集中在 [prototypes.py](prototypes.py)。[integration.py](integration.py) 复用探针并核对完整页面。不要让运行时代码依赖测试包。
- 不通过删减失败项目、修改超时、隐藏环境差异或重录预期获得通过。不要将报告或本机浏览器加入 Git。
