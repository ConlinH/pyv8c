# 开发文档

修改前先读根目录 [AGENTS.md](../../AGENTS.md)。其中的架构约束继续适用于整个仓库。已有参数、结果和引擎能力足够时，新增普通 Web API 只改 Rust。

| 文档 | 用途 |
| --- | --- |
| [架构与职责边界](ARCHITECTURE.md) | 数据流、状态所有权、调度、生命周期和不能越过的边界 |
| [准备 V8 与 Chromium](../../tools/upstream/README.md) | 获取上游源码、构建 V8 SDK、生成 Blink 绑定及检查已有产物 |
| [开发规范与构建验收](DEVELOPMENT.md) | 目录放置、依赖准备、增量构建、SDK 与同一 wheel 的 3.15/3.11 验收 |
| [原生 ABI 与所有权](ABI.md) | 跨 DLL 布局、借用、分配释放和版本规则 |
| [IDL 定义与绑定](IDL.md) | 归档格式、签名链接、定义生成及精确版本 Chrome 对照 |
| [本机 Chrome 对照](../../tests/chrome/README.md) | 场景选择、双版本验证、证据复用与差异排查 |
| [覆盖报告方法](COVERAGE.md) | 实现类别、审计命令与行为证据 |
| [网络与 TLS 验证](NETWORK-TESTING.md) | ClientHello、套件真实握手、会话恢复与专项验证 |

用户可观察的行为与限制集中在[使用文档](../README.md)。实现变化时同步更新对应功能页；临时报告、一次构建的统计和排查记录写入 `build/`，不追加到用户说明。
