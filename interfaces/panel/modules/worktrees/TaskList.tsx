import type { Translator } from "../../i18n";
import { Scroll, Text, View, type JSX } from "nsh";
import { PanelAction } from "../../ui";
import type { Submission } from "./runs";
import { statusLabel, type Snapshot } from "./selection";

export function TaskList(props: {
  t: Translator; trees: () => Snapshot[]; selected: () => string; choose: (id: string) => void;
  status: (tree: Snapshot) => string; checked: (id: string) => boolean; toggle: (id: string) => void;
  retry: (tree: Snapshot) => Submission | undefined; retrySend: (tree: Snapshot, submission: Submission) => void;
  prepared: (tree: Snapshot) => boolean; start: (trees: Snapshot[]) => void;
}): JSX.Element {
  const { t } = props;
  const ready = () => props.trees().filter(t => props.checked(t.id) && props.prepared(t));
  return <View class="min-h-0 flex-1 gap-1" role="navigation" accessibilityLabel={t("worktrees.panel.development_tasks")}>
    <PanelAction label={t("worktrees.panel.start_selected", { count: String(ready().length) })} disabled={!ready().length}
      onPress={() => props.start(ready())} />
    <Scroll class="min-h-0 flex-1" scrollbar><View class="gap-2">
      <Each of={props.trees()} key={tree => tree.id}>{tree => <View class="gap-1">
        <PanelAction label={tree().title} selected={props.selected() === tree().id} onPress={() => props.choose(tree().id)} />
        <View class="flex-row flex-wrap items-center gap-1">
          <Text class="text-xs text-muted-foreground">{statusLabel(props.status(tree()), t)}</Text>
          <If when={props.prepared(tree())}>
            <PanelAction tone="quiet" selected={props.checked(tree().id)} onPress={() => props.toggle(tree().id)}
              label={props.checked(tree().id) ? t("worktrees.panel.deselect") : t("worktrees.panel.select")}
              accessibilityLabel={t("worktrees.panel.select_task", { title: tree().title })} />
          </If>
          <If when={props.retry(tree())}>{submission => <PanelAction label={t("worktrees.panel.retry")}
            onPress={() => props.retrySend(tree(), submission())} />}</If>
        </View>
      </View>}</Each>
    </View></Scroll>
  </View>;
}
