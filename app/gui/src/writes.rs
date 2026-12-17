//! Which of the server's answers may be drawn while writes are in flight. An
//! answer asked for before a write landed may hold what was before it, so it
//! is let go, and everything is read again once the writes have landed.

#[derive(Default)]
pub struct Writes {
    in_flight: usize,
    /// How many have ended, done or not: one that failed may still have
    /// changed something, as when its answer was lost.
    ended: u64,
    /// An answer was let go and nothing has been asked again since.
    missed: bool,
    /// `ended` when everything was last read again: an older answer let go
    /// since then is already being asked for.
    covered: Option<u64>,
}

impl Writes {
    /// A mark for a request about to be made, which its answer is judged by.
    pub fn mark(&self) -> u64 {
        self.ended
    }

    /// A write begins; its own read back is judged by the mark returned.
    pub fn begin(&mut self) -> u64 {
        self.in_flight += 1;
        self.ended
    }

    /// The write begun at `mark` ended. Whether its read back may be drawn:
    /// not when another write overlapped it, whose change it may lack.
    pub fn end(&mut self, mark: u64) -> bool {
        self.in_flight = self.in_flight.saturating_sub(1);
        let alone = self.in_flight == 0 && self.ended == mark;
        self.ended += 1;
        self.missed |= !alone;
        alone
    }

    /// Whether a read asked for at `mark` may be drawn: no write is in
    /// flight and none ended since.
    pub fn current(&mut self, mark: u64) -> bool {
        let current = self.in_flight == 0 && self.ended == mark;
        if !current && (self.in_flight > 0 || self.covered != Some(self.ended)) {
            self.missed = true;
        }
        current
    }

    /// Something the page needs was not read: everything is to be again.
    pub fn miss(&mut self) {
        self.missed = true;
    }

    /// Whether everything is to be read again now.
    pub fn due(&self) -> bool {
        self.missed && self.in_flight == 0
    }

    /// Everything is being read again.
    pub fn refreshed(&mut self) {
        if self.in_flight == 0 {
            self.missed = false;
            self.covered = Some(self.ended);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_read_with_no_write_about_is_drawn() {
        let mut writes = Writes::default();
        let read = writes.mark();
        assert!(writes.current(read));
        assert!(!writes.due());
    }

    #[test]
    fn a_read_answered_during_a_write_is_asked_again_once_it_ends() {
        let mut writes = Writes::default();
        let read = writes.mark();
        let write = writes.begin();
        assert!(!writes.current(read));
        assert!(!writes.due());
        assert!(writes.end(write));
        assert!(writes.due());
    }

    #[test]
    fn reads_answered_after_a_write_ended_are_asked_again_once_between_them() {
        let mut writes = Writes::default();
        let (first, second) = (writes.mark(), writes.mark());
        let write = writes.begin();
        writes.end(write);
        assert!(!writes.current(first));
        assert!(writes.due());
        writes.refreshed();
        assert!(!writes.current(second));
        assert!(!writes.due());
        assert!(writes.current(writes.mark()));
    }

    #[test]
    fn neither_of_two_overlapping_writes_draws_its_read_back() {
        let mut writes = Writes::default();
        let (first, second) = (writes.begin(), writes.begin());
        assert!(!writes.end(second));
        assert!(!writes.due());
        assert!(!writes.end(first));
        assert!(writes.due());
    }
}
