pub fn next_read(
    last: i64,
    interval: i64,
    errors: u32,
    retry_at: Option<i64>,
    deadline: i64,
) -> Option<i64> {
    if interval <= 0 {
        return None;
    }
    let delay = interval
        .saturating_mul(2_i64.saturating_pow(errors))
        .min(interval.max(900_000));
    let earliest = last.checked_add(delay)?;
    let next = earliest.max(retry_at.unwrap_or(earliest));
    (next < deadline).then_some(next)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backs_off_from_double_interval_and_respects_later_limits() {
        for (errors, expected) in [
            (0, 60_000),
            (1, 120_000),
            (2, 240_000),
            (3, 480_000),
            (4, 900_000),
            (u32::MAX, 900_000),
        ] {
            assert_eq!(
                next_read(0, 60_000, errors, Some(10), 3_600_000),
                Some(expected)
            );
        }
        assert_eq!(
            next_read(0, 1_000_000, u32::MAX, None, 3_600_000),
            Some(1_000_000)
        );
        assert_eq!(next_read(0, 300_000, 0, Some(3_600_000), 3_600_000), None);
        assert_eq!(next_read(42, 300_000, 1, None, 3_600_000), Some(600_042));
    }

    #[test]
    fn never_schedules_after_overflow_or_at_deadline() {
        assert_eq!(next_read(0, 0, 0, None, 60_000), None);
        assert_eq!(next_read(i64::MAX - 1, 60_000, 0, None, i64::MAX), None);
        assert_eq!(
            next_read(0, i64::MAX - 1, u32::MAX, None, i64::MAX),
            Some(i64::MAX - 1)
        );
        assert_eq!(next_read(0, 60_000, 0, None, 60_000), None);
        assert_eq!(next_read(0, 60_000, 0, None, 60_001), Some(60_000));
    }
}
