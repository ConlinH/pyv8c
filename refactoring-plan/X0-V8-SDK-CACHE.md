# X0 旧 V8 SDK 缓存验证记录

验证日期为 2026-12-29。仅使用本机 Windows 与用户提供的 Ubuntu Runner，没有向 GitHub 推送或恢复远程 Actions 缓存。

| 位置 | 来源与架构 | V8 与 GN | 产物摘要 | 结果 |
| --- | --- | --- | --- | --- |
| Windows | 本机 build/v8-sdk/versions/15.4.68/v8，x64。此目录是当前本机 SDK，无法证明它就是旧 Actions 缓存 | V8 15.4.68，静态 monolith，cppgc microtask ABI，关闭 pointer compression、sandbox 和 external startup data | v8_monolith.lib sha256 b5ed81e1d2fe4cd9a8193e0246c0ed3fc82857457a6443aa5f405ace66eb1a5b；icudtl.dat sha256 a3c6d7824935e87fed17e94c2d84b7683ef360ebc5c4ea92e2ca70f361bc9314 | 新框架 Realm 和 IDL 绑定测试通过。全量 Windows 原生测试、Rust 测试和 SDK 消费者测试通过。CPython 3.15、3.11 的同一份 cp311-abi3 wheel 自检通过 |
| Linux | 用户 Runner /home/h/.cache/pyv8c-ci/v8/versions/15.4.68/v8，x86_64。旧 Runner 本地的实际缓存 | V8 15.4.68；除 Windows 对应参数外，还启用了 v8_monolithic_for_shared_library=true 与 use_sysroot=false。cppgc microtask ABI 通过 CMake 验证 | libv8_monolith.a sha256 ce5539f9aa13e4d646900859d8515af6eb307d9525d12230f176ce3b6500e6cd；icudtl.dat 与 Windows 相同。锁定构建清单的 56 个链接输入均逐项哈希吻合 | 直接从旧缓存链接共享探针，并通过 Realm 测试。仅按 Actions 缓存归档路径复制到独立验证目录后，再次链接通过。完整 C++ engine、Realm、145、154 bindings CTest 及 Cargo 81 项测试通过。生成 53 MiB 的 cp311-abi3 manylinux_2_35 wheel，在 CPython 3.15.2 隔离环境安装与 wheel 自检通过。auditwheel 识别为 manylinux_2_35_x86_64。ELF 动态导出仅有 24 个 nr_engine_ 接口，ldd -r 无缺失依赖，最高 GLIBC 符号为 GLIBC_2.35 |
| macOS | 计划中的 macos-15 arm64 Actions 缓存，本地没有 Apple Silicon Runner | 尚未从本机检查 | 旧 workflow key 保存在 .github/workflows/x0-sdk-cache-verify.yml | 未验证。Windows 和 Linux 结果不能替代 macOS 实测 |

## 验证边界

Ubuntu 上当前 Rust 工具链只有 cargo、rustc、rustdoc，没有 rustfmt 和 clippy。统一验证命令因此在格式检查阶段停止。Linux Rust workspace 测试、公开 SDK 编译和 Python wheel 自检随后使用锁定 Cargo 依赖独立完成；Rust 格式与 Clippy 目前只在 Windows 环境验证。后续 Linux CI 需使用 rust-toolchain.toml 声明的 rustfmt、clippy 组件。

## 结论

Linux 本机旧缓存可以被当前框架直接复用。CMake 的 V8 准入规则现已显式接受 Linux x86_64，并要求共享链接所需的 PIC GN 参数。Linux 已通过生产 C++ Engine、Rust workspace、两版 IDL、abi3 wheel 安装及 manylinux 标签检查。

Windows 当前本机 SDK 可以由同一套准入和全量流程构建。旧 Windows Actions 缓存还没有从 GitHub 获取，当前证据不能证明远程旧缓存可复用。macOS 缓存尚未实测，因此 X0 仍留有这两项待验证工作。

Ubuntu Runner 的 crates.io 与 GitHub 连接超时。本地验证使用仓库 Cargo.lock 和已校验的目录源副本。BoringSSL bindgen 额外需要 GCC 标准头文件目录，构建准备逻辑现从 cc/gcc 读取该目录。

Windows 日志位于 build/x0/full.log，Linux 探针日志在 build/x0/linux.log 与 build/x0/reduced.log。Linux Cargo 和 wheel 日志副本位于 build/x0/linux-artifacts/。两份机器可读探针结果在 build/x0/windows.json 和 build/x0/linux.json。GitHub Actions 草案为手动触发，本轮未推送或执行。
