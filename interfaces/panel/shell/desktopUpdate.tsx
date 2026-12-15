import { cleanup, effect, host, signal, Text, View, type ViewRef } from "nsh";
import { PanelAction, PanelDialog } from "../ui";

type Offer = { state: "available" | "installing" | "failed"; revision: number; version: string };
type UpdateStatus = { state: "idle"; revision: number } | Offer;

function readStatus(value: unknown): UpdateStatus | undefined {
  if (!value || typeof value !== "object" || !("revision" in value) || !("state" in value)) return;
  const { revision, state } = value;
  if (typeof revision !== "number" || !Number.isInteger(revision) || revision < 0 || revision > 0xffffffff) return;
  if (state === "idle") return { state, revision };
  if (state === "available" || state === "installing" || state === "failed") {
    if ("version" in value && typeof value.version === "string" && value.version.trim()) {
      return { state, revision, version: value.version };
    }
  }
}

export type DesktopUpdate = ReturnType<typeof createDesktopUpdate>;

export function createDesktopUpdate() {
  const status = signal<UpdateStatus | undefined>(undefined);
  let active = true;
  let lastFailure: number | undefined;
  cleanup(() => { active = false; });
  const apply = (value: unknown) => {
    const next = readStatus(value);
    const current = status();
    // The native revision wraps at u32::MAX.
    if (!active || !next || (current && ((next.revision - current.revision) | 0) <= 0)) return;
    if (next.state === "failed" || (current?.state === "installing" && next.state !== "installing")) {
      lastFailure = next.revision;
    }
    status.set(next);
  };
  const refresh = () => host.call("aleph.updateStatus", null).then(apply, () => {});
  cleanup(host.on("aleph.update.changed", apply));
  void refresh();

  async function install(offer: Offer) {
    if (!active || offer !== status() || offer.state === "installing") return;
    const pending: Offer = { ...offer, state: "installing" };
    status.set(pending);
    try {
      apply(await host.call("aleph.updateInstall", { revision: offer.revision }));
    } catch {
      if (active && status() === pending) await refresh();
    }
    if (active && status() === pending) status.set({ ...offer, state: "failed" });
  }

  function offer() {
    const current = status();
    return current?.state === "idle" ? undefined : current;
  }
  return { offer, install, lastFailure: () => lastFailure };
}

export function DesktopUpdateAction(props: { update?: DesktopUpdate; chinese: () => boolean; compact?: () => boolean }) {
  const confirming = signal<Offer | undefined>(undefined);
  let trigger: ViewRef | undefined;
  const t = (en: string, zh: string) => props.chinese() ? zh : en;
  const failed = () => props.update?.offer()?.state === "failed";
  const busy = () => props.update?.offer()?.state === "installing";
  const label = () => busy() ? t("Updating…", "更新中…") : failed() ? t("Retry", "重试") : t("Update", "更新");
  const icon = () => props.compact?.() && (!props.chinese() || busy());
  const failure = () => t("Update failed.", "更新失败。");
  const cancel = () => {
    confirming.set(undefined);
    requestAnimationFrame(() => trigger?.focus());
  };
  effect(() => {
    const target = confirming();
    if (target && target !== props.update?.offer()) cancel();
  });
  return <If when={props.update?.offer()}>{(offer) =>
    <View class={props.compact?.() ? "items-center" : "items-start gap-1"}>
      <If when={failed() && !props.compact?.()}>
        <Text class="text-xs text-destructive" accessibilityLiveRegion="polite">{failure()}</Text>
      </If>
      <PanelAction tone="primary" icon={icon()} accessibilityLabel={label()}
        label={icon() ? (busy() ? "…" : failed() ? "↻" : "↑") : label()}
        accessibilityDescription={failed() ? failure() : undefined} tooltip={failed() ? `${failure()} ${label()}` : label()}
        disabled={busy()} ref={(node: ViewRef) => { trigger = node; }} onPress={() => confirming.set(offer())} />
      <If when={confirming() === offer()}>
        <PanelDialog title={t(`Update to Aleph ${offer().version}?`, `更新到 Aleph ${offer().version}？`)}
          cancel={{ label: t("Cancel", "取消"), run: cancel }}
          confirm={{ label: t("Update and restart", "更新并重启"), run: () => {
            const target = confirming();
            confirming.set(undefined);
            if (target) void props.update?.install(target);
          } }}>
          <Text class="text-sm text-muted-foreground">{t(
            "Aleph will install the verified update and restart. You may lose unsaved changes.",
            "校验通过后将安装并重启 Aleph。未保存的更改可能会丢失。",
          )}</Text>
        </PanelDialog>
      </If>
    </View>}
  </If>;
}
