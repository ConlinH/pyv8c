# 环境采集与验证

[离线 IDL 工具](../idl/README.md) 生成两文件定义包，无需启动浏览器。已有仓库运行包时，构建 wheel 无需重新采集。

在仓库根目录运行，Chrome 必须与定义版本完全一致。输出使用独立路径。`verify` 针对仓库归档，使用[原型对照](../../tests/chrome/README.md)复核临时产物时，显式传入运行包、环境文件和目标解释器。

```powershell
python -m tools.environment.capture --chrome build/verification/chrome154/chrome-win64/chrome.exe --idl build/idl154/definitions.zip --runtime build/runtime.zip --output build/environment.json
python -m tools.environment.verify
python -m tests.chrome.runner prototypes --chrome build/verification/chrome154/chrome-win64/chrome.exe --idl build/runtime.zip --environment build/environment.json --python build/runtime-ninja/verify-315/Scripts/python.exe --output build/compare
```

采集器将 Window 和 DedicatedWorker 的接口顺序及描述符差异写入运行包的 `exposure.json`。普通 JSON 按 `navigator`、`window`、`screen`、`intl` 分组。语言、设备、连接、电池和插件配置均在 `navigator` 下，窗口尺寸和像素比在 `window` 下，时区记录在 `intl.timezone`。连接速率随采集时间而变化。电池时间无法估计时写入 `null`。Profile 可按[配置说明](../../docs/ENVIRONMENT.md)局部覆盖。`verify` 离线检查仓库 `idls/` 和 `envs/` 是否成对，核对定义、版本与默认 UA，调用 [inspect](../../src/rust/idl/examples/inspect.rs) 还原并重压缩两个 Realm 的暴露数据，再调用 Rust 环境校验器和正式 Window 链接器。DedicatedWorker 仅校验采集数据。`prototypes` 验证 Window 反射结果，不代表所有成员的行为已经实现。
