# X0 旧 V8 SDK 缓存验证记录

验证日期为 2026-12-29。覆盖本机 Windows、用户提供的 Ubuntu Runner 和 GitHub Actions 的三平台缓存探测。

| 位置 | 来源与架构 | V8 与 GN | 产物摘要 | 结果 |
| --- | --- | --- | --- | --- |
| Windows | 本机 build/v8-sdk/versions/15.4.68/v8，x64。此目录是当前本机 SDK，无法证明它就是旧 Actions 缓存 | V8 15.4.68，静态 monolith，cppgc microtask ABI，关闭 pointer compression、sandbox 和 external startup data | v8_monolith.lib sha256 b5ed81e1d2fe4cd9a8193e0246c0ed3fc82857457a6443aa5f405ace66eb1a5b；icudtl.dat sha256 a3c6d7824935e87fed17e94c2d84b7683ef360ebc5c4ea92e2ca70f361bc9314 | 新框架 Realm 和 IDL 绑定测试通过。全量 Windows 原生测试、Rust 测试和 SDK 消费者测试通过。CPython 3.15、3.11 的同一份 cp311-abi3 wheel 自检通过 |
| Linux | 用户 Runner /home/h/.cache/pyv8c-ci/v8/versions/15.4.68/v8，x86_64。旧 Runner 本地的实际缓存 | V8 15.4.68；除 Windows 对应参数外，还启用了 v8_monolithic_for_shared_library=true 与 use_sysroot=false。cppgc microtask ABI 通过 CMake 验证 | libv8_monolith.a sha256 ce5539f9aa13e4d646900859d8515af6eb307d9525d12230f176ce3b6500e6cd；icudtl.dat 与 Windows 相同。锁定构建清单的 56 个链接输入均逐项哈希吻合 | 直接从旧缓存链接共享探针，并通过 Realm 测试。仅按 Actions 缓存归档路径复制到独立验证目录后，再次链接通过。完整 C++ engine、Realm、145、154 bindings CTest 及 Cargo 81 项测试通过。生成 53 MiB 的 cp311-abi3 manylinux_2_35 wheel，在 CPython 3.15.2 隔离环境安装与 wheel 自检通过。auditwheel 识别为 manylinux_2_35_x86_64。ELF 动态导出仅有 24 个 nr_engine_ 接口，ldd -r 无缺失依赖，最高 GLIBC 符号为 GLIBC_2.35 |
| macOS | GitHub Actions `macos-15` arm64 | V8 15.4.68，检测到 ICU 时区补丁符号 | libv8_monolith.a SHA256 `802d1acd8815c9ae5ae0b159e760e9ae50661a56d8e314457a671354e580adcd`，ICU 数据与 Windows 相同 | [旧缓存命中并通过 Realm 测试](https://github.com/ConlinH/pyv8c/actions/runs/52499083019/job/162416059207)，未覆盖完整 wheel 和 Chrome 对照 |

## 验证边界

本轮三平台 runner 均使用仓库锁定的 Rust 1.100.0、V8 15.4.68 和当前源码。缓存准入、Rust workspace、原生 CTest、SDK 消费者测试、wheel 打包和 pip 安装均已验证。缓存未命中时的 V8 源码构建路径已保留，本轮没有重新编译 V8。

## 三平台 wheel 验收

[Actions 验收](https://github.com/ConlinH/pyv8c/actions/runs/52545317895)基于提交 `be12dfa`，包含 WebSocket 和 CloseEvent。Windows 与 Linux 首次通过，macOS 因托管 runner 容量取消一次，重试后通过。三端都使用同一份仓库源码和固定 Rust 1.100.0。

| 平台 | wheel | wheel SHA-256 | V8 monolith SHA-256 | Python 验收 |
| --- | --- | --- | --- | --- |
| Windows x64 | `cp311-abi3-win_amd64` | `b007f806fef3ac20bee085b471f9c52fbecbd077c51cd0cfcee9932770b2b8d3` | `79e2089c9bb4fed8e8b151c65927dbbe00b52ef57cea520d01f45634cddd31f0` | 3.11、3.12、3.13、3.14、3.15，各 80 项通过 |
| Linux x86_64 | `cp311-abi3-manylinux_2_35_x86_64` | `db83e47e2851f0665c6cbce924575be7b6ad00d962945fc69fc2d6100237db0d` | `e4ecc5559cb7bf80b8a0651500880d071be460d90566f306825574f0f0039cb2` | 3.11、3.12、3.13、3.14、3.15，各 80 项通过 |
| macOS 15 arm64 | `cp311-abi3-macosx_15_0_arm64` | `e0af868eb6b1390c780a217258346d0553e3a0c84d17b752375ed6a5c7d4bbf9` | `802d1acd8815c9ae5ae0b159e760e9ae50661a56e8d314457a671354e580adcd` | 3.11、3.12、3.13、3.14、3.15，各 80 项通过 |

三个平台的 `icudtl.dat` SHA-256 都是 `a3c6d7824935e87fed17e94c2d84b7683ef360ebc5c4ea92e2ca70f361bc9314`。每个平台使用 pip 在五个新环境中安装同一个 wheel，检查扩展摘要、加载位置、包内资源和测试清单。三份报告均确认同一平台的五个 Python 版本加载同一扩展，且许可文件与源码一致。

三平台流水线没有运行 `tests/chrome`。Chrome 行为对照仍按 [tests/chrome](../tests/chrome/README.md) 单独执行。本轮验证覆盖缓存还原和当前源码构建，没有从零编译 V8，也没有发布到 PyPI。
