import type { Translator } from "../i18n";
import { cleanup, computed, Scroll, signal, Text, View, type GestureResponderEvent, type ScrollRef, type ViewRef } from "nsh";
import { PanelAction, panelCard, PanelEmpty, PanelInput, PanelMeta } from "../ui";
import { BOARD_COLUMNS, TASK_ACTIONS, dispatcherManaged, primaryTaskActions, taskActions, taskColumn, taskStatusLabel, type BoardColumn, type TaskAction, type TeamTask } from "./teamTasks";

const priorities = new Map<string, { label: (t: Translator) => string; accent: string; pill: string }>([
  ["critical", { label: t => t("teams.panel.priority_critical"), accent: "bg-destructive", pill: "bg-destructive/10 text-destructive" }],
  ["high", { label: t => t("teams.panel.priority_high"), accent: "bg-amber-500", pill: "bg-amber-500/10 text-amber-700" }],
  ["medium", { label: t => t("teams.panel.priority_medium"), accent: "bg-primary", pill: "bg-primary/10 text-primary" }],
  ["low", { label: t => t("teams.panel.priority_low"), accent: "bg-muted-foreground", pill: "bg-muted text-muted-foreground" }],
]);

// A status filter: raised and ringed when chosen, like `PanelSegmented`,
// which cannot hold the live counts or the press-again-to-clear toggle.
const FILTER_CHOICE = "border-border selected:border-primary selected:bg-(--pane-raised)";

function ownerInitials(owner: string) {
  const parts = owner.match(/[\p{L}\p{N}]+/gu) ?? [];
  if (parts.length === 0) return "?";
  if (parts.length === 1) return Array.from(parts[0]).slice(0, 2).join("").toUpperCase();
  return parts.slice(0, 2).map((part) => Array.from(part)[0]).join("").toUpperCase();
}

export function TeamBoard(props: {
  tasks: TeamTask[];
  t: Translator;
  wide: boolean;
  busy: boolean;
  onOpen: (taskId: string) => void;
  onAction: (taskId: string, action: TaskAction) => void;
}) {
  const query = signal("");
  const filter = signal<BoardColumn | null>(null);
  const viewportHeight = signal<number | null>(null);
  const dragging = signal<string | null>(null);
  const columns = new Map<BoardColumn, ViewRef>();
  let viewport: ScrollRef | undefined;
  let scrollX = 0;
  let scrollTimer: ReturnType<typeof setInterval> | undefined;
  let direction = 0;
  let dragSequence = 0;
  const stopScroll = () => { clearInterval(scrollTimer); scrollTimer = undefined; direction = 0; };
  function cancelDrag() {
    dragSequence += 1;
    dragging.set(null);
    stopScroll();
  }
  cleanup(cancelDrag);
  const grouped = computed(() => {
    const term = query().trim().toLowerCase();
    const groups = new Map<string, TeamTask[]>();
    for (const task of props.tasks) {
      if (term && ![task.subject, task.description, task.owner].some((value) => value?.toLowerCase().includes(term))) continue;
      const column = taskColumn(task.status);
      const rows = groups.get(column);
      if (rows) rows.push(task);
      else groups.set(column, [task]);
    }
    return groups;
  });
  const visibleColumns = () => BOARD_COLUMNS.filter(([key]) => !filter() || key === filter());
  const dropTargets = computed<BoardColumn[]>(() => {
    const id = dragging();
    const task = id ? props.tasks.find((row) => row.id === id) : undefined;
    return task ? taskActions(task).map((action) => TASK_ACTIONS[action].target) : [];
  });

  async function moveDrag(event: GestureResponderEvent) {
    const sequence = dragSequence;
    const frame = await viewport?.measure().catch(() => undefined);
    if (!frame || sequence !== dragSequence || !dragging()) return;
    const x = event.pageX - frame.pagePosition.x;
    const y = event.pageY - frame.pagePosition.y;
    const next = x < 32 ? -1 : x > frame.bounds.size.width - 32 ? 1 : 0;
    if (y < 0 || y > frame.bounds.size.height || !next) {
      stopScroll();
    } else if (next !== direction) {
      stopScroll();
      direction = next;
      scrollTimer = setInterval(() => viewport?.scrollTo({ x: Math.max(0, scrollX + next * 28), animated: false }), 45);
    }
  }

  async function release(task: TeamTask, event: GestureResponderEvent) {
    const didDrag = dragging() === task.id;
    cancelDrag();
    if (!didDrag || props.busy) return;
    const sequence = dragSequence;
    const contains = (frame: NonNullable<Awaited<ReturnType<ViewRef["measure"]>>>) =>
      event.pageX >= frame.pagePosition.x && event.pageX < frame.pagePosition.x + frame.bounds.size.width &&
      event.pageY >= frame.pagePosition.y && event.pageY < frame.pagePosition.y + frame.bounds.size.height;
    try {
      const board = await viewport?.measure();
      if (!board || !contains(board)) return;
      const targets = taskActions(task);
      const hits = await Promise.all(targets.map(async (action) => {
        const frame = await columns.get(TASK_ACTIONS[action].target)?.measure();
        return frame && contains(frame) ? action : null;
      }));
      const action = hits.find((hit) => hit !== null);
      if (action && sequence === dragSequence) props.onAction(task.id, action);
    } catch {
      // A detached column invalidates its drop target.
    }
  }

  const cardRows = (column: BoardColumn) => <View class="gap-2">
    <Each of={grouped().get(column) ?? []} key={(task) => task.id}>{(task) => {
      const priority = () => priorities.get(task().priority ?? "");
      const dependencyCount = () => task().dependency_count ?? task().dependencies?.length ?? 0;
      return <View class={`${panelCard()} relative gap-1 p-2 pl-3 ${dragging() === task().id ? "opacity-60" : ""}`}>
        <If when={priority()}>{(level) => <View accessibilityElementsHidden={true}
          class={`absolute bottom-2 left-0 top-2 w-1 rounded-r ${level().accent}`} />}</If>
        <View class="flex-row items-center gap-1">
          <If when={task().status === "in_progress"}><View accessibilityElementsHidden={true} class="h-1.5 w-1.5 rounded-full bg-primary" /></If>
          <PanelAction class="min-w-0 flex-1 justify-start px-1" accessibilityLabel={props.t("teams.panel.board_open_task_subject", { subject: String(task().subject) })}
            onPress={() => props.onOpen(task().id)}><Text class="text-sm font-medium text-foreground">{task().subject}</Text></PanelAction>
          <If when={props.wide && !props.busy && taskActions(task()).length > 0}>
            <View testID={`drag-team-task-${task().id}`} accessibilityElementsHidden={true} class="items-center justify-center rounded p-1"
              onStartShouldSetResponder={() => true}
              onResponderGrant={() => { dragSequence += 1; dragging.set(task().id); }}
              onResponderMove={(event) => { void moveDrag(event); }}
              onResponderRelease={(event) => { void release(task(), event); }} onResponderTerminate={cancelDrag}>
              <Text class="text-muted-foreground">⠿</Text>
            </View>
          </If>
        </View>
        <If when={task().status === "pending" && dispatcherManaged(task())}>
          <Text class="text-xs text-muted-foreground">{props.t("teams.panel.board_starts_when_scheduled")}</Text>
        </If>
        <If when={task().status === "unsatisfiable"}><Text class="text-xs text-amber-600">{taskStatusLabel(task().status, props.t)}</Text></If>
        <If when={task().run_id}><Text class="truncate text-xs text-muted-foreground">{task().run_id} · {task().step_id}</Text></If>
        <If when={task().description}><Text class="truncate text-xs text-muted-foreground">{task().description}</Text></If>
        <View class="flex-row flex-wrap items-center gap-1">
          <If when={task().owner}>{(owner) => <View class="max-w-full flex-row items-center gap-1">
            <Text accessibilityElementsHidden={true} class="rounded-full bg-muted px-1.5 py-0.5 text-xs font-semibold text-muted-foreground">{ownerInitials(owner())}</Text>
            <Text class="truncate text-xs text-muted-foreground">{owner()}</Text>
          </View>}</If>
          <If when={priority()} else={<Text class="text-xs text-muted-foreground">{task().priority}</Text>}>
            {(level) => <Text class={`rounded px-1.5 py-0.5 text-xs ${level().pill}`}>{level().label(props.t)}</Text>}
          </If>
          <If when={task().status === "waiting_review"}>
            <Text class="rounded bg-primary/10 px-1.5 py-0.5 text-xs text-primary">{props.t("teams.panel.board_review")}</Text>
          </If>
          <If when={dependencyCount() > 0}>
            <Text class="rounded bg-muted px-1.5 py-0.5 text-xs text-muted-foreground">
              {props.t("teams.panel.board_dependency_count_dependencies", { dependency_count: String(dependencyCount()) })}
            </Text>
          </If>
        </View>
        <View class="flex-row flex-wrap gap-1">
          <Each of={primaryTaskActions(task())} key={(action) => action}>{(action) => <PanelAction disabled={props.busy}
            accessibilityDescription={task().subject} onPress={() => props.onAction(task().id, action())} label={TASK_ACTIONS[action()].label(props.t)} />}</Each>
        </View>
      </View>;
    }}</Each>
  </View>;

  return <View class="min-h-0 min-w-0 flex-1 gap-2">
    <PanelInput value={query()} accessibilityLabel={props.t("teams.panel.board_search_tasks")}
      placeholder={props.t("teams.panel.board_search_tasks")} onChange={({ value }) => query.set(value)} />
    <View class="shrink-0 flex-row flex-wrap gap-1">
      <PanelAction tone="quiet" class={FILTER_CHOICE} selected={filter() === null} onPress={() => filter.set(null)}
        label={props.t("teams.panel.board_all_statuses")} />
      <Each of={BOARD_COLUMNS} key={([key]) => key}>{(column) => <PanelAction tone="quiet" class={FILTER_CHOICE} selected={filter() === column()[0]}
        onPress={() => filter.set(filter() === column()[0] ? null : column()[0])}>
        <Text class="text-sm tabular-nums text-foreground">{column()[1](props.t)} · {grouped().get(column()[0])?.length ?? 0}</Text>
      </PanelAction>}</Each>
    </View>
    <If when={!grouped().size}><PanelEmpty text={query().trim() ? props.t("teams.panel.board_no_matching_tasks") : props.t("teams.panel.board_no_tasks")} /></If>
    <Scroll ref={(ref) => { viewport = ref; }} horizontal={props.wide} scrollbar class="min-h-0 flex-1" testID="team-board"
      onLayout={({ bounds }) => viewportHeight.set(bounds.size.height)} onScroll={({ offset }) => { scrollX = offset.x; }}>
      <View class={props.wide ? "flex-row items-stretch gap-2 pr-2" : "gap-2"} style={props.wide && viewportHeight() !== null ? { height: viewportHeight()! } : undefined}>
        <Each of={visibleColumns()} key={([key]) => key}>{(column) => <View
          ref={(ref) => { columns.set(column()[0], ref); }} testID={`team-column-${column()[0]}`}
          class={`${panelCard()} ${props.wide ? "w-52 shrink-0" : "w-full"} gap-2 bg-muted/40 p-2 ${dropTargets().includes(column()[0]) ? "border-primary" : ""}`}>
          <View class="flex-row items-center gap-2 p-1">
            <View class={`h-2 w-2 rounded-full ${column()[2]}`} />
            <Text class="flex-1 text-sm font-semibold text-foreground">{column()[1](props.t)}</Text>
            <PanelMeta numeric>{String(grouped().get(column()[0])?.length ?? 0)}</PanelMeta>
          </View>
          <If when={props.wide} else={cardRows(column()[0])}>
            <Scroll class="min-h-0 flex-1" scrollbar>{cardRows(column()[0])}</Scroll>
          </If>
        </View>}</Each>
      </View>
    </Scroll>
  </View>;
}
