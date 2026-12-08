import { cleanup, Scroll, signal, Text, View } from "nsh";
import { Progress } from "nsh/base";
import { PANEL_CARD, PANEL_PAGE_BODY, PanelAction, PanelHeader } from "../shell/panelLook";
import { type PanelSdk, RpcError } from "../shell/sdk";

const STATUS = {
  missing: { symbol: "×", en: "Missing", zh: "缺失", color: "text-muted-foreground" },
  bootstrapping: { symbol: "…", en: "Installing", zh: "正在安装", color: "text-primary" },
  ready: { symbol: "✓", en: "Ready", zh: "就绪", color: "text-green-700 dark:text-green-400" },
  stale: { symbol: "?", en: "Needs verification", zh: "需要验证", color: "text-amber-600 dark:text-amber-400" },
  unsupported: { symbol: "⊘", en: "Unsupported on this Gateway", zh: "此 Gateway 不支持此运行时", color: "text-muted-foreground" },
};

type Runtime = {
  name: string;
  status: Exclude<keyof typeof STATUS, "unsupported">;
  bin_path?: string | null;
  version?: string | null;
  llm_hint?: string | null;
  deps?: string[];
  supported_on_current_os: boolean;
};

type InstallState =
  | { phase: "submitting" | "installing"; attempt?: symbol }
  | { phase: "failed" | "unconfirmed"; detail: string };

function inProgress(state?: InstallState) {
  return state?.phase === "submitting" || state?.phase === "installing";
}

export function Runtimes(props: { sdk: PanelSdk; chinese?: () => boolean }) {
  const { sdk } = props;
  const t = (en: string, zh: string) => props.chinese?.() ? zh : en;
  const rows = signal<Runtime[] | null>(null);
  const pending = signal(false);
  const failure = signal<string | null>(null);
  const installs = signal(new Map<string, InstallState>());
  let listRevision = 0;
  let mounted = true;
  cleanup(() => { mounted = false; });
  const active = () => mounted && sdk.active();
  const refused = (error: unknown) => error instanceof RpcError && error.code === -32000;
  const adminRequired = () => t("Runtime settings require administrator permission.", "运行时设置需要管理员权限。");
  const unconfirmed = () => t("Could not confirm runtime installation.", "无法确认运行时安装状态。");

  async function load(method: "runtimes.list" | "runtimes.refresh") {
    if (!active()) return;
    const revision = ++listRevision;
    const current = () => active() && revision === listRevision;
    pending.set(true);
    failure.set(null);
    try {
      const response = await sdk.invoke(method) as { runtimes?: Runtime[] } | null;
      if (!current()) return;
      if (!Array.isArray(response?.runtimes)) throw new Error("Missing runtime inventory");
      rows.set(response.runtimes);
      const next = new Map(installs());
      for (const runtime of response.runtimes) {
        const installation = next.get(runtime.name);
        // A probe can report Missing while the installer is still running.
        if (installation?.phase !== "installing" || installation.attempt !== undefined) continue;
        if (runtime.status === "ready" || runtime.status === "stale") next.delete(runtime.name);
      }
      installs.set(next);
    } catch (error) {
      if (!current()) return;
      rows.set(null);
      if (refused(error)) {
        installs.set(new Map());
        failure.set(adminRequired());
      } else {
        failure.set(t("Could not load runtimes.", "无法加载运行时列表。"));
      }
    } finally {
      if (current()) pending.set(false);
    }
  }

  function setInstall(name: string, state?: InstallState) {
    const next = new Map(installs());
    if (state) next.set(name, state);
    else next.delete(name);
    installs.set(next);
  }

  async function install(name: string) {
    if (!active() || pending() || inProgress(installs().get(name))) return;
    const attempt = Symbol();
    setInstall(name, { phase: "submitting", attempt });
    const current = () => {
      if (!active()) return;
      const state = installs().get(name);
      if (state && "attempt" in state && state.attempt === attempt) return state;
    };
    try {
      const result = await sdk.invoke("runtimes.install", { capability: name }) as { accepted?: boolean } | null;
      if (!current()) return;
      if (result?.accepted !== true) throw new Error("Installation was not accepted.");
      setInstall(name, { phase: "installing" });
      void load("runtimes.list");
    } catch (error) {
      const state = current();
      if (!state) return;
      if (state.phase === "installing") {
        setInstall(name, { phase: "installing" });
        void load("runtimes.list");
      } else if (refused(error)) {
        setInstall(name, { phase: "failed", detail: adminRequired() });
      } else {
        setInstall(name, { phase: "unconfirmed", detail: unconfirmed() });
        void load("runtimes.list");
      }
    }
  }

  cleanup(sdk.on("runtimes.install.progress", ({ topic, data }) => {
    if (!active() || topic !== "runtimes.install.progress") return;
    const event = data as { step?: string; status?: string; error?: string; stderr?: string } | null;
    const name = event?.step;
    if (typeof name !== "string" || !name) return;
    switch (event.status) {
      case "started": {
        const state = installs().get(name);
        setInstall(name, { phase: "installing", attempt: state && "attempt" in state ? state.attempt : undefined });
        break;
      }
      case "failed":
        setInstall(name, { phase: "failed", detail: event.error || event.stderr || t("Installation failed.", "安装失败。") });
        void load("runtimes.list");
        break;
      case "done":
        setInstall(name);
        void load("runtimes.list");
        break;
    }
  }));
  cleanup(sdk.on("connection.", ({ topic }) => {
    if (topic === "connection.warning" || topic === "connection.stale") void load("runtimes.list");
  }));
  void load("runtimes.list");

  return <>
    <PanelHeader title={t("Runtimes", "运行时")}>
      <PanelAction onPress={() => void load("runtimes.refresh")} disabled={pending()}><Text>{t("Rescan runtimes", "重新扫描运行时")}</Text></PanelAction>
    </PanelHeader>
    <View class={PANEL_PAGE_BODY}>
      <Text class="text-muted-foreground">{t("View the language runtimes and command-line tools available to Aleph. Install missing components here.", "查看 Aleph 可用的语言运行时和命令行工具，并安装缺失组件。")}</Text>
      <If when={pending()}><Text class="text-muted-foreground">{t("Checking runtimes…", "正在检查运行时…")}</Text></If>
      <If when={failure()}><Text class="text-destructive">{failure()}</Text></If>
      <Scroll class="min-h-0 flex-1" scrollbar>
        <View class="gap-2">
          <If when={rows()?.length === 0}><Text class="text-muted-foreground">{t("No runtimes listed by the Gateway.", "Gateway 未列出运行时。")}</Text></If>
          <Each of={rows() ?? []} key={(runtime) => runtime.name}>
            {(runtime) => {
              const state = () => installs().get(runtime().name);
              const installing = () => inProgress(state()) || runtime().status === "bootstrapping";
              const status = () => {
                const entry = runtime();
                if (installing()) return STATUS.bootstrapping;
                if (entry.status === "missing" && !entry.supported_on_current_os) return STATUS.unsupported;
                return STATUS[entry.status];
              };
              const installationLabel = () => t(`Installing ${runtime().name}…`, `正在安装 ${runtime().name}…`);
              const detail = () => {
                const operation = state();
                return operation && "detail" in operation ? operation.detail : undefined;
              };
              return <View class={`${PANEL_CARD} gap-2 p-3`}>
                <View class="flex-row flex-wrap items-start justify-between gap-2">
                  <View class="min-w-0 flex-1 flex-row items-start gap-2">
                    <View accessibilityElementsHidden={true}>
                      <Text class={`font-mono font-semibold ${status()?.color ?? "text-muted-foreground"}`}>{status()?.symbol ?? "?"}</Text>
                    </View>
                    <View class="min-w-0 flex-1 gap-1">
                      <View class="flex-row flex-wrap items-baseline gap-2">
                        <Text class="font-semibold text-foreground">{runtime().name}</Text>
                        <If when={runtime().version}>{(version) => <Text class="text-xs text-muted-foreground">{version()}</Text>}</If>
                      </View>
                      <Text class={`text-sm ${status()?.color ?? "text-foreground"}`}>{t(status()?.en ?? runtime().status, status()?.zh ?? runtime().status)}</Text>
                      <If when={runtime().bin_path}>{(path) => <Text class="font-mono text-xs text-muted-foreground">{path()}</Text>}</If>
                      <If when={runtime().llm_hint}>{(hint) => <Text class="text-sm text-muted-foreground">{hint()}</Text>}</If>
                      <If when={runtime().deps?.length}><Text class="text-xs text-muted-foreground">{t("Dependencies", "依赖项")} · {runtime().deps?.join(", ")}</Text></If>
                    </View>
                  </View>
                  <If when={runtime().status === "missing" && runtime().supported_on_current_os}>
                    <PanelAction disabled={installing() || pending()} onPress={() => void install(runtime().name)}>
                      <Text>{installing() ? installationLabel() : t(`Install ${runtime().name}`, `安装 ${runtime().name}`)}</Text>
                    </PanelAction>
                  </If>
                </View>
                <If when={runtime().status === "missing" && !runtime().supported_on_current_os}>
                  <Text class="text-muted-foreground">{t("Manual installation required. Automatic installation is unavailable on this Gateway.", "需要手动安装。此 Gateway 不支持自动安装。")}</Text>
                </If>
                <If when={installing() && runtime().supported_on_current_os}>
                  <Progress value={0} indeterminate accessibilityLabel={installationLabel()} />
                </If>
                <If when={detail()}>{(message) => <Text class="text-destructive">{message()}</Text>}</If>
              </View>;
            }}
          </Each>
        </View>
      </Scroll>
    </View>
  </>;
}
