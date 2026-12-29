# X0–X8 跨平台构建与分发

目标是在 Windows x64、Linux x86_64 和 macOS arm64 上分别生成并独立安装一份 `cp311-abi3` wheel。Windows 沿用 MSVC，Linux 首选 glibc 2.35，macOS 首选 15。最低系统版本以依赖审计和实机安装验证为准。构建解释器使用常规 CPython 3.15。

遵循 [AGENTS.md](../AGENTS.md) 和[开发规范](../docs/development/DEVELOPMENT.md)。平台差异收敛到工具链、链接、打包和必要的系统接口。Rust 持有浏览器状态，C++ 只负责 V8，Python 保留公共接口。复用当前 IDL、Environment 和 V8 15.4.68，不升级依赖，不改变已有测试口径。

| 阶段 | 工作 | 结果 |
| --- | --- | --- |
| X0 | 核对三平台 V8 SDK 缓存并运行准入检查 | Windows x64、Linux x86_64、macOS arm64 均命中 V8 15.4.68 缓存，GN、架构、ICU、链接输入和 Realm 探针通过。 |
| X1 | 统一跨平台 Python 构建入口 | 三平台均运行 `tools/verify_native.py --wheel`，共享同一套 SDK、Rust、CMake 和 wheel 验收流程。 |
| X2 | SDK 准备与缓存失效回退 | `tools.upstream.probe` 记录真实 SDK 输入。缓存未命中时工作流可按固定版本启动源码构建，本轮未重新编译 V8。 |
| X3 | Linux 原生引擎 | Ubuntu 22.04 x86_64 通过 Realm、145/154 IDL、Rust workspace 和 SDK 消费者测试。 |
| X4 | Linux wheel | 通过 `auditwheel` 生成 `manylinux_2_35_x86_64` wheel，隔离 pip 安装和运行通过。 |
| X5 | macOS Apple Silicon | macOS 15 arm64 wheel 通过架构、部署目标、动态库引用、签名和五版本安装检查。 |
| X6 | 跨平台行为 | 每个平台通过 92 项 Rust 测试、3 项原生测试、2 项 SDK 测试，五个 Python 版本各通过 80 项公开 API 测试。 |
| X7 | GitHub Actions | 源码检查和三平台 wheel 构建分离，成功后分别上传 wheel 与报告。macOS 因 runner 容量曾取消一次，重试后通过。 |
| X8 | 安装交付 | 15 个平台与 Python 版本组合完成离线 pip 安装、导入和运行。报告核对扩展、IDL、Environment、ICU、许可和源码清单。未发布到 PyPI。 |

## X0 验证方法

先查上游构建记录及归档范围，再无损还原缓存。校验目标架构、版本头、GN 配置、cppgc 微任务 ABI、ICU 与 Temporal 链接输入，最后链接并运行 V8 探针。分别记录直接可用、需补件、需重建和未验证。不能以缓存键、产物存在、旧版 wheel 可运行或另一台机器上的 SDK 成功代替实际验证。未命中时保留旧产物，避免自动覆盖或清空已有源码。

[源码检查](../.github/workflows/source-checks.yml)在推送、PR 和手动触发时执行。[Wheel 构建](../.github/workflows/wheels.yml)支持手动触发及 `pyv8c-rust`、`validation/x0-v8-sdk` 分支推送。每个平台只构建一次，读取 V8 缓存时保留原有路径顺序。缓存未命中时走源码构建，命中后校验失败则直接报告错误。各平台证据见 [X0 缓存验证记录](X0-V8-SDK-CACHE.md)。

## 安装验收

在独立虚拟环境中使用 pip 离线安装对应平台的同一份 wheel，校验包内文件、加载路径、扩展摘要和测试清单。每个环境运行 `tests/python`，三平台流水线不含 `tests/chrome`。Chrome 对照保留为单独的浏览器行为验收。工作流上传 wheel 与测试报告，不推送至 PyPI。
