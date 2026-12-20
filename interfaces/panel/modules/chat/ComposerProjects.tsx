import { cleanup, Scroll, signal, Text, View } from "nsh";
import type { PanelSdk } from "../../shell/sdk";
import { ComposerDirectoryBrowser } from "./ComposerDirectoryBrowser";
import type { createSessionDirectory, DirectoryChoice } from "./directory";
import { PanelAction, PanelStatus } from "../../ui";
import { ComposerChoice, ComposerPopover, ComposerTool, type ComposerToolDisplay } from "./ComposerPopover";

type ProjectChoice = { id: string; name: string; workspace_path?: string | null };

export function DirectoryStatus(props: {
  state: ReturnType<typeof createSessionDirectory>;
  draftPath: string | null;
  defaultInMenu: boolean;
  chinese: boolean;
  disabled: boolean;
}) {
  const current = () => props.state.snapshot();
  const visiblePath = () => props.defaultInMenu && !props.state.showDefaultPath() && !props.state.busy() && !props.state.correction()
    ? undefined : props.draftPath ?? current()?.cwd;
  const label = (zh: string, en: string) => props.chinese ? zh : en;
  return <>
    <If when={props.state.busy() && !current()}>
      <PanelStatus message={label("正在刷新工作目录…", "Refreshing working directory…")} />
    </If>
    <If when={visiblePath()}>{(path) => <View class="flex-row items-center gap-2">
      <Text class="text-xs text-muted-foreground">{props.draftPath ? label("Core 主机 · 首发时验证", "Core host · checked on send") : label("Core 主机", "Core host")}</Text>
      <Text class="flex-1 truncate text-xs text-foreground" accessibilityLabel={path()}>{path()}</Text>
    </View>}</If>
    <If when={props.state.recentsFailed()}>
      <PanelStatus message={label("已切换目录，但未能保存到最近项目。", "Folder switched. Could not save it to recent projects.")} />
    </If>
    <If when={current()?.state === "restricted"}>
      <PanelStatus error message={label("目录访问受限", "Directory access restricted")} />
    </If>
    <If when={current()?.state === "unavailable"}>
      <PanelStatus error message={label("目录不可用，请重新选择或重置。", "Directory unavailable. Choose another folder or reset.")} />
    </If>
    <If when={props.state.correction()}>{(issue) => <View class="gap-1">
      <PanelStatus error={!issue().creating} message={issue().message} />
      <If when={issue().confirmation && issue().target}>{(path) => <View class="gap-1">
        <Text class="text-xs text-foreground">{path()}</Text>
        <PanelAction class="self-start" disabled={props.disabled} label={label("确认新建目录", "Confirm create folder")}
          onPress={() => void props.state.request({ action: "create", path: path(), confirmation: issue().confirmation! }, issue().command)} />
      </View>}</If>
      <Scroll class="max-h-32" scrollbar>
        <Each of={issue().suggestions ?? []}>{(path) => <ComposerChoice title={path()} disabled={props.disabled}
          onPress={() => void props.state.request({ action: "switch", path: path() }, issue().command)} />}</Each>
      </Scroll>
    </View>}</If>
  </>;
}

export function ComposerProjects(props: {
  toolDisplay?: ComposerToolDisplay;
  sdk: PanelSdk;
  chinese: boolean;
  workingDirectory: {
    selected: string | null | undefined;
    defaultPath?: string;
    draft: boolean;
    select: (choice: DirectoryChoice) => void;
    disabled: boolean;
  };
}) {
  const opened = signal(false);
  const menu = signal<"folders" | "existing" | "new" | "projects">("folders");
  const browserMode = () => {
    const mode = menu();
    return mode === "existing" || mode === "new" ? mode : null;
  };
  const projects = signal<ProjectChoice[] | null>(null);
  const failed = signal(false);
  const navigationFailed = signal(false);
  let generation = 0;
  cleanup(() => { generation += 1; });

  const label = (zh: string, en: string) => props.chinese ? zh : en;
  const directory = () => props.workingDirectory;
  const projectMode = () => menu() === "projects";
  const choices = () => projectMode() ? projects() : projects()?.filter((project) =>
    typeof project.workspace_path === "string" && project.workspace_path.length > 0);
  async function load() {
    const request = ++generation;
    projects.set(null);
    failed.set(false);
    try {
      const result = await props.sdk.invoke("projects.list") as { projects?: ProjectChoice[] } | null;
      if (request !== generation || !props.sdk.active()) return;
      if (!Array.isArray(result?.projects)) throw new Error("Invalid project list");
      projects.set(result.projects);
    } catch {
      if (request === generation && props.sdk.active()) failed.set(true);
    }
  }

  function change(next: boolean) {
    opened.set(next);
    menu.set("folders");
    navigationFailed.set(false);
    if (next) void load();
    else generation += 1;
  }

  function navigate(project?: ProjectChoice) {
    if (!props.sdk.navigate("aleph:projects", project ? { project_id: project.id } : undefined)) {
      navigationFailed.set(true);
    }
  }

  function selectDirectory(choice: DirectoryChoice) {
    if (directory().disabled) return;
    directory().select(choice);
    change(false);
  }

  const defaultChoice = () => <ComposerChoice title={label("智能体默认目录", "Agent default directory")}
    description={directory().defaultPath ? `${label("Core 主机", "Core host")} · ${directory().defaultPath}` : undefined}
    selected={directory().selected === null} disabled={directory().disabled} onPress={() => selectDirectory({ action: "reset" })} />;

  return (
    <ComposerPopover open={opened()} change={change} trigger={
      <ComposerTool display={props.toolDisplay} icon="projects" label={label("选择工作目录", "Choose working directory")}
        value={label("工作目录", "Working directory")} description={directory().selected ?? undefined}>
        <PanelAction class="self-start"
          accessibilityLabel={label("选择工作目录", "Choose working directory")}
          accessibilityDescription={directory().selected ?? undefined}>
          <Text class="text-xs text-foreground">{label("工作目录", "Working directory")}</Text>
        </PanelAction>
      </ComposerTool>
    }>
      <If when={browserMode()} else={
        <View class="gap-1">
          <If when={projectMode()} else={
            <If when={directory().defaultPath} else={defaultChoice()}>
              <Scroll class="max-h-32" scrollbar>{defaultChoice()}</Scroll>
            </If>
          }>
            <ComposerChoice title={label("返回工作目录选项", "Back to working directory choices")} onPress={() => menu.set("folders")} />
            <ComposerChoice title={label("所有项目", "All projects")} onPress={() => navigate()} />
          </If>
          <Scroll class="max-h-48" scrollbar>
            <Each of={choices() ?? []} key={(project) => project.id}>
              {(project) => <ComposerChoice accessibilityLabel={`${projectMode()
                ? label("打开项目 ", "Open project ") : label("使用工作目录 ", "Use working directory ")}${project().name}`}
                title={project().name} description={projectMode() ? undefined : project().workspace_path ?? undefined}
                selected={!projectMode() && directory().selected === project().workspace_path}
                disabled={!projectMode() && directory().disabled}
                onPress={() => {
                  const choice = project();
                  if (projectMode()) navigate(choice);
                  else if (choice.workspace_path) selectDirectory({ action: "switch", path: choice.workspace_path });
                }} />}
            </Each>
          </Scroll>
          <If when={failed()}>
            <PanelAction class="self-start" onPress={() => void load()} label={label("项目读取失败，重试", "Could not load projects. Retry")} />
          </If>
          <If when={!failed() && projects() === null}><PanelStatus message={label("正在读取项目…", "Loading projects…")} /></If>
          <If when={choices()?.length === 0}><PanelStatus message={projectMode()
            ? label("没有可用项目。", "No projects are available.")
            : label("没有项目绑定工作目录。", "No projects have a working directory.")} /></If>
          <If when={navigationFailed()}><PanelStatus error message={label("项目页面不可用。", "The Projects module is unavailable.")} /></If>
          <If when={!projectMode()}><View class="gap-1">
            <ComposerChoice title={label("使用现有目录", "Use an existing folder")} disabled={directory().disabled}
              onPress={() => menu.set("existing")} />
            <ComposerChoice title={label("新建空目录", "New blank")} disabled={directory().disabled}
              onPress={() => menu.set("new")} />
            <ComposerChoice title={label("打开项目", "Open projects")} onPress={() => menu.set("projects")} />
          </View></If>
        </View>
      }>{(mode) => <ComposerDirectoryBrowser sdk={props.sdk} chinese={props.chinese} mode={mode()}
        draft={directory().draft} disabled={directory().disabled}
        back={() => menu.set("folders")} select={selectDirectory} />}</If>
    </ComposerPopover>
  );
}
