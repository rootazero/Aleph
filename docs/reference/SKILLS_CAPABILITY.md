# Skills Capability / 技能能力

## Runtime / 运行时

The Gateway mounts one Skills provider owner and publishes the passive `skill:catalog` descriptor at boot. An eligible interactive turn, an authorized explicit `skill_list` or `skill_read`, or a Skills administration action can start `aleph-skills-provider` through private stdio. The first catalog includes locally installed and shipped skills. Official network synchronization can publish a later revision. / Gateway 启动时挂载一个 Skills 提供者所有者并发布被动的 `skill:catalog` 描述符。符合条件的交互回合、已授权的显式 `skill_list` 或 `skill_read`，以及技能管理操作，可经私有 stdio 启动子进程。首次目录可使用本地已安装和随包发布的技能，官方网络同步可在提交后更新目录。[Startup](../../src/bin/aleph-server/commands/start/mod.rs) · [Gateway owner](../../src/skill/provider/mod.rs) · [Bundled assets](../../src/bundled/extractor.rs)

The Hub's offline catalog reads a compact index generated from bundled manifests at build time. It retains skill names, descriptions and install references while leaving runtime discovery and body reads to the companion. / Hub 离线目录读取构建时从随包清单生成的索引，保留名称、描述和安装引用。运行期的技能发现及正文读取由伴随进程处理。 [Build-time index](../../build.rs) · [Hub projection](../../src/hub/official_skills.rs)

The provider receives an ordered list of roots from Core. Project, agent, user-compatibility and active plugin sources retain their identities. A complete observation publishes Skill descriptors for the exact visibility scope. `skill_list`, `skill_read` and the prompt index consume these observations. A read uses the selected source, digest and observation key and remains bounded to that source. Core checks the provider generation and the owner lease around IPC. A plugin root change invalidates observations from the previous declaration revision. Core rechecks the selected binding before applying a human slash command's tool pre-grant. Each affected tool call revalidates the lease and document digest, and falls back to the ordinary tool policy if the grant is withdrawn. / Core 下发带身份和顺序的根目录，包括项目、Agent、用户兼容目录和已启用插件。完整观测只在精确的可见性作用域发布 Skill 描述符。列表、读取和提示词索引均消费该目录。读取绑定选中来源、摘要和观测键，Core 在 IPC 前后检查提供者代次和所有者租约。插件根变更使旧声明修订的观测失效。应用人工斜杠命令的工具预授权前，Core 再次校验选中的技能绑定。每次受影响的工具调用会复核租约和正文摘要，授权撤回后按普通工具策略判定。[Scope](../../src/skill/provider/context.rs) · [Wire](../../crates/aleph-skills-provider-ipc/src/lib.rs) · [Catalog](../../crates/aleph-skills-provider/src/catalog.rs)

Core applies the skill's invocation and eligibility policy, prompt budget and operator consent for inline commands. The consent ledger and `${ALEPH_SKILL_DIR}` handling remain in `skill_read` preprocessing. Relative resource reads use `skill_read(file_name=…)`. A native Markdown CLI declaration must also satisfy the existing Markdown Tool compiler and Tool registration policy. / Core 执行技能调用与资格策略、提示词预算，以及内联命令的操作者同意检查。同意台账和 `${ALEPH_SKILL_DIR}` 展开位于 `skill_read` 预处理。相对资源经 `skill_read(file_name=…)` 读取。原生 Markdown CLI 声明还须通过既有 Markdown Tool 编译与注册策略。[Preprocessing](../../src/skill/preprocess.rs) · [Turn policy](../../src/skill/provider/turn.rs) · [Markdown Tools](../../src/skill/provider/markdown.rs)

## Management / 管理

| Entry / 入口 | Behavior / 行为 |
| --- | --- |
| `skills.status` | Passive observation of provider state and any available management catalog. / 被动读取提供者状态及可用的管理目录。 |
| `skills.refresh` | Authorized administration request to observe the installed catalog. / 已授权管理员显式刷新安装目录。 |
| `skills.update` | Persist enabled and scope settings or store the declared credential in the local Vault. Core supplies the credential only to consented inline commands for the selected skill source. / 保存启用和作用域设置，或把声明的凭证写入本地 Vault。Core 仅向选中技能来源下经过同意的内联命令提供该凭证。 |
| `skills.install`, `skills.install_dep`, `skills.remove` | Use the existing install and dependency authorization; removal checks the selected source and revokes its published view. / 沿用安装及依赖授权，删除时校验选中来源并撤销对应目录。 |
| `tools.changed` with `scope=skills` | Reports a lifecycle or catalog revision change for passive re-query. / 通知生命周期或目录修订变更，供被动重查。 |

`[skills.provider]` has `enabled = true` and `provider_revision = "bundled"` by default. `config.patch` and `config.reload` apply the committed setting. The owner preflights a candidate before retiring an active revision. A failed preflight is reported with the selected revision preserved. A successful disable withdraws leases and owned Markdown Tool bindings and awaits child reaping. / `[skills.provider]` 默认启用并选择 `bundled`。配置热更新应用已提交的设置。换版先预检候选再退出现有版本，失败时保留当前版本并反馈错误。停用撤销租约与 Markdown Tool 绑定，并等待回收子进程。[Management](../../src/gateway/handlers/skills.rs) · [Configuration](../../src/config/live_apply.rs) · [Release layout](RELEASE.md#构建与发布--build-and-publish)
