//! Notifications. See `docs/spec/messages.md`, "Signals", and `docs/spec/syscalls.md`,
//! "signal and wait".

use abi::Error;
use kcore::cap::Rights;

use super::READ;
use super::scene::{
    BADGED_BELL, BELL, CLIENT, OTHER, SERVER, SPARE, bits_of, destroy, objects, result, returns,
    scene, signal, state, succeeds, wait, waits,
};
use super::threads::started;
use crate::common::model::{Kind, State};
use crate::common::{Os, SMALL, check_messages, own, some};

/// Makes a copy of the Notification with this badge.
fn with_badge(os: &mut Os, slot: u64, badge: u64) {
    let copied = os.copy(own(BELL), own(slot), Rights::ALL, badge);
    assert_eq!(copied, Ok(()));
}

/// "A Notification holds 64 bits, all 0 at first." And "`signal` sets the bits of the
/// badge of the capability used. A capability without a badge sets bit 0."
#[test]
fn a_signal_sets_the_bits_of_the_badge() {
    check_messages(|os| {
        let [_, client, _] = scene(os);
        let [bell] = objects(os, [BELL]);
        assert_eq!(os.bits(bell), 0);
        with_badge(os, SPARE, 1 << 63);
        for (slot, bits) in [
            (BADGED_BELL, 0b110),
            (BELL, 0b111),
            // Bits that are set already.
            (BADGED_BELL, 0b111),
            (SPARE, 1 << 63 | 0b111),
        ] {
            succeeds(os, client, signal(slot));
            assert_eq!(os.bits(bell), bits);
        }
    });
}

/// "`wait` returns all bits that are set and clears them. If none is set, it waits for
/// the next `signal`."
#[test]
fn wait_collects_all_bits() {
    check_messages(|os| {
        let [server, client, _] = scene(os);
        let [bell] = objects(os, [BELL]);
        for slot in [BELL, BADGED_BELL, BELL] {
            succeeds(os, client, signal(slot));
        }
        // It does not matter which capability the receiver has.
        succeeds(os, server, wait(BADGED_BELL));
        assert_eq!(bits_of(os, server), 0b111);
        assert_eq!(os.bits(bell), 0);
        waits(os, server, wait(BELL));
        assert_eq!(state(os, server), State::AwaitingSignal { at: bell });
        assert_eq!(os.waiting_at(bell), [server]);
        succeeds(os, client, signal(BADGED_BELL));
        assert_eq!((bits_of(os, server), result(os, server)), (0b110, Ok(())));
        assert_eq!(state(os, server), State::Ready);
        // The Thread took them, so none is left.
        assert_eq!(os.bits(bell), 0);
        assert_eq!(os.waiting_at(bell), []);
    });
}

/// "If several Threads wait, one `signal` wakes the one that came first. It gets all the
/// bits." Its priority does not matter.
#[test]
fn a_signal_wakes_the_first_of_several() {
    check_messages(|os| {
        let [first, second, sender] = scene(os);
        let third = started(os, 13, 5);
        let [bell] = objects(os, [BELL]);
        let threads = [first, second, third];
        for thread in threads {
            waits(os, thread, wait(BELL));
        }
        assert_eq!(os.set_priority(13, 9), Ok(()));
        assert_eq!(os.set_priority(OTHER, 20), Ok(()));
        for (at, thread) in threads.into_iter().enumerate() {
            assert_eq!(os.waiting_at(bell), threads[at..]);
            succeeds(os, sender, signal(BADGED_BELL));
            assert_eq!(bits_of(os, thread), 0b110);
            assert_eq!(state(os, thread), State::Ready);
        }
        succeeds(os, sender, signal(BADGED_BELL));
        assert_eq!(os.bits(bell), 0b110);
    });
}

/// "It never makes a sender wait."
#[test]
fn a_sender_never_waits() {
    check_messages(|os| {
        let [_, client, _] = scene(os);
        for _ in 0..5 {
            succeeds(os, client, signal(BELL));
        }
    });
}

/// "`signal` […] needs the Write right." "`wait` […] needs the Read right."
#[test]
fn each_right_allows_its_own_call() {
    check_messages(|os| {
        let [server, client, _] = scene(os);
        let [bell] = objects(os, [BELL]);
        let write = Rights {
            write: true,
            ..Rights::NONE
        };
        assert_eq!(os.copy(own(BELL), own(SPARE), READ, 0), Ok(()));
        assert_eq!(os.copy(own(BELL), own(SPARE + 1), write, 0), Ok(()));
        returns(os, client, signal(SPARE), Err(Error::MissingRight));
        returns(os, client, wait(SPARE + 1), Err(Error::MissingRight));
        assert_eq!(os.bits(bell), 0);
        waits(os, server, wait(SPARE));
        succeeds(os, client, signal(SPARE + 1));
        assert_eq!(bits_of(os, server), 1);
    });
}

/// The first, the middle and the last Thread leave a Notification.
#[test]
fn a_thread_can_leave_a_notification_from_anywhere() {
    check_messages(|os| {
        let threads = scene(os);
        let [bell] = objects(os, [BELL]);
        for leaves in some(0..3_usize) {
            for thread in threads {
                waits(os, thread, wait(BELL));
            }
            let slots = [SERVER, CLIENT, OTHER];
            assert_eq!(os.stop(slots[leaves]), Ok(()));
            assert_eq!(result(os, threads[leaves]), Err(Error::Cancelled));
            let mut rest = threads.to_vec();
            rest.remove(leaves);
            assert_eq!(os.waiting_at(bell), rest);
            for slot in slots {
                assert_eq!(os.stop(slot), Ok(()));
                assert_eq!(os.start(slot), Ok(()));
            }
        }
    });
}

/// "Deleting or revoking one capability […] does not end the wait of a Thread that used
/// it". And for a source that is gone: "the receiver can signal the bit itself and call
/// `wait` to clear what is left of an old source."
#[test]
fn an_old_source_leaves_only_its_bit() {
    check_messages(|os| {
        let [server, client, _] = scene(os);
        succeeds(os, client, signal(BADGED_BELL));
        destroy(os, BADGED_BELL);
        succeeds(os, server, signal(BELL));
        succeeds(os, server, wait(BELL));
        assert_eq!(bits_of(os, server), 0b111);
        // The waiting Thread loses the capability that it has used.
        with_badge(os, SPARE, 8);
        waits(os, server, wait(SPARE));
        destroy(os, SPARE);
        assert!(state(os, server).waits());
        succeeds(os, client, signal(BELL));
        assert_eq!(bits_of(os, server), 1);
    });
}

/// A Notification that dies with bits set and without a waiting Thread is "finished at
/// once", and a new one in the same place has none.
#[test]
fn a_new_notification_has_no_bits() {
    check_messages(|os| {
        let [_, client, _] = scene(os);
        for _ in 0..2 {
            let made = os.retype(own(SMALL), Kind::Notification, 0, 1, own(SPARE));
            assert_eq!(made, Ok(()));
            let [bell] = objects(os, [SPARE]);
            assert_eq!(os.bits(bell), 0);
            succeeds(os, client, signal(SPARE));
            assert_eq!(os.delete(own(SPARE)), Ok(()));
            assert_eq!(os.dying(), []);
        }
    });
}

/// An Endpoint is no Notification, and the other way round.
#[test]
fn the_kinds_are_not_mixed_up() {
    check_messages(|os| {
        use super::scene::{ENDPOINT, recv, send};
        let [_, client, _] = scene(os);
        for asks in [
            signal(ENDPOINT),
            wait(ENDPOINT),
            send(BELL, 0),
            recv(BELL, 0),
        ] {
            returns(os, client, asks, Err(Error::WrongKind));
        }
    });
}
