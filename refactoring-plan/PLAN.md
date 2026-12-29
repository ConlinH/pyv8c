# X0–X8 跨平台构建与分发

目标是在 Windows x64、Linux x86_64 和 macOS arm64 上分别生成并独立安装一份 `cp311-abi3` wheel。Windows 沿用 MSVC，Linux 首选 glibc 2.35，macOS 首选 15。最低系统版本以依赖审计和实机安装验证为准。构建解释器使用常规 CPython 3.15。

遵循 [AGENTS.md](../AGENTS.md) 和[开发规范](../docs/development/DEVELOPMENT.md)。平台差异收敛到工具链、链接、打包和必要的系统接口。Rust 持有浏览器状态，C++ 只负责 V8，Python 保留公共接口。复用当前 IDL、Environment 和 V8 15.4.68，不升级依赖，不改变已有测试口径。

| 阶段 | 工作 | 通过条件 | 状态 |
| --- | --- | --- | --- |
| X0 | 核对旧三平台缓存、建立 SDK 准入检查 | 分别记录缓存来源、平台、版本、GN 参数、补丁、ICU、链接输入与实际链接运行结果 | Windows 本机 SDK 与 Linux 旧缓存通过，Windows 远程缓存和 macOS 仍待实测 |
| X1 | 统一跨平台 Python 构建入口及工具发现 | 共用增量目录，保留 Windows 便捷入口，三端输出相同结构的构建清单 | Windows 入口已通过原生 CTest、wheel 与 3.11/3.15 自检，Linux 入口已通过，macOS 未实测 |
| X2 | 补齐 V8 构建、缓存与缺失依赖处理 | 分平台固定 GN、工具链、补丁及缓存标识，冷构建和缓存命中均执行相同校验 | Windows 已生成 SDK cache key 与 manifest，Linux 旧缓存准入通过；冷构建与 macOS 仍待实测 |
| X3 | Linux 原生引擎 | 解决 PIC、ELF 导出、Temporal 与 Rust 标准库冲突，验证 Realm 和两版 IDL | Ubuntu x86_64 旧 SDK、Realm、两版 IDL、Cargo 与 SDK 测试通过 |
| X4 | Linux wheel | 检查 `$ORIGIN` 和 auditwheel，清洁环境离开源码与 SDK 后可安装、导入和运行 | Linux 3.15.2 隔离安装、自检和 manylinux_2_35 标签通过，独立分发验收仍待发布环境 |
| X5 | macOS Apple Silicon | 核对 Mach-O 架构、最低系统版本、动态库路径、依赖和签名，验证原生测试与 wheel | 已补齐 macOS 构建分支、wheel glob、RPATH 与工作流草案；无 macOS 实机，验收保留未完成 |
| X6 | 跨平台行为 | 覆盖并发关闭、存储、网络、日志、Worker、iframe 和模块加载，按规范进行 Chrome 对照 | Windows 77 项 Python 测试及 145/154 CTest 通过；Linux 既有 81 项 Rust 与 wheel 自检通过，完整 Linux Chrome 矩阵待 Ubuntu 复验 |
| X7 | GitHub Actions | 三平台独立构建与缓存，区分日常验证和发布验收，失败保留可定位的报告 | 已保留手动缓存验证 workflow 草案；未推送、未运行，三平台 CI 验收待后续 |
| X8 | 发布验收 | 日常每平台同一 wheel 跑 3.11 与 3.15，发布前覆盖 3.11–3.15、依赖审计、许可及安装文档 | Windows cp311-abi3 wheel 已在 3.11/3.15 自检，Linux 3.15.2 已通过；正式发布矩阵和 macOS 仍待完成 |

## X0 验证方法

先查上游构建记录及归档范围，再无损还原缓存。校验目标架构、版本头、GN 配置、cppgc 微任务 ABI、ICU 与 Temporal 链接输入，最后链接并运行 V8 探针。分别记录直接可用、需补件、需重建和未验证。不能以缓存键、产物存在、旧版 wheel 可运行或另一台机器上的 SDK 成功代替实际验证。未命中时保留旧产物，避免自动覆盖或清空已有源码。

本轮证据见 [X0 缓存验证记录](X0-V8-SDK-CACHE.md)。tools/upstream.probe 已能以正式 CMake 规则编译 SDK 并运行 Realm 测试。GitHub Actions 的缓存恢复草案只支持手动触发。本轮临时分支 validation/x0-v8-sdk 已推送并随后删除。GitHub API 拒绝从仅存在于临时分支的 workflow_dispatch 调度（workflow 未登记在默认分支，返回 404），因此没有伪造远程结果。

## 本轮临时验证

- 临时分支 `validation/x0-v8-sdk` 已创建、推送并删除，最终工作区已回到 `pyv8c-rust`。
- GitHub workflow 文件随本地提交 `49724db` 保留在当前分支。
- 远程 Actions 未运行。GitHub 仅允许调度默认分支已登记的 workflow，临时分支上的新 workflow 返回 404。若要运行三平台矩阵，需要先将 workflow 合并到默认分支或由仓库管理员在默认分支登记，当前用户要求不执行该操作。
- macOS Apple Silicon 没有实机，X5 的 Mach-O、签名、wheel 和 Chrome 验收仍未完成。


## GitHub 临时矩阵验证记录

临时分支 `validation/x0-v8-sdk` 已按 push 触发运行三平台矩阵，随后已删除。macOS 15 runner 的 SDK 缓存命中，`tools.upstream.probe` 成功；Windows 与 Ubuntu 的精确历史缓存未命中，workflow 已改为记录 miss 而不是伪造通过。Windows/Ubuntu 本地验证结果仍以 X0 文档中的实测为准。

本次远程运行还暴露并修复了 workflow 的 Windows 环境变量和 Linux 缓存路径假设。最终 workflow 保留手动触发和临时分支 push 触发，缓存缺失会生成诊断 artifact。没有将缓存 miss 当作平台构建通过。
