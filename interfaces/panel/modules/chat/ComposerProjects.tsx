import { cleanup, Scroll, signal, Text, View } from "nsh";
import type { ChatWorkingDirectory, PanelSdk } from "../../shell/sdk";
import { ComposerDirectoryBrowser } from "./ComposerDirectoryBrowser";
import { PanelAction, PanelStatus } from "../../ui";
import { ComposerChoice, ComposerPopover } from "./ComposerPopover";

type ProjectChoice = { id: string; name: string; workspace_path?: string | null };

export function ComposerProjects(props: {
  sdk: PanelSdk;
  chinese: boolean;
  workingDirectory: {
    selected: ChatWorkingDirectory | null;
    select: (directory: ChatWorkingDirectory | null) => void;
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

  function selectProjectDirectory(project?: ProjectChoice) {
    if (project && !project.workspace_path) return;
    selectDirectory(project?.workspace_path ? { projectId: project.id, name: project.name, path: project.workspace_path } : null);
  }

  function selectDirectory(directoryChoice: ChatWorkingDirectory | null) {
    if (directory().disabled) return;
    directory().select(directoryChoice);
    change(false);
  }

  return (
    <ComposerPopover open={opened()} change={change} trigger={
      <PanelAction class="self-start"
        accessibilityLabel={label("选择工作目录", "Choose working directory")}
        accessibilityDescription={directory().selected?.name}>
        <Text class="text-xs text-foreground">{directory().selected?.name ?? label("工作目录", "Working directory")}</Text>
      </PanelAction>
    }>
      <If when={browserMode()} else={
        <View class="gap-1">
          <If when={projectMode()} else={
            <ComposerChoice title={label("智能体默认目录", "Agent default directory")}
              selected={!directory().selected} disabled={directory().disabled} onPress={() => selectProjectDirectory()} />
          }>
            <ComposerChoice title={label("返回工作目录选项", "Back to working directory choices")} onPress={() => menu.set("folders")} />
            <ComposerChoice title={label("所有项目", "All projects")} onPress={() => navigate()} />
          </If>
          <Scroll class="max-h-48" scrollbar>
            <Each of={choices() ?? []} key={(project) => project.id}>
              {(project) => <ComposerChoice accessibilityLabel={`${projectMode()
                ? label("打开项目 ", "Open project ") : label("使用工作目录 ", "Use working directory ")}${project().name}`}
                title={project().name} description={projectMode() ? undefined : project().workspace_path ?? undefined}
                selected={!projectMode() && directory().selected?.projectId === project().id && directory().selected?.path === project().workspace_path}
                disabled={!projectMode() && directory().disabled}
                onPress={() => projectMode() ? navigate(project()) : selectProjectDirectory(project())} />}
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
        disabled={directory().disabled}
        back={() => menu.set("folders")} select={selectDirectory} />}</If>
    </ComposerPopover>
  );
}
