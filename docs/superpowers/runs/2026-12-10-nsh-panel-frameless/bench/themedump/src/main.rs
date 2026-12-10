use shared_ui_logic::prefs::appearance::{theme_tokens, Appearance, Backdrop};

fn main() {
    let themes: serde_json::Value = ["solid", "frosted", "clear"]
        .into_iter()
        .map(|name| {
            let mut appearance = Appearance::default();
            appearance.translucency = serde_json::from_value(name.into()).expect("translucency name");
            (name.to_string(), theme_tokens(&appearance, Backdrop::Blurred))
        })
        .collect::<serde_json::Map<_, _>>()
        .into();
    println!("export const THEMES = {themes} as const;");
}
