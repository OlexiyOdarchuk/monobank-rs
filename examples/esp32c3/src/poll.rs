//! Volatile coverage of successful statement polls, separate from the flash cursor.
#[derive(Default)]
pub(crate) struct PollWindow {
    through: Option<i64>,
}

impl PollWindow {
    pub(crate) fn start(&self, saved: i64, now: i64) -> i64 {
        // Keep a one-hour margin below the bank's 31-day + 1-hour limit.
        // Only slide over time covered by a previous complete response.
        let floor = now.saturating_sub(31 * 86_400);
        saved.max(floor.min(self.through.unwrap_or(saved)))
    }

    pub(crate) fn record(&mut self, now: i64, complete: bool, rows: usize) -> bool {
        if !complete || rows >= 500 {
            return false;
        }
        self.through = Some(now);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::PollWindow;
    use crate::cursor::Cursor;

    const DAY: i64 = 86_400;
    const MAX: i64 = 31 * DAY + 3600;

    #[test]
    fn two_quiet_months_stay_in_range_without_writing_flash() {
        let mut window = PollWindow::default();
        let mut cursor = Cursor::new(0);
        for now in (60..=62 * DAY).step_by(60) {
            let start = window.start(cursor.from(), now);
            assert!(
                (1..=MAX).contains(&(now - start)),
                "invalid window at {now}"
            );
            assert!(start <= now - 60);
            window.record(now, true, 0);
            assert!(cursor.checkpoint().unwrap().is_none());
        }
        assert_eq!(cursor.from(), 0);
        assert_eq!(window.start(62 * DAY, 62 * DAY + 60), 62 * DAY);
    }

    #[test]
    fn never_skip_unread_time_after_an_interrupted_or_full_page() {
        let mut window = PollWindow::default();
        assert!(window.record(100, true, 499));
        assert!(!window.record(150, false, 1));
        assert!(!window.record(200, true, 500));
        assert_eq!(window.start(10, 100 + MAX), 100);
        assert_eq!(window.start(10, 101 + MAX), 100);
        assert_eq!(PollWindow::default().start(10, 101 + MAX), 10);
    }
}
