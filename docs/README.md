# pyv8c 使用指南

pyv8c 当前版本为 1.0.0b1 测试版。它是嵌入 Python 进程的浏览器环境运行时。用 `Browser` 选择接口版本，用 `Profile` 隔离会话，在 `Page` 中加载 HTML 和执行 JavaScript。初次使用从[安装与离线示例](USAGE.md#安装与运行环境)开始。

| 我想做什么 | 从这里开始 |
| --- | --- |
| 加载页面、读取 JS 结果、等待元素、点击或并发执行 | [Python API](USAGE.md) · [异步调用与取消](USAGE.md#异步调用与取消) |
| 判断某个浏览器接口能否实际使用 | [功能范围与限制](FEATURES.md) · [未实现成员的返回值与诊断](ENVIRONMENT.md#未实现成员) |
| 切换 Chrome 接口、设置语言与设备、用固定值、Python 类或 JS 覆盖成员 | [环境与接口配置](ENVIRONMENT.md) |
| 配置代理、设置超时、区分宿主请求与页面 Fetch | [网络传输](NETWORK.md) · [请求方式](USAGE.md#页面导航与宿主请求) · [TLS 预设](NETWORK-TLS-PRESETS.md) |
| 保存 Cookie 和本地存储 | [会话持久化](USAGE.md#会话持久化) |
| 排查请求、导航、事件和关闭时序 | [运行日志](LOGGING.md#框架-debug--trace) |
| 查看脚本调用了哪些 Web API，定位文件与行列 | [Web API Trace](TRACE.md) · [离线读取](TRACE.md#离线读取) |
| 了解性能数据的测试条件，复测当前版本 | [性能实测与复现](BENCHMARKS.md) |

**开发框架**：先读 [AGENTS.md](../AGENTS.md)，再查看[开发文档](development/README.md)中的架构、构建、绑定与测试说明。
