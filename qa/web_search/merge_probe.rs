use std::hint::black_box;
use std::time::Instant;

mod search {
    pub use aleph_slot_api::search::SearchResult;
}

mod merge;

use search::SearchResult;

fn rows(sources: usize, per_source: usize, duplicate: bool) -> Vec<Vec<SearchResult>> {
    (0..sources)
        .map(|source| {
            (0..per_source)
                .map(|rank| {
                    let index = if duplicate {
                        rank
                    } else {
                        source * per_source + rank
                    };
                    SearchResult::new(
                        format!("Doc {index}"),
                        format!("https://example.org/doc/{index}?b=2&utm_source={source}&a=1"),
                        "Fixture passage ".repeat(40),
                    )
                })
                .collect()
        })
        .collect()
}

fn benchmark(sources: usize, per_source: usize, duplicate: bool, limit: usize) {
    let input = rows(sources, per_source, duplicate);
    let unique = if duplicate {
        per_source
    } else {
        sources * per_source
    };
    let expected_duplicates = sources * per_source - unique;
    let mut samples = Vec::with_capacity(101);
    for iteration in 0..121 {
        let batch = input.clone();
        let start = Instant::now();
        let (merged, duplicates) = black_box(merge::merge_by_rank_indexed(black_box(batch), limit));
        let elapsed = start.elapsed().as_nanos();
        assert_eq!(merged.len(), unique.min(limit));
        assert_eq!(duplicates, expected_duplicates);
        assert_eq!(merged[0].0, 0);
        if iteration >= 20 {
            samples.push(elapsed);
        }
    }
    samples.sort_unstable();
    println!(
        "sources={sources} per_source={per_source} duplicate={duplicate} limit={limit} n={} p50_ns={} p95_ns={} duplicate_count={expected_duplicates}",
        samples.len(),
        samples[50],
        samples[95],
    );
}

fn main() {
    for (sources, per_source) in [(2, 10), (9, 100), (36, 100)] {
        for duplicate in [false, true] {
            for limit in [5, 100] {
                benchmark(sources, per_source, duplicate, limit);
            }
        }
    }
}
