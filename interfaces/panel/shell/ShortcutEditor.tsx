import { cleanup, keymap, signal, Text, View, type KeyEvent, type ViewRef } from "nsh";
import { APPLE, recordedChord, type BindingProblem, type ResolvedKey } from "./commands";
import type { Binding } from "./prefs";
import { PanelAction, PanelInput, panelInputClass, PanelKey, PanelRow, PanelSection, PanelStatus } from "../ui";

export type ShortcutRow = {
  id: string;
  label: string;
  resolved: ResolvedKey;
  failure: string | null;
};

export function ShortcutEditor(props: {
  row: () => ShortcutRow;
  chinese: () => boolean;
  activeRecorder: () => string | null;
  onRecord: (id: string | null) => void;
  labelOf: (id: string) => string;
  onBinding: (id: string, binding: Binding | null) => BindingProblem | null;
}) {
  const draft = signal("");
  const captured = signal("");
  const feedback = signal<BindingProblem | null>(null);
  let recordButton: ViewRef | undefined;
  let captureTarget: ViewRef | undefined;
  let saveButton: ViewRef | undefined;
  let cancelButton: ViewRef | undefined;
  const t = (en: string, zh: string) => props.chinese() ? zh : en;
  const title = () => props.row().label;
  const recording = () => props.activeRecorder() === props.row().id;
  const current = () => {
    const key = props.row().resolved.key;
    return key ? keymap.label(key) : t("None", "无");
  };
  const message = () => {
    const failure = props.row().failure;
    const problem = feedback() ?? props.row().resolved.problem ?? (failure ? { reserved: failure } : null);
    if (problem === "invalid") return t("Invalid shortcut", "无效的快捷键");
    if (problem && "conflict" in problem) {
      const owner = props.labelOf(problem.conflict);
      return t(`Conflicts with ${owner}`, `与 ${owner} 冲突`);
    }
    if (problem) return t(`Reserved by the system: ${problem.reserved}`, `系统保留：${problem.reserved}`);
    return null;
  };
  cleanup(() => { if (recording()) props.onRecord(null); });
  const endRecording = () => {
    props.onRecord(null);
    recordButton?.focus();
  };
  let captureFocused = false;
  const cancel = () => {
    feedback.set(null);
    endRecording();
  };
  const submit = (value: string) => {
    const key = value.trim().toLowerCase();
    if (!key) return;
    const problem = props.onBinding(props.row().id, { key });
    feedback.set(problem);
    if (problem) return;
    draft.set("");
    if (recording()) endRecording();
  };
  const onKeyDown = (event: KeyEvent) => {
    if (!recording() || event.repeat || event.modifiers.altGraph || /^(Process|Dead|Unidentified)$/i.test(event.key)) return;
    const { control, platform, alt, shift } = event.modifiers;
    if (!control && !platform && !alt && !shift) {
      if (event.key === "Escape") { cancel(); return; }
      if (event.key === "Tab") { (captured() ? saveButton : cancelButton)?.focus(); return; }
    }
    const key = recordedChord(event, APPLE);
    if (key) { captured.set(key); feedback.set(null); }
  };
  const setBinding = (binding: Binding | null) => {
    if (recording()) endRecording();
    feedback.set(props.onBinding(props.row().id, binding));
  };
  return (
    <PanelSection gap="gap-1.5">
      <PanelRow>
        <Text class="min-w-32 flex-1 truncate text-sm text-foreground">{title()}</Text>
        <PanelKey>{current()}</PanelKey>
        <PanelAction tone="quiet" ref={(node: ViewRef) => { recordButton = node; }}
          accessibilityLabel={t(`Record shortcut for ${title()}`, `录入 ${title()} 的快捷键`)}
          label={t("Record shortcut", "录入快捷键")}
          onPress={() => {
            captureFocused = false;
            captured.set("");
            feedback.set(null);
            props.onRecord(props.row().id);
          }} />
        <PanelInput value={draft()} onChange={({ value }) => { draft.set(value); feedback.set(null); }}
          onSubmit={() => submit(draft())} placeholder={t("New shortcut", "新快捷键")}
          accessibilityLabel={t(`Shortcut for ${title()}`, `${title()} 的快捷键`)} class="w-32 font-mono" />
        <PanelAction tone="quiet" accessibilityLabel={t(`Clear shortcut for ${title()}`, `清除 ${title()} 的快捷键`)}
          onPress={() => setBinding("cleared")} label={t("Clear", "清除")} />
        <If when={props.row().resolved.source !== "default"}>
          <PanelAction tone="quiet" accessibilityLabel={t(`Reset shortcut for ${title()}`, `恢复 ${title()} 的默认快捷键`)}
            onPress={() => setBinding(null)} label={t("Reset", "恢复默认")} />
        </If>
      </PanelRow>
      <If when={recording()}>
        <PanelRow>
          <View focusable captureKeys="all" onKeyDown={onKeyDown}
            ref={(node) => { captureTarget = node; }}
            onLayout={({ bounds }) => {
              if (captureFocused || !recording() || !captureTarget || !bounds.size.width || !bounds.size.height) return;
              captureFocused = true;
              captureTarget.focus();
            }}
            accessibilityLabel={t(`Shortcut recording for ${title()}`, `正在录入 ${title()} 的快捷键`)}
            class={`${panelInputClass()} min-w-40 flex-1 justify-center focus:border-primary`}>
            <Text class={captured() ? "font-mono text-sm text-foreground" : "text-sm text-muted-foreground"}>
              {captured() ? keymap.label(captured()) : t("Press the keys to record", "按下要录入的按键")}
            </Text>
          </View>
          <PanelAction tone="primary" ref={(node: ViewRef) => { saveButton = node; }} disabled={!captured()}
            onPress={() => submit(captured())} accessibilityLabel={t(`Save shortcut for ${title()}`, `保存 ${title()} 的快捷键`)}
            label={t("Save shortcut", "保存快捷键")} />
          <PanelAction tone="neutral" ref={(node: ViewRef) => { cancelButton = node; }} onPress={cancel}
            accessibilityLabel={t(`Cancel shortcut recording for ${title()}`, `取消录入 ${title()} 的快捷键`)}
            label={t("Cancel", "取消")} />
        </PanelRow>
      </If>
      <If when={message()}>
        {(text) => <PanelStatus error message={text()} />}
      </If>
    </PanelSection>
  );
}
