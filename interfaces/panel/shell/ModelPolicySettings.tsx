import { cleanup, Scroll, signal, Text, View, type ViewRef } from "nsh";
import { PanelAction, PanelCheck, PanelDialog, PanelRow, PanelSection, PanelSelect, PanelStatus } from "../ui";
import { newIdempotencyKey } from "../modules/chatIdempotency";
import { ModelSettingsField, ProviderSectionTitle } from "./ModelSettingsLayout";
import type { PanelSdk } from "./sdk";

type Target = { provider: string; model: string };
type Binding = { scope: "manual" | "automatic" | "delegation"; target: Target };
type Note = { target: Target; specialty?: string; note?: string };
type Policy = {
  version: string; mode: "default" | "auto"; selection: "automatic" | { ordered: Target[] } | null;
  automatic_grants: Target[]; delegation_grants: Target[]; excluded: Target[]; notes: Note[]; rebind?: Binding[]; legacy_rebind?: string[];
};
type PolicyView = Policy & {
  primary: Target | null; choices: Target[]; candidates: Target[]; legacy: string[];
  invalid: (Binding & { reason: string })[];
  legacy_invalid: { provider: string; models: string[]; reason: string }[];
};
const name = (target: Target) => `${target.provider} / ${target.model}`;
const key = (target: Target) => JSON.stringify([target.provider, target.model]);
const same = (a: Target, b: Target) => a.provider === b.provider && a.model === b.model;
const includes = (targets: Target[], target: Target) => targets.some(item => same(item, target));
const ordered = (policy: Policy) => policy.selection && policy.selection !== "automatic" ? policy.selection.ordered : [];

export function ModelPolicySettings(props: { sdk: PanelSdk; chinese: () => boolean; back(): void }) {
  const t = (en: string, zh: string) => props.chinese() ? zh : en;
  const view = signal<PolicyView | null>(null);
  const draft = signal<Policy | null>(null);
  const selected = signal<Target | null>(null);
  const busy = signal(false);
  const error = signal("");
  const saved = signal(false);
  const discard = signal<(() => void) | null>(null);
  let saveButton: ViewRef | undefined;
  let disposed = false;
  cleanup(() => { disposed = true; });
  const patch = (change: Partial<Policy>) => {
    if (busy() || !draft()) return;
    const next = { ...draft()!, ...change };
    if (next.selection !== null) delete next.legacy_rebind;
    next.rebind = next.rebind?.filter(({ scope, target }) => {
      if (scope === "manual") return includes(ordered(next), target);
      return includes(scope === "automatic" ? next.automatic_grants : next.delegation_grants, target);
    });
    draft.set(next);
    saved.set(false);
  };
  const leave = (action: () => void) => draft() === view() ? action() : discard.set(action);
  async function request(save: boolean) {
    if (busy()) return;
    busy.set(true);
    error.set("");
    saved.set(false);
    try {
      let params;
      if (save && draft()) {
        const { version, mode, selection, excluded, automatic_grants, delegation_grants, notes, rebind, legacy_rebind } = draft()!;
        params = { version, mode, selection, excluded, automatic_grants, delegation_grants, notes, rebind, legacy_rebind, idempotency_key: newIdempotencyKey() };
      }
      const result = await props.sdk.invoke(save ? "providers.model_policy.update" : "providers.model_policy.get", params) as PolicyView;
      if (disposed || !props.sdk.active()) return;
      if (!result?.version || !Array.isArray(result.choices)) throw new Error(t("Policy unavailable.", "模型策略不可用。"));
      view.set(result);
      draft.set(result);
      if (!selected() || !includes(result.choices, selected()!)) selected.set(result.choices[0] ?? null);
      saved.set(save);
    } catch (cause) {
      if (!disposed) error.set(cause instanceof Error ? cause.message : t("Policy unavailable.", "模型策略不可用。"));
    } finally {
      if (!disposed) busy.set(false);
      if (save && error()) requestAnimationFrame(() => { if (!disposed) saveButton?.focus(); });
    }
  }
  void request(false);

  const targets = () => draft() ? ordered(draft()!) : [];
  const setOrder = (list: Target[]) => patch({ selection: { ordered: list } });
  function move(index: number, offset: number) {
    const list = [...targets()];
    const next = index + offset;
    if (next < 0 || next >= list.length) return;
    [list[index], list[next]] = [list[next], list[index]];
    setOrder(list);
  }
  const noteFor = (target: Target) => draft()?.notes.find(item => same(item.target, target));
  function changeNote(target: Target, change: Partial<Note>) {
    const notes = draft()!.notes.filter(item => !same(item.target, target));
    const updated = { target, ...noteFor(target), ...change };
    if (updated.note || updated.specialty) notes.push(updated);
    patch({ notes });
  }
  const scopeName = (scope: Binding["scope"]) => scope === "manual" ? t("Manual fallback", "手动备用")
    : scope === "automatic" ? t("Automatic fallback", "自动备用") : t("Delegation", "子任务委派");
  const reason = (code: string) => ({
    mount_changed: t("Endpoint or identity changed", "端点或授权身份已变化"),
    unknown: t("Model missing", "找不到模型"), unavailable: t("Model unavailable", "模型不可用"),
    deprecated: t("Model retired", "模型已退役"),
    primary: t("Already the primary model", "与首选模型相同"), cooling: t("Cooling down", "冷却中"),
  } as Record<string, string>)[code] ?? code;
  const scopes = ["automatic_grants", "delegation_grants", "excluded"] as const;
  const check = (field: typeof scopes[number], label: string, target: () => Target) => <PanelCheck label={label}
    checked={includes(draft()![field], target())} disabled={busy()} change={enabled => {
      const next = draft()![field].filter(item => !same(item, target()));
      if (enabled) next.push(target());
      patch({ [field]: next });
    }} />;
  const rebind = (item: Binding) => {
    const { scope, target } = item;
    patch({ rebind: [...(draft()?.rebind ?? []), { scope, target }] });
  };
  const rebound = (item: Binding) => draft()?.rebind?.some(row => row.scope === item.scope && same(row.target, item.target)) ?? false;
  const options = () => {
    const list = [...(view()?.choices ?? [])];
    if (draft()) for (const target of [...scopes.flatMap(field => draft()![field]), ...draft()!.notes.map(row => row.target)]) {
      if (!includes(list, target)) list.push(target);
    }
    return list;
  };

  return <View class="min-h-0 flex-1">
    <View class="gap-2 border-b border-border px-4 py-3">
      <PanelRow>
        <PanelAction tone="quiet" label={t("Back to model providers", "返回模型提供商")} disabled={busy()} onPress={() => leave(props.back)} />
        <PanelAction label={t("Reload", "重新加载")} disabled={busy()} onPress={() => leave(() => void request(false))} />
        <PanelAction ref={button => { saveButton = button; }} tone="primary" label={t("Save policy", "保存策略")} disabled={busy() || !draft() || draft() === view()} onPress={() => void request(true)} />
      </PanelRow>
      <If when={error()}><PanelStatus error message={error()} /></If>
      <If when={saved()}><PanelStatus message={t("Policy saved.", "策略已保存。")} /></If>
      <If when={busy()}><PanelStatus message={t("Updating model policy…", "正在更新模型策略…")} /></If>
    </View>
    <Scroll class="min-h-0 flex-1" scrollbar>
      <If when={draft()}>{policy => <View class="gap-4 p-4">
        <ProviderSectionTitle>{t("Model policy", "模型策略")}</ProviderSectionTitle>
        <Text class="text-sm text-foreground">{t("Primary", "首选")} · {view()?.primary ? name(view()!.primary!) : "—"}</Text>
        <PanelRow>
          <PanelAction label={t("Default only", "仅默认模型")} disabled={busy()} selected={policy().mode === "default"}
            tone={policy().mode === "default" ? "primary" : "neutral"} onPress={() => patch({ mode: "default" })} />
          <PanelAction label={t("Auto failover", "故障自动切换")} disabled={busy()} selected={policy().mode === "auto"}
            tone={policy().mode === "auto" ? "primary" : "neutral"} onPress={() => patch({ mode: "auto" })} />
        </PanelRow>
        <Text class="text-sm text-muted-foreground">{t("Explicit model picks stay fixed. Only failures can trigger a switch.", "明确选择的模型保持固定。自动切换仅在故障时生效。")}</Text>
        <ProviderSectionTitle>{t("Active fallback order", "当前生效的备用顺序")}</ProviderSectionTitle>
        <Text class="whitespace-normal text-sm text-foreground">{view()?.candidates.map(name).join(" → ") || t("No active fallbacks", "当前没有可用备用模型")}</Text>
        <Each of={policy().selection === null ? view()?.legacy_invalid ?? [] : []}>{item => <PanelSection gap="gap-1">
          <Text class="whitespace-normal text-sm text-foreground">{t("Provider fallback", "供应商级备用")} · {item().provider}</Text>
          <Text class="text-sm text-destructive">{reason(item().reason)}</Text>
          <Text class="whitespace-normal text-sm text-muted-foreground">{t("Covers every fallback model for this provider, including future additions. Does not allow delegation.", "授权此供应商的全部备用模型，包括今后新增的模型。此授权不允许子任务委派。")}</Text>
          <Text class="whitespace-normal text-sm text-foreground">{item().models.join(" → ")}</Text>
          <If when={item().reason === "mount_changed"}>
            <PanelAction class="self-start" label={policy().legacy_rebind?.includes(item().provider) ? t("Rebind provider on save", "保存时重新授权此供应商") : t("Rebind all fallback models", "重新授权全部备用模型")}
              disabled={busy() || policy().legacy_rebind?.includes(item().provider)}
              onPress={() => patch({ legacy_rebind: [...(policy().legacy_rebind ?? []), item().provider] })} />
          </If>
        </PanelSection>}</Each>
        <Each of={view()?.invalid ?? []}>{item => <PanelSection gap="gap-1">
          <Text class="text-sm text-foreground">{scopeName(item().scope)} · {name(item().target)}</Text>
          <Text class="text-sm text-destructive">{reason(item().reason)}</Text>
          <If when={item().reason === "mount_changed"}>
            <PanelAction class="self-start" label={rebound(item()) ? t("Rebind on save", "保存时重新授权") : t("Rebind grant", "重新授权")}
              disabled={busy() || rebound(item())} onPress={() => rebind(item())} />
          </If>
        </PanelSection>}</Each>
        <ProviderSectionTitle>{t("Fallback preferences", "备用偏好")}</ProviderSectionTitle>
        <Text class="text-sm text-muted-foreground">{t("Manual entries authorize fallback only. An empty list disables fallback.", "手动加入仅授权故障回退，空列表表示没有备用。")}</Text>
        <If when={policy().selection === null}><Text class="text-sm text-foreground">{t("Legacy provider order", "旧版提供商顺序")} · {view()?.legacy.join(" → ")}</Text></If>
        <If when={policy().selection === "automatic"}><Text class="text-sm text-foreground">{t("Automatic order", "自动生成顺序")}</Text></If>
        <Each of={targets()} key={key}>{(row, index) => <View class="gap-1">
          <Text class="text-sm text-foreground">{index() + 1}. {name(row())}</Text>
          <PanelRow>
            <PanelAction label="↑" accessibilityLabel={`${t("Move up", "上移")} ${name(row())}`} disabled={busy() || index() === 0} onPress={() => move(index(), -1)} />
            <PanelAction label="↓" accessibilityLabel={`${t("Move down", "下移")} ${name(row())}`} disabled={busy() || index() === targets().length - 1} onPress={() => move(index(), 1)} />
            <PanelAction label={t("Remove", "移除")} accessibilityLabel={`${t("Remove", "移除")} ${name(row())}`} disabled={busy()} onPress={() => setOrder(targets().filter(item => !same(item, row())))} />
          </PanelRow>
        </View>}</Each>
        <If when={policy().selection && policy().selection !== "automatic" && !targets().length}><Text class="text-sm text-foreground">{t("Empty manual list", "手动列表为空")}</Text></If>
        <PanelRow>
          <PanelAction label={t("Restore automatic order", "恢复自动生成")} disabled={busy() || policy().selection === "automatic"} onPress={() => patch({ selection: "automatic" })} />
          <PanelAction label={t("Clear fallback list", "清空备用列表")} disabled={busy()} onPress={() => setOrder([])} />
        </PanelRow>
        <ProviderSectionTitle>{t("Model access and notes", "模型权限与备注")}</ProviderSectionTitle>
        <Text class="text-sm text-muted-foreground">{t("Cross-endpoint access is separate for fallback and delegation. Notes are descriptive only.", "跨端点的故障回退与子任务委派需分别授权。备注仅作说明。")}</Text>
        <Text class="text-xs text-muted-foreground">{scopeName("automatic")} · {policy().automatic_grants.map(name).join(", ") || "—"}</Text>
        <Text class="text-xs text-muted-foreground">{scopeName("delegation")} · {policy().delegation_grants.map(name).join(", ") || "—"}</Text>
        <PanelSelect label={t("Edit model", "编辑模型")} value={selected() ? key(selected()!) : null} disabled={busy()}
          items={options().map(target => ({ value: key(target), title: name(target) }))}
          onChange={value => selected.set(options().find(item => key(item) === value) ?? null)} />
        <If when={selected()}>{target => <View class="gap-3">
          <PanelAction class="self-start" label={t("Add to manual order", "加入手动备用列表")} disabled={busy() || includes(targets(), target())} onPress={() => setOrder([...targets(), target()])} />
          {check("excluded", t("Exclude from automatic order", "从自动生成顺序排除"), target)}
          {check("automatic_grants", t("Allow automatic fallback", "允许自动回退"), target)}
          {check("delegation_grants", t("Allow delegation", "允许子任务委派"), target)}
          <ModelSettingsField title={t("Specialty", "特长")} value={noteFor(target())?.specialty ?? ""} disabled={busy()} onChange={({ value }) => changeNote(target(), { specialty: value })} />
          <ModelSettingsField title={t("User note", "用户备注")} value={noteFor(target())?.note ?? ""} disabled={busy()} onChange={({ value }) => changeNote(target(), { note: value })} />
        </View>}</If>
      </View>}</If>
    </Scroll>
    <If when={discard()}>{action => <PanelDialog title={t("Discard unsaved changes?", "放弃未保存的更改？")}
      cancel={{ label: t("Cancel", "取消"), run: () => discard.set(null) }}
      confirm={{ label: t("Discard", "放弃"), tone: "danger", run: () => { const run = action(); discard.set(null); run(); } }} />}</If>
  </View>;
}
