import { type Translator, messageSignal } from "../i18n";
import { computed, Scroll, signal, Text, View } from "nsh";
import { PanelAction, PanelField, PanelInput, PanelRadio, PanelRadioGroup, PanelStatus } from "../ui";
import { wakeupSessionLabels, type WakeupSession } from "./sessionWakeupFields";
import { parseDelegationReply, presetLabel, samePreset, utc, type Draft, type Preset } from "./prDelegationFields";

function parseDeadline(input: string) {
  const iso = input.trim().replace(" ", "T");
  if (!/^\d{4}-\d\d-\d\dT\d\d:\d\d(:\d\d(\.\d{3})?)?$/.test(iso)) return null;
  const ms = Date.parse(`${iso}Z`);
  return Number.isFinite(ms) && new Date(ms).toISOString().startsWith(iso) ? ms : null;
}

export function PrDelegationEditor(props: {
  sessions: WakeupSession[]; presets: Preset[]; recent: string | null; initial: Draft | null; t: Translator;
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
  const error = messageSignal(t);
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
      error.set({ key: "pr_delegations.panel.invalid_import", args: undefined });
    }
  }
  function submit() {
    const option = selected();
    const ms = parseDeadline(deadline());
    const positive = (text: string) => /^\d+$/.test(text) && Number(text) > 0 && Number(text) <= 4294967295;
    if (!option || !session() || !repository().trim() || !step().trim() || ms === null || !positive(pr()) || !positive(limit())) {
      error.set({ key: "pr_delegations.panel.invalid_fields", args: undefined });
      return;
    }
    error.set("");
    props.preview({ ...option, session: session(), repository: repository().trim(), pr: Number(pr()), step: step().trim(), deadline: ms, read_limit: Number(limit()) });
  }
  const fields = [
    { name: () => t("pr_delegations.panel.repository"), value: repository, help: () => t("pr_delegations.panel.repository_help") },
    { name: () => t("pr_delegations.panel.pr_number"), value: pr },
    { name: () => t("pr_delegations.panel.failed_step"), value: step },
    { name: () => t("pr_delegations.panel.deadline_utc"), value: deadline, help: () => t("pr_delegations.panel.deadline_help") },
    { name: () => t("pr_delegations.panel.read_limit"), value: limit },
  ];
  return <Scroll class="min-h-0 flex-1" scrollbar><View class="gap-2 p-4">
    <Text class="text-sm font-semibold text-foreground">{t("pr_delegations.panel.create")}</Text>
    <View class="flex-row flex-wrap gap-2">
      <PanelAction label={t("pr_delegations.panel.cancel_creation")} onPress={props.cancel} disabled={props.locked} />
      <PanelAction label={t("pr_delegations.panel.use_chat_draft")} onPress={() => importing.set(!importing())} expanded={importing()} disabled={props.locked} />
    </View>
    <If when={importing()}>
      <PanelField label={t("pr_delegations.panel.draft_json")} help={t("pr_delegations.panel.draft_help")}>
        <PanelInput multiline accessibilityLabel={t("pr_delegations.panel.draft_json")} value={input()} onChange={({ value }) => input.set(value)} />
      </PanelField>
      <PanelAction label={t("pr_delegations.panel.load_draft")} onPress={loadDraft} disabled={props.locked} />
    </If>
    <Text class="text-sm font-medium text-foreground">{t("pr_delegations.panel.your_session")}</Text>
    <If when={!props.sessions.length}><PanelStatus message={t("pr_delegations.panel.no_sessions")}/></If>
    <PanelRadioGroup label={t("pr_delegations.panel.your_session")}>
      <Each of={props.sessions} key={entry => entry.key}>{entry =>
        <PanelRadio label={labels().get(entry().key)!} accessibilityLabel={t("pr_delegations.panel.session_option", { name: labels().get(entry().key)! })}
          checked={session() === entry().key} disabled={props.locked} choose={() => session.set(entry().key)} />
      }</Each>
    </PanelRadioGroup>
    <Text class="text-sm font-medium text-foreground">{t("pr_delegations.panel.source_account_destination")}</Text>
    <If when={!props.presets.length}><PanelStatus message={t("pr_delegations.panel.no_presets")}/></If>
    <PanelRadioGroup label={t("pr_delegations.panel.presets")}>
      <Each of={props.presets} key={p => JSON.stringify([p.source, p.account, p.destination])}>{option =>
        <PanelRadio label={presetLabel(option())} accessibilityLabel={t("pr_delegations.panel.preset_option", { name: presetLabel(option()) })}
          checked={selected() === option()} disabled={props.locked} choose={() => preset.set(option())} />
      }</Each>
    </PanelRadioGroup>
    <Each of={fields}>{field => <PanelField label={field().name()} help={field().help?.()}>
      <PanelInput accessibilityLabel={field().name()} value={field().value()} disabled={props.locked}
        onChange={({ value }) => field().value.set(value)} />
    </PanelField>}</Each>
    <If when={error()}><PanelStatus error message={error()} /></If>
    <PanelAction tone="primary" label={t("pr_delegations.panel.preview")} disabled={props.locked || !props.presets.length || !props.sessions.length} onPress={submit} />
  </View></Scroll>;
}
