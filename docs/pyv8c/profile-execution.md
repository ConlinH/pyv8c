# 并行 Profile

[文档索引](../README.md) · [接口契约](api-contract.md)

异步入口的 `Browser(execution_threads=N)` 控制 `await browser.run_profile(callback, **options)` 使用的执行线程数。每次调用创建一个独立的 Profile，回调可以打开多个 Page。Profile 在回调完成、抛出异常或取消时关闭。

| 参数 | 作业执行位置 |
| --- | --- |
| `0`（默认） | Browser 所属的应用线程和事件循环 |
| `1` | 一个独立线程及事件循环，多个作业在同一循环协作执行 |
| `2` 及以上 | 按需创建并复用最多 `N` 个执行线程，作业轮流分配 |

该参数要求非负整数，只计算执行 Profile 作业的线程。Worker、网络和加载器各自管理所需线程。同一执行线程可协作运行多个 Profile 作业，因此应用可按内存预算限制同时提交的作业数。直接调用 `new_profile()`、`new_profile_async()` 或 `new_page()` 创建的对象仍归 Browser 的应用循环。使用 `asyncio.gather()` 或 `TaskGroup` 同时提交多个作业，才能让多个执行线程都有工作。

## 用法

```python
import asyncio

from pyv8c.async_api import Browser


async def collect(profile, name):
    page = profile.new_page()
    await page.goto(f"data:text/html,<title>{name}</title>")
    return {"title": page.evaluate("document.title")}


async def main():
    async with Browser(execution_threads=4, real_network=False) as browser:
        results = await asyncio.gather(*(
            browser.run_profile(lambda profile, name=name: collect(profile, name))
            for name in ("North", "South", "East", "West")
        ))
        print(results)


asyncio.run(main())
```

在 Browser 所属事件循环提交作业和关闭 Browser。在回调所在的事件循环使用它的 Profile、Page、DOM 和 JS 句柄。回调结果会经 JSON 序列化并复制给调用者，因此应返回普通数据。跨线程共享的 Python 状态和回调需要自行同步。浏览器关闭时会取消并等待并行作业，并回收执行线程。

`**options` 用于配置该次作业的 Profile，例如代理、环境档案和持久化目录。持久化目录独占使用，同时运行的作业应使用不同目录。启用 GeoIP 且初始化尚未完成时，先在 Browser 的应用循环调用 `new_profile_async()` 完成初始化，再提交并行作业。

## 性能实测

2026-12-01，Windows、Intel i7-11700K（8 核 16 线程）、CPython 3.15t（GIL 关闭）、`curl_cffi 0.17.0`，源码 `edf81c7`。单进程、一个 Browser、8 个并发 Profile，关闭框架缓存。本地 HTTP 页面包含 96 张卡片和外部 CSS、JS、JSON，每次访问会验证 DOM 更新、布局和 Canvas 输出，再关闭页面。

每档预热后持续发起访问约 30 秒，共 5 轮，轮间正反交替执行。各指标取 5 轮中位数，CPU 使用和私有内存仅统计浏览器进程，P95 覆盖页面创建至关闭。

| `execution_threads` | 页/秒 | 平均 CPU（逻辑核） | CPU（ms/页） | P95（ms） | 峰值私有内存（MiB） |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 0 | 6.12 | 1.03 | 170 | 1,362 | 622 |
| 1 | 6.01 | 1.04 | 172 | 1,394 | 669 |
| 2 | 9.96 | 1.95 | 195 | 877 | 829 |
| 4 | 15.26 | 3.30 | 215 | 619 | 1,038 |
| 8 | 15.77 | 4.22 | 272 | 693 | 1,125 |

这组负载下，`4` 的 P95 最低。`8` 的吞吐中位数比 `4` 高约 3.4%，每页 CPU 时间多约 26%。两档吞吐范围分别为 15.04–15.49 和 15.18–16.09 页/秒，有部分重叠。线程数应结合页面工作量、解释器模式和内存预算选取。

页面与校验逻辑见 [async_page_visits.py](../../benchmarks/async_page_visits.py)。并行测量函数见 [profile_execution.py](../../benchmarks/profile_execution.py)。
