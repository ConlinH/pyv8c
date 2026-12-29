# 构建 V8 SDK 与 Chromium Blink 绑定

从仓库根目录运行。两个目标按版本独立存放，共用 `build/v8-sdk/depot_tools`。日常编译 pyv8c 只需要 V8 SDK 和已有的 [IDL 归档](../../idls/)，无需下载 Chromium。

## V8 SDK

目标平台包括 Windows x64、Linux x86_64 和 macOS arm64。Windows 需要 Git for Windows、Visual Studio C++ 工具链及 Windows SDK。Linux 和 macOS 需要 Git、Clang、CMake、Ninja、Rust 和 Python。首次同步会下载 V8 源码与依赖并执行 gclient hooks。先确认磁盘空间与网络可用。

```powershell
python -m tools.upstream v8 --windows-sdk 10.0.26100.0 -j 8
python -m tools.upstream v8 --check
./build.ps1 -BuildDirectory build/runtime-ninja -Wheel
```

Windows 命令运行于 PowerShell。Linux x86_64 和 macOS arm64 使用各自的原生 shell 和工具链：

```sh
python3 -m tools.upstream v8 -j 8
python3 -m tools.upstream v8 --check
```

默认使用 V8 15.4.68，源码目录 `build/v8-sdk/versions/15.4.68/v8` 与 `build.ps1` 的默认 `-V8Root` 一致。Windows 可通过 `--windows-sdk` 选择 SDK 版本。Linux 目标限定 x86_64，macOS 使用 arm64。

- 首次生成 `out/pyv8-x64.release` 或 `out/pyv8-arm64.release` 时启用静态 monolith、ICU 和 Temporal，关闭指针压缩、沙箱及外置启动数据。已有 `args.gn` 会保留。
- [补丁](patches/)包含当前 Windows 版对象布局修正和 ICU 线程局部覆盖。工具识别已应用的补丁，在成功或异常返回时还原本次临时修改。不要同时在同一源码树运行多个构建。
- `--check` 通过[正式 CMake 导入规则](../../src/cmake/v8.cmake)检查头文件、cppgc 微任务队列、静态库、ICU 数据及 Rust 和 Clang 链接输入。它不下载或重编 V8。`python -m tools.upstream.probe <V8 根目录>` 还会用引擎 Realm 测试编译并链接 SDK，适合检查离线缓存能否由当前框架使用。
- 更换版本时要同时核对引擎 API、GN 参数和补丁适用性。将新源码目录通过 `./build.ps1 -V8Root <目录>` 交给框架，使用独立的 `-BuildDirectory`。非标准 `--out` 需在直接配置 CMake 时指定 `-DV8_OUT`。

## Chromium 与 IDL

```powershell
python -m tools.upstream chromium --version 154.0.8030.0 -j 8
python -m tools.upstream chromium --check
```

默认工作区为 `build/chromium/versions/154.0.8030.0`。工具在 `src/out/Bindings` 构建 `generate_bindings_all`，生成 Web IDL 数据库与 Blink 的 `v8_*.cc`。这个目标只生成绑定源码，无需编译浏览器可执行文件。

需要同时编译浏览器时使用 `python -m tools.upstream chromium --target chrome -j 8`。`--target` 可以重复指定，所有目标共用同一份 GN 配置和一次 Ninja 调用。

检查通过后，复制终端输出的 `python -m tools.idl.build ...` 命令生成定义包。命令中的 `--v8-version` 取自 Chromium 源码树中的 V8 版本头，与上面独立构建的运行时 V8 分开。生成运行包还需要[采集接口暴露数据](../environment/README.md)。

已有源码时，`--root` 指向含 `src` 的上级目录，`--out` 指定该版本的实际产物。只读检查也支持独立的 `source-manifest.json` 和 `web_idl_database.pickle` 目录。独立目录缺少 Ninja 的版本标识，需要自行确认来源。

```powershell
python -m tools.upstream chromium --check --root D:/src/chromium --out D:/src/chromium/src/out/Idl154Fresh
```

## 复用与同步

| 参数 | 用途 |
| --- | --- |
| `--list`、`--select`、`--version` | 查询近期标签、交互选择或直接指定版本 |
| `--root` | 工作区路径，V8 源码位于其下的 `v8/`，Chromium 位于 `src/` |
| `--depot-tools` | 指定共享的 depot_tools 目录 |
| `--sync-only` | 拉取指定标签并同步依赖和 hooks，跳过 GN 和编译 |
| `--sync` | 构建前重新同步，例如上次下载中断后重试 |
| `--check` | 只检查本地产物，不切换版本、不联网 |
| `--proxy`、`--no-proxy` | 为本次命令设置下载代理或禁用代理 |
| `-j`、`--jobs` | 限制同步及编译并发数，默认使用逻辑 CPU 数量 |

普通构建在源码已就绪时跳过同步，直接执行 GN 和增量构建。同步会检出指定的 Git 标签，拒绝切换含未提交修改的主仓库。不同版本建议使用默认的独立目录。
