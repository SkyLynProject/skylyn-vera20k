//! Single writer for the synchronous StandardPlayer admission sequence.
//! Admission never changes the meaning of a Gateway task's native effect.

use std::cell::RefCell;
use vera20k_sdk::{Order, Result, standard_player::{self, Admission}};

#[derive(Default)]
struct Cursor {
    frame: Option<u32>,
    next: u32,
    desynchronized: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum Submission {
    Queued(standard_player::OrderTicket),
    Attempted(Result<Admission>),
    Desynchronized,
}

impl Cursor {
    fn submit(
        &mut self,
        frame: u32,
        host: impl FnOnce(u32) -> Result<Admission>,
    ) -> Submission {
        if self.frame != Some(frame) {
            *self = Self { frame: Some(frame), ..Self::default() };
        }
        if self.desynchronized {
            return Submission::Desynchronized;
        }
        let ordinal = self.next;
        let result = host(ordinal);
        match result {
            Ok(Admission::Queued) => {
                // The native per-frame queue is bounded far below u32::MAX.
                self.next += 1;
            }
            Ok(Admission::Duplicate | Admission::Conflict | Admission::SequenceGap
                | Admission::StaleFrame | Admission::Unknown(_)) => {
                // No unique *new* accepted order can be attributed to this
                // attempt. Never guess an ordinal or fall back to legacy order.
                // The next host frame starts a new native sequence.
                self.desynchronized = true;
            }
            Ok(Admission::Backpressure) | Err(_) => {
                // The host did not consume this ordinal. Other independently
                // valid (possibly smaller) orders may still be admissible.
            }
        }
        match result {
            Ok(Admission::Queued) => Submission::Queued(standard_player::OrderTicket { frame, ordinal }),
            _ => Submission::Attempted(result),
        }
    }
}

thread_local! {
    static CURSOR: RefCell<Cursor> = RefCell::new(Cursor::default());
}

pub(super) fn invalidate() {
    CURSOR.with(|cursor| *cursor.borrow_mut() = Cursor::default());
}

pub(super) fn send(order: &Order<'_>) -> Option<standard_player::OrderTicket> {
    let frame = super::client::frame() as u32;
    let result = CURSOR.with(|cursor| {
        cursor.borrow_mut().submit(frame, |ordinal| {
            standard_player::order_at(frame, ordinal, order)
        })
    });
    if let Submission::Queued(ticket) = result {
        super::client::log("skylyn sent");
        Some(ticket)
    } else {
        #[cfg(feature = "host-probes")]
        super::client::log(&format!("skylyn admission frame={frame} result={result:?}"));
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vera20k_sdk::Status;

    #[test]
    fn only_new_admissions_consume_an_ordinal() {
        let mut cursor = Cursor::default();
        for (ordinal, reply) in [
            (0, Ok(Admission::Queued)),
            (1, Err(Status::Refused)),
            (1, Ok(Admission::Backpressure)),
            (1, Ok(Admission::Queued)),
            (2, Ok(Admission::Queued)),
        ] {
            assert_eq!(cursor.submit(5, |actual| {
                assert_eq!(actual, ordinal);
                reply
            }), if reply == Ok(Admission::Queued) {
                Submission::Queued(standard_player::OrderTicket { frame: 5, ordinal })
            } else { Submission::Attempted(reply) });
        }
        assert_eq!(cursor.submit(6, |n| {
            assert_eq!(n, 0);
            Ok(Admission::Queued)
        }), Submission::Queued(standard_player::OrderTicket { frame: 6, ordinal: 0 }));
    }

    #[test]
    fn inconsistent_sequence_never_creates_a_new_submission() {
        for reply in [Admission::Duplicate, Admission::Conflict, Admission::SequenceGap,
            Admission::StaleFrame, Admission::Unknown(71)] {
            let mut cursor = Cursor::default();
            assert_eq!(cursor.submit(5, |_| Ok(reply)), Submission::Attempted(Ok(reply)));
            assert_eq!(cursor.submit(5, |_| panic!("ambiguous sequence must not write")),
                Submission::Desynchronized);
            assert_eq!(cursor.submit(6, |n| {
                assert_eq!(n, 0);
                Ok(Admission::Queued)
            }), Submission::Queued(standard_player::OrderTicket { frame: 6, ordinal: 0 }));
        }
    }

    #[test]
    fn rewind_restarts_at_zero_without_replaying_old_work() {
        let mut cursor = Cursor::default();
        cursor.submit(20, |_| Ok(Admission::Queued));
        assert_eq!(cursor.submit(10, |n| {
            assert_eq!(n, 0);
            Ok(Admission::Queued)
        }), Submission::Queued(standard_player::OrderTicket { frame: 10, ordinal: 0 }));
    }
}
