use aleph_i18n::{chat, checked_count, Locale};
use serde_json::Value;

#[test]
fn catalog_contract() {
    assert_eq!(
        chat::message_count(Locale::resolve("en-US"), 1),
        "1 message"
    );
    assert_eq!(Locale::resolve("ZH_cn").tag(), "zh-Hans");
    assert_eq!(Locale::resolve("zh-TW").tag(), "zh-Hans");
    assert_eq!(Locale::resolve("unknown").tag(), "en");
    assert_eq!(checked_count(0), Some(0));
    assert_eq!(checked_count(9007199254740991), Some(9007199254740991));
    assert_eq!(checked_count(9007199254740992), None);
    assert_eq!(checked_count(u64::MAX), None);

    let cases: Vec<Value> =
        serde_json::from_str(include_str!("../../../tools/i18n/fixtures.json")).unwrap();
    for case in cases {
        // Synthetic translations run in the generated unit tests only.
        if case.get("templates").is_some() || case["missing"] == true {
            continue;
        }
        let locale = Locale::resolve(case["locale"].as_str().unwrap());
        let actual = match case["key"].as_str().unwrap() {
            "chat.message_count" => {
                chat::message_count(locale, case["args"]["count"].as_u64().unwrap())
            }
            "chat.send" => chat::send(locale),
            key => panic!("unhandled fixture {key}"),
        };
        assert_eq!(actual, case["expected"], "{case}");
    }
}
