import { cleanup, Scroll, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import type { PanelSdk } from "../../shell/sdk";
import { ComposerChoice, ComposerPopover, composerActionClass } from "./ComposerPopover";

type ProjectChoice = { id: string; name: string };

export function ComposerProjects(props: { sdk: PanelSdk; chinese: boolean }) {
  const opened = signal(false);
  const projects = signal<ProjectChoice[] | null>(null);
  const failed = signal(false);
  const navigationFailed = signal(false);
  let generation = 0;
  cleanup(() => { generation += 1; });

  const label = (zh: string, en: string) => props.chinese ? zh : en;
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

  return (
    <ComposerPopover open={opened()} change={change} trigger={
      <Button class={composerActionClass}><Text class="text-xs text-foreground">{label("进入项目工作", "Open projects")}</Text></Button>
    }>
      <View class="gap-1">
        <ComposerChoice title={label("所有项目", "All projects")} onPress={() => navigate()} />
        <Scroll class="max-h-48" scrollbar>
          <Each of={projects() ?? []} key={(project) => project.id}>
            {(project) => <ComposerChoice accessibilityLabel={`${label("打开项目 ", "Open project ")}${project().name}`}
              title={project().name} onPress={() => navigate(project())} />}
          </Each>
        </Scroll>
        <If when={failed()}>
          <Button onPress={() => void load()}><Text>{label("项目读取失败，重试", "Could not load projects. Retry")}</Text></Button>
        </If>
        <If when={!failed() && projects() === null}><Text>{label("正在读取项目…", "Loading projects…")}</Text></If>
        <If when={projects()?.length === 0}><Text>{label("没有可用项目。", "No projects are available.")}</Text></If>
        <If when={navigationFailed()}><Text>{label("项目页面不可用。", "The Projects module is unavailable.")}</Text></If>
      </View>
    </ComposerPopover>
  );
}
