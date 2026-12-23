import type { Translator } from "../../i18n";
import { Scroll, signal, Text, View } from "nsh";
import { TextView } from "nsh/base";
import { PanelAction, PanelCheck, PanelFloat, PanelInput, PanelRadio, PanelRadioGroup, PanelSection, PanelStatus } from "../../ui";
import type { Clarification, Question, QuestionOption } from "./clarification";

const optionClass = "flex-1 rounded-(--radius) px-2 py-2 hover:bg-muted focus-visible:bg-muted";

function Choice(props: { t: Translator;
  option: QuestionOption; multiple: boolean; checked: boolean; blocked: boolean; wide: boolean;
  choose: (checked: boolean) => void;
}) {
  const open = signal(false);
  const sideBySide = () => props.wide && open() && !!props.option.preview;
  return <View class={sideBySide() ? "flex-row items-start gap-2" : "gap-1"}>
    <PanelFloat inset class={`flex-row items-start gap-2 ${sideBySide() ? "min-w-0 flex-1" : ""}`}>
      <If when={props.multiple} else={
        <PanelRadio checked={props.checked} disabled={props.blocked} label={props.option.label}
          description={props.option.description} choose={() => props.choose(true)} class={optionClass} />
      }>
        <PanelCheck checked={props.checked} disabled={props.blocked} label={props.option.label}
          description={props.option.description} change={props.choose} class={optionClass} />
      </If>
      <If when={props.option.preview}>
        <PanelAction tone="quiet" accessibilityLabel={open() ? props.t("transcript.panel.hide_preview_for_option", { option: String(props.option.label) }) : props.t("transcript.panel.preview_option", { option: String(props.option.label) })}
          onPress={() => open.update((value) => !value)} class="my-1 mr-1 shrink-0"
          label={open() ? props.t("transcript.panel.hide_preview") : props.t("transcript.panel.preview")} />
      </If>
    </PanelFloat>
    <If when={open() && props.option.preview}>
      <View class={sideBySide() ? "min-w-0 flex-1" : ""}>
        <PanelSection>
          <TextView markdown={props.option.preview ?? ""} options={{ html: false, mdx: false }} links="report" selectable
            renderImage={({ alt }) => <Text class="text-sm text-muted-foreground">{alt || props.t("transcript.panel.image")}</Text>} />
        </PanelSection>
      </View>
    </If>
  </View>;
}

function QuestionEditor(props: { t: Translator; state: Clarification; question: Question; wide: boolean }) {
  const { state } = props;
  const current = state.answer;
  const textMode = () => !props.question.options.length || current()?.kind === "text";
  const text = () => {
    const answer = current();
    return answer?.kind === "text" ? answer.text : "";
  };
  const indices = () => {
    const answer = current();
    return answer?.kind === "choices" ? answer.indices : [];
  };
  const choose = (index: number, checked: boolean) => {
    if (!props.question.multi_select && !checked) return;
    const previous = indices().filter((value) => value !== index);
    const next = props.question.multi_select ? (checked ? [...previous, index] : previous) : [index];
    state.setAnswer({ kind: "choices", indices: next });
  };
  const options = () => <Each of={props.question.options} key="index">
    {(option, index) => <Choice t={props.t} option={option()} multiple={!!props.question.multi_select} blocked={state.blocked()} wide={props.wide}
      checked={indices().includes(index())} choose={(checked) => choose(index(), checked)} />}
  </Each>;
  return <View class="gap-2">
    <If when={props.question.header}><Text class="text-sm text-muted-foreground">{props.question.header}</Text></If>
    <Text class="text-base font-semibold text-foreground">{props.question.prompt}</Text>
    <If when={!textMode()}>
      <If when={props.question.multi_select} else={
        <PanelRadioGroup label={props.question.prompt} axis={null} class="gap-2">{options()}</PanelRadioGroup>
      }><View class="gap-2">{options()}</View></If>
    </If>
    <If when={textMode()}>
      <PanelInput value={text()}
        accessibilityLabel={props.t("transcript.panel.your_answer")} placeholder={props.t("transcript.panel.your_answer")} masked={!!props.question.secret}
        onChange={({ value }) => state.setAnswer({ kind: "text", text: value })} />
    </If>
    <If when={props.question.options.length > 0}>
      <PanelAction class="self-start" disabled={state.blocked()}
        onPress={() => state.setAnswer(textMode() ? { kind: "choices", indices: [] } : { kind: "text", text: "" })}
        label={textMode() ? props.t("transcript.panel.use_choices") : props.t("transcript.panel.enter_your_own_answer")} />
    </If>
  </View>;
}

export function Questionnaire(props: { t: Translator; state: Clarification; fontFactor: () => number }) {
  const { state } = props;
  const width = signal(0);
  const wide = () => width() >= 760 * props.fontFactor();
  const choiceSummary = (question: Question, indices: number[]) => indices.map((index) => question.options[index]?.label).join(", ");
  const displayed = () => {
    const request = state.pending();
    const question = state.question();
    return request && question ? [{ key: `${request.request_id}:${state.cursor()}`, question }] : [];
  };
  return <If when={state.pending() || state.message()}>
    <View class="shrink-0" onLayout={({ bounds }) => width.set(bounds.size.width)}>
      <PanelSection>
      <If when={state.message()}>
        <PanelStatus error message={state.message() ?? ""} />
        <If when={!state.ready()}>
          <PanelAction class="self-start" onPress={state.refresh} label={props.t("transcript.panel.refresh_questions")} />
        </If>
      </If>
      <If when={state.pending()}>
        <Text class="text-sm text-muted-foreground">{state.question() ?
          props.t("transcript.panel.question_index_of_total", { index: String(state.cursor() + 1), total: String(state.pending()?.questions.length) }) : props.t("transcript.panel.review_your_answers")}</Text>
        <Scroll class="max-h-64" contentClass="gap-2">
          <Each of={displayed()} key={(entry) => entry.key}>
            {(entry) => <QuestionEditor t={props.t} state={state} question={entry().question} wide={wide()} />}
          </Each>
          <If when={!state.question()}>
            <Each of={state.review()} key={(entry) => entry.question.id}>
              {(entry) => {
                const summary = () => {
                  if (entry().question.secret) return props.t("transcript.panel.hidden_answer");
                  const answer = entry().draft?.answer;
                  return answer?.kind === "choices" ? choiceSummary(entry().question, answer.indices) : answer?.text;
                };
                return <PanelSection gap="gap-0.5">
                  <Text class="text-sm font-semibold text-foreground">{entry().question.prompt}</Text>
                  <Text class="text-sm text-foreground">{summary()}</Text>
                </PanelSection>;
              }}
            </Each>
          </If>
        </Scroll>
        <View class="flex-row flex-wrap items-center gap-2">
          <PanelAction disabled={state.blocked()} onPress={state.cancel} label={props.t("transcript.panel.cancel_questions")} />
          <If when={state.cursor() > (state.pending()?.answered ?? 0)}>
            <PanelAction disabled={state.blocked()} onPress={state.back} label={props.t("transcript.panel.back")} />
          </If>
          <If when={state.question()} else={
            <PanelAction tone="primary" disabled={state.blocked() || !state.canSubmit()} onPress={state.submit}
              label={props.t("transcript.panel.submit_answers")} />
          }>
            <PanelAction tone="primary" disabled={state.blocked() || !state.canContinue()} onPress={state.advance}
              label={state.cursor() + 1 === state.pending()?.questions.length ? props.t("transcript.panel.review_answers") : props.t("transcript.panel.continue")} />
          </If>
        </View>
      </If>
      </PanelSection>
    </View>
  </If>;
}
