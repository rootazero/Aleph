import { cleanup, computed, Scroll, signal, Text, View, type GestureResponderEvent, type ScrollRef, type ViewRef } from "nsh";
import { Button, Input } from "nsh/base";
import { PANEL_CARD, PANEL_FIELD } from "../shell/panelLook";
import { BOARD_COLUMNS, TASK_ACTIONS, dispatcherManaged, primaryTaskActions, taskActions, taskColumn, taskStatusLabel, type BoardColumn, type TaskAction, type TeamTask } from "./teamTasks";

export function TeamBoard(props: {
  tasks: TeamTask[];
  chinese: () => boolean;
  wide: boolean;
  busy: boolean;
  onOpen: (taskId: string) => void;
  onAction: (taskId: string, action: TaskAction) => void;
}) {
  const t = (en: string, zh: string) => props.chinese() ? zh : en;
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
    <Each of={grouped().get(column) ?? []} key={(task) => task.id}>{(task) => <View
    class={`${PANEL_CARD} gap-1 p-2 ${dragging() === task().id ? "border-primary" : ""}`}>
    <View class="flex-row items-center gap-1">
      <Button class="min-w-0 flex-1 justify-start px-1" accessibilityLabel={t(`Open task ${task().subject}`, `打开任务 ${task().subject}`)}
        onPress={() => props.onOpen(task().id)}><Text class="text-sm font-medium text-foreground">{task().subject}</Text></Button>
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
      <Text class="text-xs text-muted-foreground">{t("Starts when scheduled", "由调度器启动")}</Text>
    </If>
    <If when={task().status === "unsatisfiable"}><Text class="text-xs text-amber-600">{taskStatusLabel(task().status, props.chinese())}</Text></If>
    <If when={task().description}><Text class="truncate text-xs text-muted-foreground">{task().description}</Text></If>
    <If when={task().owner || task().priority}><Text class="text-xs text-muted-foreground">
      {[task().owner, task().priority].filter(Boolean).join(" · ")}
    </Text></If>
    <If when={(task().dependency_count ?? task().dependencies?.length ?? 0) > 0}>
      <Text class="text-xs text-muted-foreground">
        {t(`${task().dependency_count ?? task().dependencies?.length} dependencies`, `${task().dependency_count ?? task().dependencies?.length} 项依赖`)}
      </Text>
    </If>
    <View class="flex-row flex-wrap gap-1">
      <Each of={primaryTaskActions(task())} key={(action) => action}>{(action) => <Button disabled={props.busy}
        onPress={() => props.onAction(task().id, action())}>
        <Text class="text-xs">{TASK_ACTIONS[action()][props.chinese() ? "zh" : "en"]}</Text>
      </Button>}</Each>
    </View>
  </View>}</Each>
  </View>;

  return <View class="min-h-0 min-w-0 flex-1 gap-2">
    <Input class={PANEL_FIELD} value={query()} accessibilityLabel={t("Search tasks", "搜索任务")}
      placeholder={t("Search tasks", "搜索任务")} onChange={({ value }) => query.set(value)} />
    <View class="shrink-0 flex-row flex-wrap gap-1">
      <Button selected={filter() === null} onPress={() => filter.set(null)}><Text>{t("All statuses", "全部状态")}</Text></Button>
      <Each of={BOARD_COLUMNS} key={([key]) => key}>{(column) => <Button selected={filter() === column()[0]}
        onPress={() => filter.set(filter() === column()[0] ? null : column()[0])}>
        <Text class="text-xs">{column()[props.chinese() ? 2 : 1]} · {grouped().get(column()[0])?.length ?? 0}</Text>
      </Button>}</Each>
    </View>
    <If when={!grouped().size}><Text class="text-muted-foreground">{query().trim() ? t("No matching tasks", "没有匹配的任务") : t("No tasks", "暂无任务")}</Text></If>
    <Scroll ref={(ref) => { viewport = ref; }} horizontal={props.wide} scrollbar class="min-h-0 flex-1" testID="team-board"
      onLayout={({ bounds }) => viewportHeight.set(bounds.size.height)} onScroll={({ offset }) => { scrollX = offset.x; }}>
      <View class={props.wide ? "flex-row items-stretch gap-2 pr-2" : "gap-2"} style={props.wide && viewportHeight() !== null ? { height: viewportHeight()! } : undefined}>
        <Each of={visibleColumns()} key={([key]) => key}>{(column) => <View
          ref={(ref) => { columns.set(column()[0], ref); }} testID={`team-column-${column()[0]}`}
          class={`${PANEL_CARD} ${props.wide ? "w-52 shrink-0" : "w-full"} gap-2 bg-muted/40 p-2`}>
          <View class="flex-row items-center gap-2 p-1">
            <View class={`h-2 w-2 rounded-full ${column()[3]}`} />
            <Text class="flex-1 text-sm font-semibold text-foreground">{column()[props.chinese() ? 2 : 1]}</Text>
            <Text class="text-xs text-muted-foreground">{grouped().get(column()[0])?.length ?? 0}</Text>
          </View>
          <If when={props.wide} else={cardRows(column()[0])}>
            <Scroll class="min-h-0 flex-1" scrollbar>{cardRows(column()[0])}</Scroll>
          </If>
        </View>}</Each>
      </View>
    </Scroll>
  </View>;
}
