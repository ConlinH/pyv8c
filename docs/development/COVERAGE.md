# Web API 覆盖报告

IDL 反射表面与行为实现分别验证。接口存在、函数签名正确或占位返回成功，均不能证明对应功能可用。面向使用者的范围说明见[功能范围与限制](../FEATURES.md)。

| 类别 | 统计含义 |
| --- | --- |
| V8 内建 | JavaScript 语言和标准内建，不计作 pyv8c Web API 实现 |
| Environment | 有效 Browser/Profile 配置产生的环境值 |
| Rust 行为 | capability、receiver、签名与 route 已链接，领域行为由 Rust 实现 |
| V8 adapter | 身份、包装器、回调、Promise 或特殊属性的引擎适配；状态与决策仍归 Rust |
| 明确占位 | 按 IDL 安装但未实现；普通占位、Promise 占位与非法构造分别处理 |
| 显式覆盖 | 用户注册的 hook，不计作框架默认能力 |

## 生成报告

```powershell
python -m tools.idl.audit --archive idls/145.0.7632.162.zip --output build/runtime/coverage/145.json
python -m tools.idl.audit --archive idls/154.0.8030.0.zip --output build/runtime/coverage/154.json
```

`tools.idl.audit` 生成指定版本的 **Window 默认计划**，不包含 Profile 显式覆盖。`installed_members` 是安装记录数，`slots` 是调用槽数。getter、setter、构造和方法调用分别统计，不能把继承复制的安装记录算成新增行为。

查询单个成员或 DedicatedWorker 时使用 [Rust 绑定查询入口](../../src/rust/bindings/README.md#按-js-成员查源码)。例如用 `DedicatedWorker:WorkerGlobalScope.fetch` 指定 Realm 和声明接口；默认查询 Window。

## 行为证据

新增实现应记录 IDL exposure 与签名、Rust capability、必要的 V8 adapter、支持子集及测试入口。检查正常结果、异常顺序、身份、回调重入、跨 Realm、导航替换和关闭；按风险选择最小回归。Chrome 对照使用匹配版本与同一 fixture，反射对照不能替代行为对照。

普通 API 复用 Rust 计划和通用桥；需要 V8 专有能力时遵守[架构边界](ARCHITECTURE.md#不能越过的边界)。占位行为见[未实现成员](../ENVIRONMENT.md#未实现成员)。
