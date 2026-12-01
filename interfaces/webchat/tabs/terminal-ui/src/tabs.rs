use leptos::prelude::*;
pub use shared_ui_logic::terminal::tabs::{TabEntry, TabModel};
/// The tab strip.
///
/// Purely presentational: it holds no state, decides nothing, and hands every
/// interaction back to the view that owns the [`TabModel`]. That is what keeps
/// the selection rules in one place instead of half here and half in the
/// parent (判据 §6).
///
/// Rebuilt wholesale on every change to `tabs`, the same idiom
/// keyed-`<For>` usage anywhere, and a strip of at most a handful of tabs is
/// not where that would start.
#[component]
pub fn TabBar(
    tabs: Signal<Vec<TabEntry>>,
    selected: Signal<Option<String>>,
    new_tab_label: String,
    close_tab_label: String,
    on_select: Callback<String>,
    on_close: Callback<String>,
    on_new: Callback<()>,
    #[prop(optional)] disabled: Option<Signal<bool>>,
) -> impl IntoView {
    let close_tab_label_for_rows = close_tab_label.clone();
    view! {
        <div
            class="flex items-stretch gap-0.5 shrink-0 overflow-x-auto border-b border-border px-1"
            role="tablist"
            data-terminal-tabs=""
        >
            {move || {
                let current = selected.get();
                tabs.get()
                    .into_iter()
                    .map(|tab| {
                        let is_selected = current.as_deref() == Some(tab.session_id.as_str());
                        view! { <TerminalTab tab=tab is_selected=is_selected close_tab_label=close_tab_label_for_rows.clone() on_select=on_select on_close=on_close disabled=disabled /> }
                    })
                    .collect_view()
            }}
            <button
                type="button"
                class="shrink-0 px-2 py-1 text-xs rounded text-text-tertiary hover:text-text-primary"
                title=new_tab_label.clone()
                aria-label=new_tab_label
                disabled=move || disabled.is_some_and(|d| d.get())
                on:click=move |_| {
                    if !disabled.is_some_and(|signal| signal.get_untracked()) {
                        on_new.run(());
                    }
                }
            >
                "+"
            </button>
        </div>
    }
}

/// One tab: the title and a close button.
#[component]
fn TerminalTab(
    tab: TabEntry,
    is_selected: bool,
    close_tab_label: String,
    on_select: Callback<String>,
    on_close: Callback<String>,
    disabled: Option<Signal<bool>>,
) -> impl IntoView {
    let select_id = tab.session_id.clone();
    let close_id = tab.session_id.clone();
    let border = if is_selected {
        "border-primary"
    } else {
        "border-transparent"
    };
    // An exited session keeps its tab until the next `pty.list` confirms it
    // gone; it is dimmed so it does not read as a live one.
    let dim = if tab.closed { " opacity-50" } else { "" };

    view! {
        <div data-terminal-session=tab.session_id.clone() class=format!(
            "flex items-center gap-1 px-2 py-1 text-xs rounded-t border-b-2 whitespace-nowrap {border}{dim}"
        )>
            <button
                type="button"
                role="tab"
                aria-selected=is_selected.to_string()
                class="flex items-center gap-1 min-w-0 outline-none"
                title=tab.title.clone()
                on:click=move |_| on_select.run(select_id.clone())
            >
                <span class="truncate max-w-[12rem] text-text-primary">{tab.title.clone()}</span>
            </button>
            <button
                type="button"
                class="shrink-0 px-1 rounded text-text-tertiary hover:text-text-primary"
                title=close_tab_label.clone()
                aria-label=close_tab_label
                disabled=move || disabled.is_some_and(|d| d.get())
                on:click=move |_| {
                    if !disabled.is_some_and(|signal| signal.get_untracked()) {
                        on_close.run(close_id.clone());
                    }
                }
            >
                "\u{00d7}"
            </button>
        </div>
    }
}
