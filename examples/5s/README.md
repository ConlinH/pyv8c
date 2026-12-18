# SteamDB / 5s

异步入口为 `5s.py`，同步入口为 `steamdb.py`，两者流程一致：打开登录页、通过 deep 接口定位复选框、点击后观察页面标题变化。

```powershell
..\.venv\Scripts\python.exe -X utf8 -B examples/5s/5s.py
..\.venv\Scripts\python.exe -X utf8 -B examples/5s/steamdb.py
```

在仓库根目录运行。默认代理 `http://127.0.0.1:6696`，等待预算 120 秒；支持 `--proxy none` 直连与 `--timeout 120`。

入口使用 `Browser(gpu_enabled=False)`，保留挑战域资源，裁剪站点的图片、样式、字体和媒体。同步入口使用 `page.sleep()` 推进页面任务。日志输出加载、点击、标题变化、目标站点完整 Cookie 和耗时。`run(proxy=..., timeout=...)` 返回 `elapsed`。

目前精简入口在点击后检测到标题变化即返回；HTTP 状态、响应正文及登录控件的完整验收需另外核对。旧实现于 2026-11-18 曾取得 `Sign In · SteamDB`、HTTP 200、35,681 字节的登录文档，这是历史验证，不是当前入口的返回结构或本次线上复测结果。

运行所需脚本由框架下载，不读取 HAR、历史 Cookie 或浏览器自动化产物。GPU 选项统一关闭页面、iframe 与 Worker 的 WebGL/WebGPU 能力，保留 CPU Canvas 2D。

## 早期只加载两个 JS 就中断的原因

Cloudflare 更新 Turnstile 检测后，`5s.py` 在加载 `chl_page/v1`（约 820 KB）和 `turnstile/api.js` 后就停止，最终定位到两处与 Chrome 不一致的行为：

1. **移除 iframe 后关闭了子页面 V8 上下文。** `chl_page/v1` 创建一个 `about:blank` iframe，保存它的 `contentWindow`，随后把 iframe 从 DOM 移除并继续使用保存的引用。Chrome 移除 iframe 只停止其定时器、动画帧、请求和嵌套 frame，保留的 `contentWindow` 仍可访问 `document`、`navigator`、`location` 和 `eval`；pyv8c 当时直接回收子页面上下文，后续访问抛出 `V8 context is closed`，挑战流程中断。现在移除时只停用子 frame 的工作，realm 保留到父页面关闭再统一释放。
2. **跨源 Window 方法缺少原生元数据。** Turnstile 的 JSVMP 通过检查 `window.parent.postMessage` 的 `name`、`length` 和 `toString()` 来识别原生方法，决定是否先把内部虚拟 Proxy 还原为普通对象再调用。pyv8c 原先返回裸 Python 方法，在 JS 中表现为名为 `fn_postMessage`、`length` 为 0 的普通函数，导致虚拟对象被直接传入 `postMessage`，V8 按规范抛出 `DataCloneError`（Chrome 同样拒绝克隆 Proxy）。现在 `close`、`focus`、`blur`、`postMessage` 具备与 Chrome 一致的 `name`、`length`、native `toString()`、不可 `new` 以及只读、不可枚举的描述符。

另核对过 Turnstile 对 `new Date("999-12-01")`、`new Date("12/1/999")` 等四位年份本地日期字符串的检测：pyv8c 内置 V8 的解析结果与 Chrome 一致，均正常返回有效日期，无需修改日期解析。相关回归测试见 `pyv8c/tests/integration/test_window_security.py`、`pyv8c/tests/integration/test_frame_removal.py` 和 `pyv8c/tests/repros/corpus.py`。
