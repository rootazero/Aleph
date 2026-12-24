# 2026-12-24 Debian-test 西湖会话实窗补验

**2× 本轮观察到中途折返，仍有未返回和到端后返回。** 无插桩发布版 2× 共 48 轮，7 次中途折返，16 次到收起端附近才返回，2 次未返回，23 次没有采到触发区间。两次未返回均发生在 56% 左缘组，缺 GTK 事件，原因未知。独立诊断版 2× 另有 6 次中途折返，16 次到端附近才返回，26 次未触发。两个构建的 2× 折返均出现在 16% 组。不能据此断言 2× 稳定通过，也不能追认 [P16](../../../2026-12-23-desktop-p16.md) 的历史失败原因。未改产品或命中区。

## 构建与环境

- Debian 13.8 x86_64，4 vCPU、约 13.6 GiB RAM。Rust/Cargo 1.99.1、GTK 4.18.6、Python 3.13.5、NSH 0.10.0。`git archive da1862e1cb3af067a6529384dc21da568b98d01d`，另从对应 gitlink 归档 `skills` 和 `plugins`。使用 Mac `just panel-tsx-bundle` 成功后的原包。见[版本、SHA-256 和偏移](artifacts.json)及[构建摘录](build.txt)。发布与诊断宿主内均逐字节搜到 `bundle.js` 和 `capabilities.json`，偏移依次为 9302598、13580126。发布宿主不含诊断字符串，诊断宿主含 `REV `。
- 首次网关构建 49 分 46 秒，退出 101。sccache 进程意外退出，回退编译期间系统 `oom_kill` 从 12 到 13，未取得内核归因日志。核对磁盘剩余 107 GiB 后，在本轮独立根加临时 12 GiB 交换文件，关闭本次编译的 sccache，网关 `-j1` 重试用时 64 分 20 秒，宿主 `-j2` 用时 12 分 39 秒。网关成功后已单独停用并删除交换文件。诊断版在独立源码副本应用 `qa/nsh_s3_chat/sidebar_reverse_linux.patch`，仅 `vendor/nsh-platform-linux/src/{input,view}.rs` 内容不同，构建用时 1 分 21 秒。独立保存的发布二进制再次通过哈希校验。
- 独立 Xvfb、D-Bus、Openbox、XTest、AT-SPI，屏幕分别为 1600 × 1000 和 3200 × 2000，进程内 `GDK_SCALE=1` 或 `2`。使用私有 HOME、临时会话种子与本机网关，无真实账号或联网模型。输入前校验宿主路径、进程、测试身份、X11 活动窗口、焦点归属与可见边界。未改系统偏好、安全设置或系统 DPI。
- [旧入口失败](old.txt)保留了归档脚本用 `Open chat ` 查找中文会话的结果。仅在测试副本换用 `c8ede1dea2` 的 `desktop_light_fixture.py`、`desktop_light_linux.py`、`desktop_light_windows.py` 和 `sidebar_reverse_linux.py`，实际命中 `打开聊天 西湖清晨散步路线`。混用旧英文单测夹具时 `test_window_coordinates_keep_real_frame_inset_and_shift` 报 `KeyError: 'rail'`。同步 `cb582dcd6e` 的中文夹具后，`test_sidebar_reverse_linux`、`test_desktop_light_linux` 在 Debian 通过 20 项、缺 FFmpeg 跳过 1 项，在 Mac 通过 21 项。

## 左栏移动中反向点击

先跑发布版浅深两色与 1×、2×，再构建诊断版复测。每组 4 轮遍历，分别在行程严格大于 16%、56%、70% 且小于 85% 的第一个样本，按左缘内侧 2 个逻辑点或中心。保留 P16 边框换算，第二击后独立观察 750 ms，终态记录后才按需恢复。AT-SPI 按钮左缘从 215 到 7，返回容差 2，最小值 ≤9 记为到端附近。发布组按采样分类，诊断组另按同一单调微秒时间线的派发、接收节点、`onPress` 和绘制前布局分类。诊断组的采样分类与派发回放逐轮一致。

| 组名 | 轮数 | 中途折返 | 到端附近后返回 | 未返回 | 无触发样本 |
| --- | ---: | ---: | ---: | ---: | ---: |
| pilot，发布深 1× 先导 | 6 | 3 | 0 | 0 | 3 |
| release-light-1 | 24 | 15 | 4 | 0 | 5 |
| release-dark-1 | 24 | 14 | 6 | 0 | 4 |
| release-light-2 | 24 | 3 | 10 | 1 | 10 |
| release-dark-2 | 24 | 4 | 6 | 1 | 13 |
| diagnostic-light-1 | 24 | 18 | 2 | 1 | 3 |
| diagnostic-dark-1 | 24 | 17 | 2 | 0 | 5 |
| diagnostic-light-2 | 24 | 4 | 6 | 0 | 14 |
| diagnostic-dark-2 | 24 | 2 | 10 | 0 | 12 |

[逐轮记录](trials.csv)中 `observed` 为 AT-SPI 观察，`diagnosis` 为诊断证据。没有派发日志的发布组记 `unknown`，无第二击记 `no-trigger`。96 轮正式诊断中，未命中 1 次，命中未触发 0 次，触发后到端附近才返回 20 次，中途折返 41 次，34 次无触发样本。已触发第二击的诊断轮均可分类。`restored` 只记录额外恢复，未改写 `end`。

- `release-light-2` 第 15 轮、`release-dark-2` 第 21 轮采样左缘 96、80，分别请求 98、82，最终均为 7。窗口分界线终点均为 0.5，另行恢复均成功。仅凭采样不能判断有无命中。
- `diagnostic-light-1` 第 13 轮采样左缘 179，请求 181。首个 GTK 按下晚于注入 16.317 ms，根坐标 182，按钮已经移动至 [120,148)。按下、释放均在按钮外，按压目标为空，未触发侧栏 `onPress`，终点 7。另行恢复成功。
- `diagnostic-light-2` 第 1 轮采样 130，请求 132，屏幕点 (308,82)。2.802 ms 后首个 GTK 按下，根坐标 133，按钮范围 [131.5,159.5)。第二个控制器选中节点 16，释放后在注入后 15.264 ms 触发 `onPress`，随后标签从“显示侧栏”切为“隐藏侧栏”。绘制前的左缘最小 27，AT-SPI 最小 26，X11 分界线采样最小 63.5，终态为 215。该组第 4 轮同样触发，但布局左缘先到 8，分界线到 26.5，归为晚返。

每组 `<组名>.trials.jsonl.gz` 存 AT-SPI 采样起止、XTest 请求及恢复，`<组名>.trace.gz` 为诊断组原始 `REV` 行。标签改变是状态翻转的外部证据。另从测试窗口直接读取逻辑 y=4、横向前 270 点的 X11 像素，`<组名>.pixels.tsv.gz` 存读前、读后单调微秒和 Base64 原行，相同行用 `=` 引用前行。取最右侧与主区底色不同的像素横坐标除以缩放，观察分界线运动。`pixel_min` 与按钮坐标不同，按钮有最小安全间距。X11 窗口采样和绘制前布局均可能漏掉中间状态，不能证明每个物理显示帧。两类构建未做性能排名。

## 减弱动效、还原与贴底

- 仅在单次测试 HOME 的 `gtk-4.0/settings.ini` 设 `gtk-enable-animations=false`，隔离 GTK 预检返回 false。[减弱动效](reduced.csv)中，四种主题与缩放组合每组 3 次收起和 3 次展开。发布 24/24、诊断 24/24、另有 2× 浅色发布先导 `slow` 6/6。终态和标签均正确。AT-SPI 仅见 7、215，诊断布局仅见 8、216，X11 分界只出现两端。原始序列见 `<组名>.reduced.jsonl.gz`。按采样未观察到过渡。
- [布局记录](layout.json)共 4 组，每组 50 个状态。1200 × 815 最大化至 1600 × 1000 后还原，末条下缘与可见底部由 (609,693) 恢复为 (609,693)。1200 × 560 为 (354,438)。980 × 815 双栏在 1× 为 (579,663)，2× 为 (578,663)。每组连续收起、重开右工作区 20 次，不人工回底。开、合分别核对首条、末条下缘、操作区下缘和可见底部，偏差均在 2 点内。四组还原后主动上滚，均出现 `跳到底部 Ctrl+End` 与 `跳到底部`，贴底阶段均未出现。
- 每组短窗、初次窄窗及 20 次窄窗重开共 22 个状态，原 `observations` 因提问标签重复无法定位唯一视口。保存 `raw_viewport=null` 和 `duplicate_prompt_rows`。独立回放仅在父按钮名称精确为 `跳到原消息 · ` 加同一段正文时排除其子标签，再用原有层级算法定位正文视口。原始树未改。见[浅色短窗](layout-light-1-short.png)、[深色双栏 2×](layout-dark-2-reopened-01.png)、[浅色还原 2×](layout-light-2-restored.png)。
- 另以发布版 1× 采集 1200 × 815 的[浅色](capture-light.png)和[深色](capture-dark.png)，各 8 帧。因 Debian 缺 FFmpeg，使用 `desktop_light_linux._sample` 在 VM 原生采集，再在 Mac 用 `replay`、`measured_composer`、`compare_scene` 对原帧做离线检查，两组各 55/55。[检查结果](checks.json)保留 `mode=compare-only` 和 `native_passed=false`，未执行 Debian 原生一体化评分命令。

## 复核与清理

远端重写历史后，复现使用 `79247d4325` 的产品源码和 `22b94669cc` 的探针，与采集时对应文件一致。

[各次采集退出码](exits.txt)只说明采集是否结束，观察结果见表。原始窗口树、两色稳态原帧、时间戳、构建身份见 [snapshots.tar.gz](snapshots.tar.gz)。从仓库根运行以下命令，在空目录复算。需要 Python 3.12+、NumPy、Pillow、FFmpeg 和 FFprobe。

```bash
set -eu
a=docs/superpowers/runs/assets/2026-12-24-desktop-mac/linux
work=$(mktemp -d)
python3 -B "$a/unpack.py" "$work/raw"
git show 22b94669cc:qa/nsh_s3_chat/desktop_light_linux.py > "$work/desktop_light_linux.py"
PYTHONPATH="$work:qa/nsh_s3_chat" python3 -B "$a/replay.py" "$work/raw" "$work/check"
for f in checks.json layout.json trials.csv reduced.csv; do cmp "$a/$f" "$work/check/$f"; done
python3 -B "$a/unpack.py" "$work/fresh"
PYTHONPATH=qa/nsh_s3_chat python3 -B "$a/replay.py" "$work/fresh" "$work/current"
for f in checks.json trials.csv reduced.csv; do cmp "$a/$f" "$work/current/$f"; done
python3 - "$a/layout.json" "$work/current/layout.json" <<'PY'
import json, sys
old, current = [json.load(open(path)) for path in sys.argv[1:]]
count = 0
for group in old.values():
    for state in group.values():
        if isinstance(state, dict) and state.get("raw_viewport", False) is None:
            assert state["viewport"]
            state["raw_viewport"] = state["viewport"]
            count += 1
assert count == 88 and old == current
PY
```

实窗重测需独立 Debian 根。`src/` 放上述归档和 `interfaces/panel/out-bundle`，`current/qa/` 放更新过定位器的 QA 副本，`cargo/` 放离线 Cargo 配置和依赖，`tmp/`、`home/` 权限为 0700。`bundle.hash` 由 Mac 在仓库根执行 `shasum -a 256 interfaces/panel/out-bundle/{bundle.js,capabilities.json}` 得到。系统需 GTK、Xvfb、Openbox、D-Bus、wmctrl、xdotool、ImageMagick、AT-SPI 及 Python GI。本轮用 `apt-get download` 下载 `python3-numpy python3-pil python3-xlib libimagequant0 libraqm0`，用 `dpkg-deb -x` 展开到 `deps/local/`。将本目录的脚本复制至私有根，按以下顺序逐项运行并核对退出码。长构建用 `nohup`，各步骤完成后再运行下一项。

```bash
set -eu
nohup bash build.sh >build.log 2>&1 </dev/null & wait $!
bash run.sh old
REPEATS=1 bash run.sh single reverse dark 1 release pilot
bash run.sh single reduced light 2 release slow
bash run.sh release
nohup bash diagnostic.sh >diagnose.log 2>&1 </dev/null & wait $!
bash run.sh diagnostic
python3 -B verify.py
```

[采集驱动](probe.py)复用仓库夹具与反向点击循环。[发布构建](build.sh)、[分组入口](run.sh)、[诊断构建](diagnostic.sh)和[字节验证](verify.py)均来自本次隔离实验。回收后核对 433 个远端文件的 SHA-256，归档回放四份结果逐字节一致。已确认测试进程退出、交换文件不在 `/proc/swaps`，已删除并核验本轮 VM 私有根。未测 Wayland、分数缩放、系统 DPI 切换、物理输入法完整预编辑、麦克风实录、真实模型和安装包升级。
