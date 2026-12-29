# pyv8c 本地性能实测

[返回首页](../README.md) · [新旧版各进程数据](../assets/paired.csv) · [新版并发梯度逐轮数据](../assets/navigation.csv) · [Trace 脚本](../tools/bench_trace.py)

## 新旧框架对照

> 以下实测与图表来自 ABI 切换前的构建，保留原始数据供参考。当前发行包只支持常规 CPython，复现脚本默认使用 3.15。

固定 32 个并发顶层页面，把仓库 [legacy](../legacy/) 与当时的 wheel 放在同一台机器上重测。吞吐倍率按同一解释器下新版的平均吞吐除以旧版两种配置中较高的平均吞吐计算。本次旧版默认模式的吞吐更高。每行均保留两个独立进程，不挑选最快单轮。

| Python | 框架及配置 | 页/秒 | P95 ms | CPU ms/页 | 运行 MiB |
| --- | --- | ---: | ---: | ---: | ---: |
| 3.15 | 旧版默认 | 90.44 | 512.66 | 14.31 | 710.72 |
| 3.15 | 旧版 4 线程 | 86.73 | 499.82 | 16.22 | 715.52 |
| 3.15 | 新版 | 744.03 | 78.66 | 17.99 | 518.79 |

新版降低了 P95 和运行时私有内存，每页 CPU 时间则高于两种旧版配置。吞吐比较包含并行度、调度、网络和 DOM 实现差异，不能将倍率归因于单个优化或语言。

- 同一回环 HTTP 服务与同一校验表达式。每个进程一个 Browser、四个 Profile、每个 Profile 八页；每页预热两次，正式五轮，每轮每页导航四次。每轮统一起止，吞吐计时含轮次同步，单次延迟从 `goto` 前到 `evaluate` 校验完成。每进程正式 640 次导航，含预热校验 2,112 个请求。共 6 个客户端进程，3,840 次正式导航、12,672 个请求。
- 依次运行旧版默认 → 旧版 4 线程 → 新版，再逆序运行一遍。旧版使用 `run_profile()`，`execution_threads=0` 在调用线程运行，`4` 时每个 Profile 分配一个执行线程。新版各顶层页面独立执行。两边各用对应格式的 Chromium 154 IDL，关闭 Trace，保留各自默认环境。旧版用 curl_cffi，新版用 wreq。未计公网、代理、TLS 或实际绘制。
- 旧版使用 `legacy/pyv8c` 的独立构建副本（源码基点 `8280e9d`），沿用 `_pyv8.pyd`，使用从旧版源码重建的 `_native.pyd`，未使用与源码不匹配的旧二进制。新版 wheel 与下方并发梯度一致。两组实验独立运行，32 页结果不混用。

### 复现新旧版对照

两份导航脚本均可用 `--python` 指定新版环境，`--baseline` 指定基线环境。`--output` 指定新结果目录，`--pages`、`--profiles`、`--rounds` 控制负载。配对测试要求页面数是 Profile 数量的整数倍；`--scale` 接受多个页面数。

按文末说明准备新版验证环境。在 `build/visit315` 安装旧版运行依赖（含 curl_cffi）。将下列路径换为包含已构建旧版 `pyv8c/` 包的目录。脚本复用[导航基准](../tools/bench_navigation.py)的 HTTP 服务、请求计数和 DOM 校验，核对导入路径及 Python 版本。

```powershell
build/visit315/Scripts/python.exe -B tools/bench_legacy.py build/bench-legacy-current/legacy-site
```

[对照脚本](../tools/bench_legacy.py)将各进程的扩展摘要、每次访问的延迟及汇总 CSV 写入 `build/runtime-ninja/nav-paired/`。CSV 中 `legacy0` 和 `legacy4` 对应旧版默认和 4 线程，`current` 对应新版；`rate` 是页/秒，`p95` 是毫秒，`cpu` 是毫秒/页，`memory` 是私有内存 MiB。

## 新版并发扩展性

以下只比较新版在不同页面数下的表现。本轮在 **32 个并发页面**时测到最高的两进程平均吞吐，为 737.72 页/秒。如果更关心延迟，8 页的 P95 约为 22 ms。这里的并发数指同时工作的顶层页面数，不是线程池大小。

### 环境与口径

- 本机日期 2026-12-29，Windows 10 x64 19045，Intel Core i7-11700K（8 核 16 线程），16 GiB 内存。CPython 3.15.0。
- 仓库基点 `22b3d86`，含未提交的工作区改动，使用同一个 wheel，SHA-256 为 `c755c43b38c2c8da5522e2f4b597c9fd73301e88b8e6a2f56460a413af836fd3`。IDL 为 `154.0.8030.0`。
- 客户端为单进程、一个 Browser、四个 Profile，页面轮流分配，单页时只有一个 Profile 有任务。独立进程提供回环 HTTP，禁用响应缓存。每次访问加载 HTML、一个阻塞脚本和一个 defer 脚本，读 DOM、累加 1 到 1,000，核对文档状态、节点文本、计算结果和每个请求路径的访问次数。计时含 `goto` 和校验用的 `evaluate`，不含建页。导航时关闭 Trace。
- 每档并发量记录两次独立进程的运行结果。每页先预热两次，再测五轮，每轮每页 `max(4, 64 // 页面数)` 次。每进程正式访问 320、640 或 1,280 次，64 页时含预热共校验 4,224 个 HTTP 请求。
- 每进程吞吐为总访问数除以五轮总墙钟时间；P95 对全部正式访问按最近秩计算；建页成本为顺序建页总时间除以页数。CPU 为客户端进程 CPU 时间，平均占用逻辑核数为每秒页数乘以每页 CPU 秒数。运行内存为五轮结束时进程私有内存的中位数，不是峰值；关闭内存取 Browser 退出后、Python 进程退出前。表格和图表取同一配置两个进程指标的算术平均。

### 吞吐、延迟和资源

![吞吐和延迟](../assets/throughput.svg)

![CPU 使用和私有内存](../assets/resources.svg)

| 页面 | Python | 页/秒 | P95 ms | 建页 ms/页 | CPU ms/页 | 逻辑核 | 运行 MiB | 关闭 MiB |
| ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 3.15 | 123.42 | 10.78 | 84.02 | 9.59 | 1.18 | 59.08 | 41.17 |
| 4 | 3.15 | 393.96 | 15.68 | 8.86 | 13.48 | 5.31 | 104.09 | 47.26 |
| 8 | 3.15 | 607.63 | 22.43 | 8.74 | 15.63 | 9.49 | 160.20 | 47.39 |
| 16 | 3.15 | 695.93 | 43.15 | 8.41 | 18.85 | 13.13 | 274.33 | 47.20 |
| 32 | 3.15 | 737.72 | 77.31 | 8.38 | 17.86 | 13.18 | 523.38 | 53.25 |
| 64 | 3.15 | 507.98 | 188.78 | 8.86 | 24.84 | 10.73 | 1298.75 | 57.75 |

**64 页波动较大。** 两个进程的吞吐分别是 248.32、767.65 页/秒。全部计入，未剔除慢轮。本轮未定位波动原因，不宜用单次峰值推算稳定容量。1 页时 3.15 的建页成本也偏高，因为该指标包含首个页面的启动成本。

## 同步调用与跟踪成本

一个空白 Page 上重复调用 `evaluate`，每种脚本先预热 100 次，结果逐次校验。时间包含 Python 调用、调度、JS 执行和返回值转换。以下为单个进程的观测，不能据此推断 V8 内核速度差异。

| 脚本 | 次数 | Python | 平均 μs | P99 μs | 调用/秒 |
| --- | ---: | --- | ---: | ---: | ---: |
| `1+1` | 15,000 | 3.15 | 7.71 | 34.1 | 129,717 |
| 10 万次整数累加 | 500 | 3.15 | 832.31 | 1,849.3 | 1,201 |

Trace 单页测试每次读取 1,024 次 `DOMRect.x`，预热两轮，正式十二轮。表中为每次 `evaluate` 耗时中位数（毫秒），不含最后的 `flush()`。控制台重定向至空设备；文件使用本地临时目录。深度模式与普通文件模式均使用默认文本风格。

| Python | 关闭 | 控制台 | 文本文件 | JSONL | 深度模式文件 |
| --- | ---: | ---: | ---: | ---: | ---: |
| 3.15 | 0.248 | 4.140 | 2.477 | 2.640 | 2.844 |

## 复现

从仓库根目录运行。按[开发规范](development/DEVELOPMENT.md)构建并验证 wheel，确保 `build/runtime-ninja/verify-315` 装入本次构建产物，所有实际执行测量的解释器各自安装 `psutil`（本轮 7.2.2）。脚本不再借用另一环境的 site-packages。串行执行，避免其他负载干扰。

```powershell
build/visit315/Scripts/python.exe tools/bench_navigation.py --scale
build/runtime-ninja/verify-315/Scripts/python.exe tools/bench_trace.py
```

`--scale` 将每个进程的原始样本保存到 `build/runtime-ninja/nav-scale/`。发布的 CSV 每行代表一轮，文件中的进程级指标在该进程的五行中重复。下列短调用脚本用 CPython 3.15 运行，输出解释器标记、每种负载的分组大小（总次数为其五倍）、平均微秒、P99 微秒和每秒调用数：

```python
import statistics
import sys
import time

from pyv8c import Browser

workloads = [
    (3000, "1+1", "2"),
    (100, "(()=>{let s=0;for(let i=0;i<100000;i++)s=(s+i)|0;return s})()", "704982704"),
]
with Browser() as browser:
    page = browser.new_page()
    for n, script, expected in workloads:
        for _ in range(100):
            assert page.evaluate(script) == expected
        times = []
        for _ in range(5 * n):
            start = time.perf_counter_ns()
            result = page.evaluate(script)
            times.append(time.perf_counter_ns() - start)
            assert result == expected
        mean = statistics.mean(times)
        p99 = sorted(times)[len(times) * 99 // 100 - 1]
        print(sys.implementation.cache_tag, n, mean / 1000, p99 / 1000, 1e9 / mean)
```
