mod search {
    pub use aleph_slot_api::search::SearchResult;
}
// The runner snapshots both implementations before building either one.
#[path = "../../after.rs"]
mod after;
#[path = "../../before.rs"]
mod before;
use search::SearchResult;

// Non-default ports intentionally differ from the baseline and have their own unit test.
fn main() {
    let mut count = 0;
    for sources in 0..=12 {
        for seed in 0..80 {
            let mut batch = Vec::new();
            for source in 0..sources {
                let mut rows = Vec::new();
                for rank in 0..(source * 29 + seed * 13) % 16 {
                    let page = (rank * 5 + source * 3 + seed) % 11;
                    let query = [
                        "b=2&a=1",
                        "a=1&b=2",
                        "fbclid=4",
                        "ref_src=2",
                        "q=a+b",
                        "q=a%20b",
                        "key=ab&key=a",
                        "lang=中文&tag=%26",
                        "tag=%E0%A4%A",
                        "",
                        "x=1&x=1",
                        "url=https%3A%2F%2Fexample.org",
                    ][seed % 12];
                    let url = match (rank + source + seed) % 7 {
                        0 => format!("https://www.Example.org:443/{page}/?{query}#section"),
                        1 => format!("https://example.org/{page}?{query}&utm_source={source}"),
                        2 => format!("http://example.org/{page}?{query}"),
                        3 => format!("invalid {page}"),
                        4 => format!("https://example.org/{page}?{query}&gclid={source}"),
                        5 => format!("https://[::1]/{page}?{query}"),
                        _ => format!("https://应用.example/{page}?{query}"),
                    };
                    assert_eq!(before::identity(&url), after::identity(&url), "{url}");
                    rows.push(SearchResult::new(
                        format!("{source}:{rank}"),
                        url,
                        format!("{seed}:{page}"),
                    ));
                }
                batch.push(rows);
            }
            for limit in [0, 1, 2, 5, 10, 64, 100, usize::MAX] {
                let old = before::merge_by_rank_indexed(batch.clone(), limit);
                let new = after::merge_by_rank_indexed(batch.clone(), limit);
                assert_eq!(old, new, "sources={sources} seed={seed} limit={limit}");
                count += 1;
            }
        }
    }
    println!("PASS {count} complete ordered outputs including source indices and duplicate counts");
}
