# 历史节点对照 / Historical controls

[逐节点记录](candidate/history.json)保留完整 Git SHA、两个子模块、14 个抽查文件的 Git 对象、各进程的退出码、用例数和日志 SHA-256。每版使用独立工作树。两个共同测试文件及 Capability 接线脚本在 11 版中各自只有一个 Git 对象。全部通过 4 + 5 项共同测试和接线检查。共同测试包含在模式总数内，不重复计数。

The [per-revision record](candidate/history.json) includes both submodules, 14 sampled blobs, exits, counts and log digests. Each detached checkout ran its own tests. The two shared test files and wiring script were byte-identical across all 11 revisions. The nine common tests passed and are already counted in the mode column. Wiring passed throughout.

|节点 / Revision|模式通过 / Mode passed|项目目录通过 / Project cwd passed|
|---|---:|---:|
|`dc13659a00`|9|—|
|`1be7f66c26`|20|—|
|`06640928c1`|22|—|
|`37cf5edf84`|22|—|
|`c1253ed882`|9|—|
|`8d90ae21d0`|22|—|
|`02cd0daac0`|9|18/21|
|`f2d0323a35`|22|18/21|
|`85496540c6`|22|21/21|
|`9b4680d629`|22|21/21|
|`b787a486e3`|69|21/21|

`—` 表示该节点还没有对应目录。Windows 上两个失败组各出现三次 `AttributeError: module 'os' has no attribute 'getloadavg'`。在隔离副本里只替换 `qa/project_cwd/measure.py` 为 `85496540c6` 版本，保留两个节点的原测试，均为 21/21。该兼容修复已在启动版，不计入候选收益。

A dash means the directory did not exist. The two Windows groups each reported three missing `os.getloadavg` errors. Replacing only the measurement script in private copies with its `85496540c6` revision made both original suites pass 21/21. The startup commit already includes this fix.

在抽查范围内，`dc13659a00..c1253ed882` 的 560 个提交改变了 Shell 生命周期、进程注册表、Provider、工具派发、锁文件和网关夹具。`c1253ed882..02cd0daac0` 的 179 个提交改变了工具派发及插件生命周期。两次分别从上游到合并节点的对照 `c1253ed882..8d90ae21d0` 和 `02cd0daac0..f2d0323a35` 都只有 `turn_mode.rs` 变化。`f2d0323a35..9b4680d629` 的 14 个抽查对象未变。结果只说明所列源码和夹具的变化，不能推断各节点的二进制延迟、租约或并发行为等价。

Among the sampled blobs, the 560-commit range changed Shell effects and lifecycle, the registry, provider, tool dispatch, lockfile and gateway fixture. The 179-commit range changed tool dispatch and plugin lifecycle. Each upstream-to-merge comparison changed only `turn_mode.rs` in this sample. All 14 sampled blobs matched between the second merge and startup. Source identity and Python results alone cannot establish runtime equivalence for latency, leases or concurrency.

在各隔离工作树根目录复现。最后一条仅适用于已有该目录的节点。 / Run in each isolated checkout, omitting the last command where the directory is absent.

```sh
python -B -m unittest discover -s qa -p test_auto_mode_ipc.py
python -B -m unittest discover -s qa -p test_mode_profiles_bench.py
python -B -m unittest discover -s qa -p 'test*mode*.py'
python -B scripts/capability_wiring_audit.py
python -B -m unittest discover -s qa/project_cwd -p 'test_*.py'
```
