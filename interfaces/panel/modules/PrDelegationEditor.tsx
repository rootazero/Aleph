import { computed, Scroll, signal, Text, View } from "nsh";
import { PanelAction, PanelField, PanelInput, PanelRadio, PanelRadioGroup, PanelStatus } from "../ui";
import { wakeupSessionLabels, type WakeupSession } from "./sessionWakeupFields";
import { parseDelegationReply, presetLabel, samePreset, utc, type Draft, type Preset, type Translate } from "./prDelegationFields";

function parseDeadline(input: string) {
  const iso = input.trim().replace(" ", "T");
  if (!/^\d{4}-\d\d-\d\dT\d\d:\d\d(:\d\d(\.\d{3})?)?$/.test(iso)) return null;
  const ms = Date.parse(`${iso}Z`);
  return Number.isFinite(ms) && new Date(ms).toISOString().startsWith(iso) ? ms : null;
}

export function PrDelegationEditor(props: {
  sessions: WakeupSession[]; presets: Preset[]; recent: string | null; initial: Draft | null; t: Translate;
  locked: boolean; preview: (draft: Draft) => void; cancel: () => void;
}) {
  const { t, initial } = props;
  const labels = computed(() => wakeupSessionLabels(props.sessions));
  const session = signal(initial?.session ?? (props.recent && labels().has(props.recent) ? props.recent : ""));
  const preset = signal<Preset | null>(initial);
  const repository = signal(initial?.repository ?? "");
  const pr = signal(initial ? String(initial.pr) : "");
  const step = signal(initial?.step ?? "");
  const deadline = signal(initial ? utc(initial.deadline).replace(" UTC", "") : "");
  const limit = signal(initial ? String(initial.read_limit) : "");
  const importing = signal(false);
  const input = signal("");
  const error = signal("");
  const selected = () => {
    const option = preset();
    return option && props.presets.find(current => samePreset(current, option));
  };
  function loadDraft() {
    try {
      const reply = parseDelegationReply(JSON.parse(input()));
      if (reply.result !== "draft" || !labels().has(reply.draft.session) || !props.presets.some(p => samePreset(p, reply.draft))) throw new Error();
      const d = reply.draft;
      session.set(d.session);
      preset.set(d);
      repository.set(d.repository);
      pr.set(String(d.pr));
      step.set(d.step);
      deadline.set(utc(d.deadline).replace(" UTC", ""));
      limit.set(String(d.read_limit));
      error.set("");
      input.set("");
      importing.set(false);
    } catch {
      error.set(t("Check the draft, owned session and current preset.", "请核对草稿、本人会话和当前预置组合。"));
    }
  }
  function submit() {
    const option = selected();
    const ms = parseDeadline(deadline());
    const positive = (text: string) => /^\d+$/.test(text) && Number(text) > 0 && Number(text) <= 4294967295;
    if (!option || !session() || !repository().trim() || !step().trim() || ms === null || !positive(pr()) || !positive(limit())) {
      error.set(t("Choose a session and preset, complete all fields and check the UTC deadline and positive numbers.",
        "请选择会话和预置组合，补齐所有字段，检查 UTC 截止时间及正整数。"));
      return;
    }
    error.set("");
    props.preview({ ...option, session: session(), repository: repository().trim(), pr: Number(pr()), step: step().trim(), deadline: ms, read_limit: Number(limit()) });
  }
  const fields = [
    { name: () => t("Repository", "仓库"), value: repository, help: "owner/repo" },
    { name: () => t("PR number", "PR 编号"), value: pr },
    { name: () => t("Failed step", "失败步骤"), value: step },
    { name: () => t("Deadline (UTC)", "截止时间 (UTC)"), value: deadline, help: "YYYY-MM-DD HH:mm" },
    { name: () => t("Read limit", "读取上限"), value: limit },
  ];
  return <Scroll class="min-h-0 flex-1" scrollbar><View class="gap-2 p-4">
    <Text class="text-sm font-semibold text-foreground">{t("Create PR delegation", "创建 PR 委托")}</Text>
    <View class="flex-row flex-wrap gap-2">
      <PanelAction label={t("Cancel creation", "取消创建")} onPress={props.cancel} disabled={props.locked} />
      <PanelAction label={t("Use chat draft", "使用聊天草稿")} onPress={() => importing.set(!importing())} expanded={importing()} disabled={props.locked} />
    </View>
    <If when={importing()}>
      <PanelField label={t("Chat draft JSON", "聊天草稿 JSON")} help={t("Paste the complete v1 draft reply.", "粘贴完整的 v1 草稿回复。")}>
        <PanelInput multiline accessibilityLabel={t("Chat draft JSON", "聊天草稿 JSON")} value={input()} onChange={({ value }) => input.set(value)} />
      </PanelField>
      <PanelAction label={t("Load draft", "载入草稿")} onPress={loadDraft} disabled={props.locked} />
    </If>
    <Text class="text-sm font-medium text-foreground">{t("Your session", "本人会话")}</Text>
    <If when={!props.sessions.length}><PanelStatus message={t("No owned sessions. Start a chat first.", "没有本人会话，请先开始聊天。")}/></If>
    <PanelRadioGroup label={t("Your session", "本人会话")}>
      <Each of={props.sessions} key={entry => entry.key}>{entry =>
        <PanelRadio label={labels().get(entry().key)!} accessibilityLabel={`${t("Delegation session", "委托会话")} ${labels().get(entry().key)}`}
          checked={session() === entry().key} disabled={props.locked} choose={() => session.set(entry().key)} />
      }</Each>
    </PanelRadioGroup>
    <Text class="text-sm font-medium text-foreground">{t("Source · Account · Destination", "来源 · 账户 · 通知位置")}</Text>
    <If when={!props.presets.length}><PanelStatus message={t("No presets. Check the source and refresh.", "没有可用预置，请检查来源后刷新。")}/></If>
    <PanelRadioGroup label={t("Delegation presets", "委托预置")}>
      <Each of={props.presets} key={p => JSON.stringify([p.source, p.account, p.destination])}>{option =>
        <PanelRadio label={presetLabel(option())} accessibilityLabel={`${t("Preset", "预置")} ${presetLabel(option())}`}
          checked={selected() === option()} disabled={props.locked} choose={() => preset.set(option())} />
      }</Each>
    </PanelRadioGroup>
    <Each of={fields}>{field => <PanelField label={field().name()} help={field().help}>
      <PanelInput accessibilityLabel={field().name()} value={field().value()} disabled={props.locked}
        onChange={({ value }) => field().value.set(value)} />
    </PanelField>}</Each>
    <If when={error()}><PanelStatus error message={error()} /></If>
    <PanelAction tone="primary" label={t("Preview delegation", "预览委托")} disabled={props.locked || !props.presets.length || !props.sessions.length} onPress={submit} />
  </View></Scroll>;
}
