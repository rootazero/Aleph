# Zahir 历史诊断补丁

这些补丁用于复现[提供方增量更新](../2026-12-13-zahir-provider-incremental.md)、[网关返回值复用](../2026-12-15-zahir-gateway-value-reuse-r9.md)和[到达分布](../2026-12-16-zahir-arrival-distribution.md)实验。诊断代码会改变计时或输出进程与实例信息，只在隔离的实验副本中使用。

| 目的 | 在干净副本中应用的补丁 |
| --- | --- |
| 提供方实验的五种配置 | 从 `test-plain.patch`、`test-catalog.patch`、`test-control.patch`、`test-wake.patch`、`test-life.patch` 中选一份，每种配置使用独立副本 |
| 同时观察网关响应、频道绑定和发布确认 | 先应用 `scripts/zahir_gateway_response/diagnostic.patch`，再应用本目录的 `channel.patch` |

在仓库根目录可用以下命令检查当前工作区能否应用单份补丁。实际复现实验时，将补丁放在历史检出目录之外，在该检出目录执行 `git apply` 并传入补丁的绝对路径。

```sh
git apply --check docs/superpowers/runs/2026-12-17-zahir-diagnostics/test-life.patch
```

归档时分别以 `15aa5d6f7e` 和 `0ab30f43a6` 为基线，在独立 Git 索引重放以上六种配置及原有的 `wire`、`pass3`、`discovery`、`stagger` 四种配置。两组共 20 份实验副本的 188 个文件逐字节一致，含新增文件。此检查只验证源码复现，历史测量值及适用条件见各轮报告。
