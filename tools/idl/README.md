# IDL 离线工具

日常构建直接使用 [idls/](../../idls/) 中的运行包和 [envs/](../../envs/) 中的环境文件。只有更新归档时才需要 Chromium 源码和对应版本的 Chrome。以下命令在仓库根目录执行。

## 检查归档和实现覆盖


```powershell
python -m tools.environment.verify
python -m tools.idl.audit --archive idls/154.0.8030.0.zip --output build/runtime/coverage/154.json
```

两条命令使用本地 Cargo 缓存和 release 增量目录（默认路径 `build/runtime/rust`，可用 `CARGO_TARGET_DIR` 指定）。审计直接读取 [Rust 链接计划](../../src/rust/bindings/src/linker/coverage.rs)，可选 `--idl build/idl154/schema-v2.json` 核对提取快照。仅有定义包时尚未选择暴露范围，不能统计运行时覆盖。

- `actions` 按 Realm、接口、安装位置、成员键和动作区分，例如 `Window:Response:interface:json:call` 与 `Window:Response:prototype:json:call`。属性的 get 和 set 分开，构造调用与原型上的 constructor 引用分开。
- `counts` 区分 Rust 值对象、字典、回调、服务、环境、全局引用、V8 内建、别名、反射数据、非法构造、普通未实现和未实现 Promise。别名只记录目标，不重复计算实现。已接线不等于已通过 Chrome 行为验证。
- `installed_members` 是安装记录数；`slots` 是实际调用槽数。两者统计单位不同。只统计 Window 主世界的默认计划，不含 Profile 自定义覆盖和非 IDL 全局对象。

## 生成定义包

尚未生成 Blink 绑定时，先按[上游构建指南](../upstream/README.md)执行 `python -m tools.upstream chromium`，再使用它输出的提取命令。下面的无参命令适用于已备好 `out/Idl154Fresh` 的源码树。

```powershell
python -m tools.idl.build
python -m tools.idl.build --check
```

默认生成 `build/idl154/definitions.zip`，包含 manifest.json 和 definitions.json。`--check` 比较已生成的定义包。可传入 `--output` 自定义输出；避免覆盖含 exposure.json 的正式运行包。生成后使用[同版本 Chrome 采集暴露数据](../environment/README.md)。提取快照采用 [schema v2](schema.py)，[离线编译器](compile.py) 生成标准定义 v3，证据摘要保留在 normalized/audit.json。

### 从原生 Ninja 生成目录提取 145

`--chromium-root` 必须指向匹配版本的源码（至少包含 `chrome/VERSION`、V8 版本头、Blink Web IDL 读取器及其 Python 依赖）。本机 154 源码树旁的 `out/Bindings` 是独立的 145 产物，因此这里使用已从 145 标签导出的读取器目录。其他机器请换成自己的 145 源码路径。

```powershell
python -m tools.idl.build --chromium-version 145.0.7632.162 --v8-version 14.5.201.17 `
    --chromium-root build/idl145/src --chromium-out D:/src/chromium/src/out/Bindings `
    --work-dir build/idl145/direct --check
```

首次生成时去掉 `--check`。直接读取 `gen/third_party/blink/renderer/bindings/web_idl_database.pickle`，用 `build.ninja` 的 Cronet 版本核对来源，从 `toolchain.ninja` 的 core、modules 及两组测试输入还原清单。原始 Ninja 目录只读。145 的 indexed handler 缺少两个可选回调，按未安装处理。生成后按[环境工具说明](../environment/README.md)，从 `build/idl145/direct/definitions.zip` 采集 145 运行包。

### 154 分步提取

分步命令如下。已有提取快照时从 compile 开始。

```powershell
$src = "D:/src/chromium/src"
$out = "$src/out/Idl154Fresh"
$work = "build/idl154"

python -m tools.idl.extract --chromium-root $src `
    --web-idl-database "$out/web_idl_database.pickle" `
    --bindings-dir "$out/gen/third_party/blink/renderer/bindings" `
    --source-manifest "$out/source-manifest.json" --output "$work/schema-v2.json"

python -m tools.idl.compile --idl "$work/schema-v2.json" `
    --bindings-dir "$out/gen/third_party/blink/renderer/bindings" --output-dir "$work/normalized"
python -m tools.idl.package --input-dir "$work/normalized" --output "$work/definitions.zip"
```
