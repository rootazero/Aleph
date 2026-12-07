import { cleanup, Scroll, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import type { ChatWorkingDirectory, PanelSdk } from "../../shell/sdk";
import { ComposerChoice, ComposerPopover, composerActionClass } from "./ComposerPopover";

type ProjectChoice = { id: string; name: string; workspace_path?: string | null };

export function ComposerProjects(props: {
  sdk: PanelSdk;
  chinese: boolean;
  workingDirectory?: {
    selected: ChatWorkingDirectory | null;
    select: (directory: ChatWorkingDirectory | null) => void;
    disabled: boolean;
  };
}) {
  const opened = signal(false);
  const projects = signal<ProjectChoice[] | null>(null);
  const failed = signal(false);
  const navigationFailed = signal(false);
  let generation = 0;
  cleanup(() => { generation += 1; });

  const label = (zh: string, en: string) => props.chinese ? zh : en;
  const choices = () => props.workingDirectory
    ? projects()?.filter((project) => typeof project.workspace_path === "string" && project.workspace_path.length > 0)
    : projects();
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
    navigationFailed.set(false);
    if (next) void load();
    else generation += 1;
  }

  function navigate(project?: ProjectChoice) {
    if (!props.sdk.navigate("aleph:projects", project ? { project_id: project.id } : undefined)) {
      navigationFailed.set(true);
    }
  }

  function chooseDirectory(project?: ProjectChoice) {
    const directory = props.workingDirectory;
    if (!directory || directory.disabled || (project && !project.workspace_path)) return;
    directory.select(project?.workspace_path ? { projectId: project.id, name: project.name, path: project.workspace_path } : null);
    change(false);
  }

  return (
    <ComposerPopover open={opened()} change={change} trigger={
      <Button class={composerActionClass} disabled={props.workingDirectory?.disabled}
        accessibilityLabel={props.workingDirectory ? label("选择工作目录", "Choose working directory") : undefined}
        accessibilityDescription={props.workingDirectory?.selected?.name}>
        <Text class="text-xs text-foreground">{props.workingDirectory
          ? props.workingDirectory.selected?.name ?? label("工作目录", "Working directory")
          : label("进入项目工作", "Open projects")}</Text>
      </Button>
    }>
      <View class="gap-1">
        <If when={props.workingDirectory} else={
          <ComposerChoice title={label("所有项目", "All projects")} onPress={() => navigate()} />
        }>{(directory) =>
          <ComposerChoice title={label("智能体默认目录", "Agent default directory")}
            selected={!directory().selected} disabled={directory().disabled} onPress={() => chooseDirectory()} />
        }</If>
        <Scroll class="max-h-48" scrollbar>
          <Each of={choices() ?? []} key={(project) => project.id}>
            {(project) => <ComposerChoice accessibilityLabel={`${props.workingDirectory
              ? label("使用工作目录 ", "Use working directory ") : label("打开项目 ", "Open project ")}${project().name}`}
              title={project().name} description={props.workingDirectory ? project().workspace_path ?? undefined : undefined}
              selected={props.workingDirectory?.selected?.projectId === project().id && props.workingDirectory?.selected?.path === project().workspace_path}
              disabled={props.workingDirectory?.disabled}
              onPress={() => props.workingDirectory ? chooseDirectory(project()) : navigate(project())} />}
          </Each>
        </Scroll>
        <If when={failed()}>
          <Button onPress={() => void load()}><Text>{label("项目读取失败，重试", "Could not load projects. Retry")}</Text></Button>
        </If>
        <If when={!failed() && projects() === null}><Text>{label("正在读取项目…", "Loading projects…")}</Text></If>
        <If when={choices()?.length === 0}><Text>{props.workingDirectory
          ? label("没有项目绑定工作目录。", "No projects have a working directory.")
          : label("没有可用项目。", "No projects are available.")}</Text></If>
        <If when={navigationFailed()}><Text>{label("项目页面不可用。", "The Projects module is unavailable.")}</Text></If>
      </View>
    </ComposerPopover>
  );
}
