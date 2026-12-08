// A successful fallback must survive a return to the first choice and a fresh confirmation.
pub(crate) struct RankedAttempts {
    count: usize,
    candidate: usize,
    phase: AttemptPhase,
}

enum AttemptPhase {
    Candidate,
    RevisitFirst,
    ConfirmCandidate,
}
pub(crate) enum AttemptResult {
    Continue,
    Verified,
    Exhausted,
}

impl RankedAttempts {
    pub(crate) fn new(count: usize) -> Self {
        Self {
            count,
            candidate: 0,
            phase: AttemptPhase::Candidate,
        }
    }

    pub(crate) fn current(&self) -> usize {
        match self.phase {
            AttemptPhase::RevisitFirst => 0,
            _ => self.candidate,
        }
    }

    pub(crate) fn advance(&mut self, passed: bool) -> AttemptResult {
        match (&self.phase, passed) {
            (AttemptPhase::Candidate, true) if self.candidate > 0 => self.phase = AttemptPhase::RevisitFirst,
            (_, true) => return AttemptResult::Verified,
            (AttemptPhase::RevisitFirst, false) => self.phase = AttemptPhase::ConfirmCandidate,
            (_, false) => {
                self.candidate += 1;
                if self.candidate == self.count {
                    return AttemptResult::Exhausted;
                }
                self.phase = AttemptPhase::Candidate;
            }
        }
        AttemptResult::Continue
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn ranked_attempt_order() {
        use super::{AttemptResult, RankedAttempts};
        fn check(count: usize, expected: &[(usize, bool)], winner: Option<usize>) {
            let mut attempts = RankedAttempts::new(count);
            for (step, &(rank, success)) in expected.iter().enumerate() {
                assert_eq!(attempts.current() + 1, rank);
                let last = step + 1 == expected.len();
                match attempts.advance(success) {
                    AttemptResult::Continue => assert!(!last),
                    AttemptResult::Verified => assert!(last && winner == Some(rank)),
                    AttemptResult::Exhausted => assert!(last && winner.is_none()),
                }
            }
        }
        check(1, &[(1, true)], Some(1));
        check(3, &[(1, false), (2, true), (1, true)], Some(1));
        check(3, &[(1, false), (2, true), (1, false), (2, true)], Some(2));
        check(3, &[(1, false), (2, false), (3, true), (1, false), (3, true)], Some(3));
        check(
            3,
            &[
                (1, false),
                (2, true),
                (1, false),
                (2, false),
                (3, true),
                (1, false),
                (3, true),
            ],
            Some(3),
        );
        for winner in [4, 5, 10] {
            let mut sequence: Vec<_> = (1..winner).map(|rank| (rank, false)).collect();
            sequence.extend([(winner, true), (1, false), (winner, true)]);
            check(10, &sequence, Some(winner));
        }
        check(
            5,
            &[
                (1, false),
                (2, false),
                (3, false),
                (4, true),
                (1, false),
                (4, false),
                (5, true),
                (1, false),
                (5, true),
            ],
            Some(5),
        );
        check(2, &[(1, false), (2, true), (1, false), (2, false)], None);
        check(3, &[(1, false), (2, false), (3, false)], None);
    }
}
