import { cleanup, keymap, signal, Text, View, type KeyEvent, type ViewRef } from "nsh";
import { Button, Input } from "nsh/base";
import { APPLE, recordedChord, type BindingProblem, type ResolvedKey } from "./commands";
import type { Binding } from "./prefs";
import { SettingsGroup, SettingsRow } from "./SettingsControls";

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
  onCaptureFocus: (id: string, focused: boolean) => void;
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
  const id = props.row().id;
  const captureFocus = (focused: boolean) => props.onCaptureFocus(id, focused);
  cleanup(() => captureFocus(false));
  const endRecording = () => {
    captureFocus(false);
    props.onRecord(null);
    recordButton?.focus();
  };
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
    if (!recording() || event.repeat) return;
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
    <SettingsGroup>
      <SettingsRow>
        <Text class="min-w-32 flex-1 text-foreground">{title()}</Text>
        <Text class="text-muted-foreground">{current()}</Text>
        <Button ref={(node) => { recordButton = node; }}
          accessibilityLabel={t(`Record shortcut for ${title()}`, `录入 ${title()} 的快捷键`)}
          onPress={() => { captured.set(""); feedback.set(null); props.onRecord(props.row().id); }}>
          <Text>{t("Record shortcut", "录入快捷键")}</Text>
        </Button>
        <Input value={draft()} onChange={({ value }) => { draft.set(value); feedback.set(null); }}
          onSubmit={() => submit(draft())} placeholder={t("New shortcut", "新快捷键")}
          accessibilityLabel={t(`Shortcut for ${title()}`, `${title()} 的快捷键`)}
          class="w-32 rounded-(--radius) border border-input px-2 py-1 text-foreground" />
        <Button accessibilityLabel={t(`Clear shortcut for ${title()}`, `清除 ${title()} 的快捷键`)}
          onPress={() => setBinding("cleared")} class="px-2">
          <Text class="text-foreground">{t("Clear", "清除")}</Text>
        </Button>
        <If when={props.row().resolved.source !== "default"}>
          <Button accessibilityLabel={t(`Reset shortcut for ${title()}`, `恢复 ${title()} 的默认快捷键`)}
            onPress={() => setBinding(null)} class="px-2">
            <Text class="text-foreground">{t("Reset", "恢复默认")}</Text>
          </Button>
        </If>
      </SettingsRow>
      <If when={recording()}>
        <SettingsRow>
          <View focusable captureKeys="all" onKeyDown={onKeyDown}
            onFocus={() => captureFocus(true)} onBlur={() => captureFocus(false)}
            ref={(node) => {
              captureTarget = node;
              if (node) requestAnimationFrame(() => { if (recording() && captureTarget === node) node.focus(); });
            }}
            accessibilityLabel={t(`Shortcut recording for ${title()}`, `正在录入 ${title()} 的快捷键`)}
            class="rounded-(--radius) border border-input bg-background px-2 py-1 focus:border-primary">
            <Text class="text-foreground">{captured() ? keymap.label(captured()) : t("Press the keys to record", "按下要录入的按键")}</Text>
          </View>
          <Button ref={(node) => { saveButton = node; }} disabled={!captured()}
            onPress={() => submit(captured())} accessibilityLabel={t(`Save shortcut for ${title()}`, `保存 ${title()} 的快捷键`)}>
            <Text>{t("Save shortcut", "保存快捷键")}</Text>
          </Button>
          <Button ref={(node) => { cancelButton = node; }} onPress={cancel}
            accessibilityLabel={t(`Cancel shortcut recording for ${title()}`, `取消录入 ${title()} 的快捷键`)}>
            <Text>{t("Cancel", "取消")}</Text>
          </Button>
        </SettingsRow>
      </If>
      <If when={message()}>
        {(text) => <Text class="text-destructive" accessibilityLiveRegion="polite">{text()}</Text>}
      </If>
    </SettingsGroup>
  );
}
