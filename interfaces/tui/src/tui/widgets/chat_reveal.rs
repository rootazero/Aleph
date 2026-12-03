use std::time::{Duration, Instant};

const SETTLE: Duration = Duration::from_millis(250);
const ROW_TICK: Duration = Duration::from_millis(50);

#[derive(Clone, Copy)]
pub(super) enum RowRevealPhase {
    Live,
    Succeeded,
    Immediate,
}

#[derive(Debug, Default)]
pub(crate) struct RowReveal {
    id: String,
    width: u16,
    shown: usize,
    last_advance: Option<Instant>,
    success: Option<(Instant, usize)>,
    pending: bool,
}

impl RowReveal {
    pub(crate) fn pending(&self) -> bool {
        self.pending
    }

    pub(crate) fn id(&self) -> &str {
        &self.id
    }

    pub(crate) fn is_settling(&self, id: &str) -> bool {
        self.id == id && self.success.is_some()
    }

    pub(crate) fn flush(&mut self) {
        self.pending = false;
        self.success = None;
        self.shown = usize::MAX;
    }

    pub(crate) fn succeed(&mut self, live: &str, answer: &str, now: Instant) {
        if self.id == live {
            self.id = answer.to_owned();
            self.success = Some((now, self.shown));
        }
    }

    pub(super) fn advance(
        &mut self,
        id: &str,
        width: u16,
        rows: usize,
        phase: RowRevealPhase,
        now: Instant,
    ) -> usize {
        let new_entry = self.id != id;
        let reflow = !new_entry && self.width != width;
        if new_entry {
            *self = Self {
                id: id.to_owned(),
                width,
                shown: 1,
                last_advance: Some(now),
                ..Self::default()
            };
        }
        if reflow || matches!(phase, RowRevealPhase::Immediate) {
            self.width = width;
            self.shown = rows;
            self.pending = false;
            self.success = None;
            self.last_advance = Some(now);
            return rows;
        }
        if let Some((start, first)) = self.success {
            let elapsed = now.saturating_duration_since(start).min(SETTLE);
            let remaining = rows.saturating_sub(first);
            self.shown = first
                + (remaining as f64 * elapsed.as_secs_f64() / SETTLE.as_secs_f64()).ceil() as usize;
        } else if let Some(last) = self.last_advance {
            let ticks = (now.saturating_duration_since(last).as_millis() / ROW_TICK.as_millis())
                .min(5) as usize;
            if ticks > 0 {
                let remaining = rows.saturating_sub(self.shown);
                self.shown = self
                    .shown
                    .saturating_add(ticks * remaining.div_ceil(5).max(1));
                self.last_advance = Some(now);
            }
        }
        self.shown = self.shown.min(rows);
        self.pending = self.shown < rows;
        if !self.pending {
            self.success = None;
            self.last_advance = Some(now);
        }
        self.shown
    }
}

#[cfg(test)]
mod tests {
    use super::{RowReveal, RowRevealPhase};
    use std::time::{Duration, Instant};

    #[test]
    fn burst_advances_over_multiple_draws() {
        let mut reveal = RowReveal::default();
        let now = Instant::now();
        let first = reveal.advance("live", 80, 8, RowRevealPhase::Live, now);
        let next = reveal.advance(
            "live",
            80,
            8,
            RowRevealPhase::Live,
            now + Duration::from_millis(50),
        );
        assert!((1..8).contains(&first));
        assert!(next > first && next < 8);
    }

    #[test]
    fn finished_burst_converges_within_250_ms() {
        let mut reveal = RowReveal::default();
        let now = Instant::now();
        reveal.advance("step", 80, 8, RowRevealPhase::Live, now);
        reveal.succeed("step", "answer", now);
        let first = reveal.advance("answer", 80, 8, RowRevealPhase::Succeeded, now);
        let next = reveal.advance(
            "answer",
            80,
            8,
            RowRevealPhase::Succeeded,
            now + Duration::from_millis(50),
        );
        assert!(first < next && next < 8);
        assert_eq!(
            reveal.advance(
                "answer",
                80,
                8,
                RowRevealPhase::Succeeded,
                now + Duration::from_millis(250)
            ),
            8
        );
        assert!(!reveal.pending());
    }
}
