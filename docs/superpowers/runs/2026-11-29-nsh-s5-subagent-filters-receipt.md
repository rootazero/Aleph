# S5 子代理树筛选与排序 / S5 Subagent tree filtering and sorting

NSH Dashboard 的 Subagents 复用 Leptos 原有的视图规则。筛选支持全部、运行中、失败和叶节点，排序支持状态、工具调用数、耗时和深度。同一会话下保留连接到匹配节点的分支，叶节点筛选则展开为平级列表。两个 Panel 共用 `shared/ui_logic/src/subagent_tree.rs`，Core 继续通过 `subagent.tree` 决定可见节点。/ NSH Dashboard Subagents uses the original Leptos rules. The four filters are all, running, failed and leaves. Sort order can use status, tool calls, duration or depth. Matching branches retain their context within a session, and the leaves filter flattens the tree. Both Panels use the same Rust projection, and Core controls visibility through the existing RPC.

`just panel-tsx-test` 通过 170 个 NSH 测试、类型检查和 46 个 Web 宿主测试。使用包含父节点、失败子节点和已完成根节点的夹具，定向测试核对筛选、顺序、事件刷新及清空旧结果。Leptos WASM `cargo check` 和 NSH Web 打包也通过。/ The Panel suite passed 170 NSH tests, type checking and 46 Web host tests. The focused test verified filtering, ordering, event refresh and removal of old rows with nested fixture data. The Leptos WASM check and NSH Web packaging also passed.

真实 Core 在 390 px Chromium 中分别走直连 TLS 和受信反代。两个场景均使用空闲 Gateway，核对失败筛选的空态、排序和恢复全部选项。切换控件期间 RPC 计数维持为 1，显式刷新后为 2，两次均返回空树。含节点的分支和顺序由上述夹具测试验证。/ Both transports used an idle real Gateway at 390 px. Each browser run checked the filtered empty state, sorting and return to All. Changing controls kept the read count at one. Refresh raised it to two, and both reads returned empty trees. The populated component fixture covered branch and order changes.

| 产物 / Artifact | SHA-256 |
| --- | --- |
| macOS debug Core | `a133f6907aba980c9295fab710b0a1d770dbd0fe5fea19e01928bdb0197f8edb` |
| Web index | `54f9226fc5ff3b462331542d604060068627f625f2f763524c2de80fc722f128` |
| `/tmp/aleph-s5-subagent-filters-direct/web-report.json` | `e8bbabf8998353f5cdcc642a49f00b73b1233748994e1e9786e40cded525b845` |
| `/tmp/aleph-s5-subagent-filters-proxy/web-report.json` | `b8b50abbc1ff07c96c802cb25d08e12d7dd5f2a5ad9be73efe96af141911c349` |
