# pyv8c 使用文档

从[快速上手](USAGE.md)了解 Python API，再按需求选择配置。文档描述当前功能及限制，不将 IDL 暴露的名称视为已实现能力。

| 文档 | 内容 |
| --- | --- |
| [快速上手与 Python API](USAGE.md) | 安装、Browser/Profile/Page、脚本、导航、请求、异步和取消 |
| [功能范围与限制](FEATURES.md) | DOM、事件、样式、网络、数据、Worker、存储与绘图的支持范围 |
| [环境与接口配置](ENVIRONMENT.md) | IDL 版本、Environment、Python 覆盖与占位诊断 |
| [网络配置](NETWORK.md) | 代理、超时、Profile 会话隔离、配置继承与清除 |
| [TLS 配置与预设](NETWORK-TLS-PRESETS.md) | JSON 目录、Chrome 预设、套件、扩展、证书与会话选项 |
| [运行日志](LOGGING.md) | 控制台、文件、JSONL、发布回执、背压与同步 |
| [Web API Trace](TRACE.md) | 调用采集、过滤、深度属性跟踪及离线读取 |
| [性能实测与复现](BENCHMARKS.md) | 并发导航、CPU 和内存、脚本调用与 Trace 开销 |

修改框架请先读 [AGENTS.md](../AGENTS.md)。内部架构、ABI、IDL 生成、构建和测试统一放在[开发文档](development/README.md)中。
