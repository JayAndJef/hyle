//! Waits that end early: every row and column of the table in `docs/spec/messages.md`,
//! "When waiting ends early".

use abi::Error;
use kcore::cap::Rights;

use super::scene::{
    BADGED, BELL, CLIENT, ENDPOINT, OTHER, REPLIES, SERVER, SPARE, call, destroy, faults, message,
    objects, recv, reply_recv, result, scene, send, sent, set_handler, state, succeeds, sweep_all,
    wait, waits,
};
use crate::common::model::State;
use crate::common::{Os, ROOMY, check_messages, of_thread, own, some};

/// Everything that a Thread can wait for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Waits {
    ToSend,
    ToCall,
    ToReportAFault,
    ToReceive,
    ToReceiveAfterAnAnswer,
    ForAnAnswer,
    ForTheAnswerToAFault,
    ForASignal,
}

impl Waits {
    const ALL: [Self; 8] = [
        Self::ToSend,
        Self::ToCall,
        Self::ToReportAFault,
        Self::ToReceive,
        Self::ToReceiveAfterAnAnswer,
        Self::ForAnAnswer,
        Self::ForTheAnswerToAFault,
        Self::ForASignal,
    ];

    /// The two columns of the table.
    fn is_after_a_fault(self) -> bool {
        matches!(self, Self::ToReportAFault | Self::ForTheAnswerToAFault)
    }

    /// Returns the slot of the Endpoint or Notification where the Thread waits.
    fn object(self) -> Option<u64> {
        match self {
            Self::ForASignal => Some(BELL),
            Self::ForAnAnswer | Self::ForTheAnswerToAFault => None,
            _ => Some(ENDPOINT),
        }
    }

    /// Returns the result of the call if the wait ends early.
    fn error(self) -> Error {
        match self {
            Self::ForAnAnswer => Error::NoReply,
            _ => Error::Cancelled,
        }
    }

    /// Lets the client wait in this way.
    fn begin(self, os: &mut Os, threads: [u64; 3]) {
        let [server, client, _] = threads;
        set_handler(os, CLIENT, BADGED);
        match self {
            Self::ToSend => waits(os, client, send(BADGED, 1)),
            Self::ToCall => waits(os, client, call(BADGED, 1)),
            Self::ToReportAFault => faults(os, client, [14, 1, 2, 3]),
            Self::ToReceive => waits(os, client, recv(ENDPOINT, REPLIES[1])),
            Self::ToReceiveAfterAnAnswer => {
                waits(os, client, reply_recv(ENDPOINT, REPLIES[1], 0));
            }
            Self::ForAnAnswer => {
                waits(os, client, call(BADGED, 1));
                succeeds(os, server, recv(ENDPOINT, REPLIES[0]));
            }
            Self::ForTheAnswerToAFault => {
                faults(os, client, [14, 1, 2, 3]);
                succeeds(os, server, recv(ENDPOINT, REPLIES[0]));
            }
            Self::ForASignal => waits(os, client, wait(BELL)),
        }
        assert!(state(os, client).waits());
    }
}

/// Runs a test for each way to wait, and takes back everything in between.
fn for_all(os: &mut Os, test: impl Fn(&mut Os, Waits, [u64; 3])) {
    for_each(os, Waits::ALL, test);
}

fn for_each(
    os: &mut Os,
    ways: impl IntoIterator<Item = Waits>,
    test: impl Fn(&mut Os, Waits, [u64; 3]),
) {
    for way in ways {
        let threads = scene(os);
        way.begin(os, threads);
        test(os, way, threads);
        assert_eq!(os.revoke(own(ROOMY)), Ok(()));
        sweep_all(os);
    }
}

/// Checks that only the result of the call differs from `before`: "Apart from the
/// result of the call, no register changes. After a fault, none does."
#[track_caller]
fn only_the_result_changed(
    os: &Os,
    thread: u64,
    before: [u64; kcore::machine::REGISTERS],
    error: Option<Error>,
) {
    let mut expected = before;
    if let Some(error) = error {
        expected[os.layout.machine.registers.number] = error.number();
    }
    assert_eq!(os.thread(thread).registers, expected);
}

/// Row 1: "The Endpoint or Notification dies". A call returns `Cancelled`, and after a
/// fault the Thread is Stopped. A Thread that waits for an answer does not notice.
#[test]
fn the_endpoint_or_notification_dies() {
    check_messages(|os| {
        for_all(os, |os, way, [_, client, _]| {
            let before = os.thread(client);
            destroy(os, ENDPOINT);
            destroy(os, BELL);
            sweep_all(os);
            if way.object().is_none() {
                assert_eq!(os.thread(client), before, "{way:?}");
            } else if way.is_after_a_fault() {
                assert_eq!(state(os, client), State::Stopped, "{way:?}");
                only_the_result_changed(os, client, before.registers, None);
            } else {
                assert_eq!(state(os, client), State::Ready, "{way:?}");
                let error = Some(Error::Cancelled);
                only_the_result_changed(os, client, before.registers, error);
            }
        });
    });
}

/// Row 2: "The Reply dies while the Thread waits for its answer". A call returns
/// `NoReply`, and after a fault the Thread is Stopped. Nobody else is affected, apart
/// from a receiver that loses its Reply.
#[test]
fn the_reply_dies() {
    check_messages(|os| {
        for_all(os, |os, way, [_, client, _]| {
            let before = os.thread(client);
            let [endpoint] = objects(os, [ENDPOINT]);
            for slot in REPLIES {
                destroy(os, slot);
            }
            // "Reply: finished at once."
            assert_eq!(os.dying(), []);
            let mut expected = before;
            match way {
                Waits::ForAnAnswer => {
                    assert_eq!(state(os, client), State::Ready);
                    let error = Some(Error::NoReply);
                    only_the_result_changed(os, client, before.registers, error);
                    return;
                }
                Waits::ForTheAnswerToAFault => {
                    assert_eq!(state(os, client), State::Stopped);
                    only_the_result_changed(os, client, before.registers, None);
                    return;
                }
                Waits::ToReceive | Waits::ToReceiveAfterAnAnswer => {
                    expected.state = State::Receiving {
                        at: endpoint,
                        reply: None,
                    };
                }
                _ => {}
            }
            assert_eq!(os.thread(client), expected, "{way:?}");
        });
    });
}

/// Row 3: "Another Thread stops it". "It is Stopped. The call returns `Cancelled` or
/// `NoReply`, as above, once it is started again". After a fault, no register changes.
#[test]
fn another_thread_stops_it() {
    check_messages(|os| {
        for_all(os, |os, way, [_, client, _]| {
            let before = os.thread(client).registers;
            let [endpoint, bell, one, two] = objects(os, [ENDPOINT, BELL, REPLIES[0], REPLIES[1]]);
            assert_eq!(os.stop(CLIENT), Ok(()));
            let error = (!way.is_after_a_fault()).then(|| way.error());
            for _ in 0..2 {
                assert_eq!(state(os, client), State::Stopped, "{way:?}");
                only_the_result_changed(os, client, before, error);
                // Stopping it again changes nothing.
                assert_eq!(os.stop(CLIENT), Ok(()));
            }
            // It is in no list, and no Reply names it.
            for object in [endpoint, bell] {
                assert_eq!(os.waiting_at(object), []);
            }
            for reply in [one, two] {
                assert_eq!(os.user_of(reply), None);
            }
            assert_eq!(os.start(CLIENT), Ok(()));
            assert_eq!(state(os, client), State::Ready);
            only_the_result_changed(os, client, before, error);
        });
    });
}

/// Row 4: "Another Thread destroys it", "It is gone". "A dying Thread never runs again,
/// from the moment its last capability is deleted", so it leaves everything at once.
#[test]
fn another_thread_destroys_it() {
    check_messages(|os| {
        for_all(os, |os, way, [_, client, other]| {
            let [endpoint, bell, one, two] = objects(os, [ENDPOINT, BELL, REPLIES[0], REPLIES[1]]);
            assert_eq!(os.delete(own(CLIENT)), Ok(()));
            assert_eq!(os.dying(), [client], "{way:?}");
            for object in [endpoint, bell] {
                assert_eq!(os.waiting_at(object), []);
            }
            for reply in [one, two] {
                assert_eq!(os.user_of(reply), None);
            }
            // The objects are free for others.
            assert_eq!(os.stop(SERVER), Ok(()));
            waits(os, other, recv(ENDPOINT, REPLIES[0]));
            sweep_all(os);
            assert!(state(os, other).waits());
        });
    });
}

/// A Thread that is stopped while it waits, and started again, can wait again. Then
/// the first wait has left nothing behind.
#[test]
fn a_thread_can_wait_again() {
    check_messages(|os| {
        for_each(os, some(Waits::ALL), |os, way, threads| {
            for _ in 0..2 {
                assert_eq!(os.stop(CLIENT), Ok(()));
                assert_eq!(os.start(CLIENT), Ok(()));
                way.begin(os, threads);
            }
        });
    });
}

/// The turn of a Thread that is stopped is over: "`start` puts a Thread at the back of
/// its queue, with a new turn."
#[test]
fn a_stopped_wait_gives_a_new_turn() {
    check_messages(|os| {
        let turn = os.layout.machine.turn;
        for_each(os, some(Waits::ALL), |os, way, [_, client, _]| {
            assert_eq!(os.stop(CLIENT), Ok(()));
            assert_eq!(os.start(CLIENT), Ok(()));
            assert_eq!(os.thread(client).left, Some(turn), "{way:?}");
            assert_eq!(os.queue(5).last(), Some(&client), "{way:?}");
        });
    });
}

/// A dying Thread keeps its slots until they are emptied. If one of them holds the last
/// capability for the Endpoint where another Thread waits, that wait ends then.
#[test]
fn a_dying_thread_lets_go_of_its_handler() {
    check_messages(|os| {
        let [_, _, other] = scene(os);
        super::make(os, crate::common::model::Kind::Endpoint, 1, SPARE);
        set_handler(os, CLIENT, SPARE);
        waits(os, other, send(SPARE, 1));
        assert_eq!(os.delete(own(SPARE)), Ok(()));
        assert_eq!(os.delete(own(CLIENT)), Ok(()));
        assert!(state(os, other).waits());
        sweep_all(os);
        assert_eq!(result(os, other), Err(Error::Cancelled));
        assert_eq!(state(os, other), State::Ready);
    });
}

/// A Thread can take away the Endpoint, the Reply and the Notification that it does not
/// wait for, and nothing happens to it.
#[test]
fn an_object_without_waiting_threads_dies_quietly() {
    check_messages(|os| {
        let [server, ..] = scene(os);
        super::scene::run(os, server);
        let before = os.thread(server);
        for slot in [ENDPOINT, REPLIES[0], REPLIES[1], BELL] {
            destroy(os, slot);
        }
        assert_eq!(os.dying(), []);
        assert_eq!(os.thread(server), before);
        assert_eq!(os.current(), Some(server));
    });
}

/// "Deleting or revoking one capability for an Endpoint does not end the wait of a
/// Thread that used it", whatever slot that capability is in: also the Thread's own
/// slot 3.
#[test]
fn a_wait_does_not_need_its_capability() {
    check_messages(|os| {
        for_each(os, some(Waits::ALL), |os, way, [_, client, _]| {
            let before = os.thread(client);
            for slot in [own(BADGED), of_thread(CLIENT, 3)] {
                assert_eq!(os.delete(slot), Ok(()));
            }
            for slot in [ENDPOINT, BELL, REPLIES[0], REPLIES[1]] {
                assert_eq!(os.revoke(own(slot)), Ok(()));
                assert_eq!(os.copy(own(slot), own(SPARE), Rights::NONE, 0), Ok(()));
                assert_eq!(os.delete(own(slot)), Ok(()));
                assert_eq!(os.move_cap(own(SPARE), own(slot)), Ok(()));
            }
            assert_eq!(os.thread(client), before, "{way:?}");
            assert_eq!(os.dying(), []);
        });
    });
}

/// A cancelled receiver has received nothing, and the next message goes to the next
/// receiver.
#[test]
fn a_cancelled_receiver_misses_no_message() {
    check_messages(|os| {
        let [first, sender, second] = scene(os);
        waits(os, first, recv(ENDPOINT, 0));
        waits(os, second, recv(ENDPOINT, 0));
        assert_eq!(os.stop(SERVER), Ok(()));
        succeeds(os, sender, send(BADGED, 4));
        assert_eq!(message(os, second), sent(42, 4));
        assert_eq!(result(os, first), Err(Error::Cancelled));
        assert_eq!(os.stop(OTHER), Ok(()));
        // The message had arrived, so its result stays.
        assert_eq!(result(os, second), Ok(()));
    });
}
