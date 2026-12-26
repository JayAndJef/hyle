//! Requests: which client pays for a server while it works for it.
//!
//! `docs/spec/processor-time.md` specifies them, and `docs/design/processor-time.md`
//! explains the code. A Thread works on a request from the moment when it receives a
//! message with a Reply until the caller does not wait for the answer any more. Meanwhile
//! these words of the Thread are used. Otherwise they are 0:
//!
//! | Bytes | Hold |
//! |---|---|
//! | 568 | The share of the client, as a [`Stored`]. 0 if that uses none |
//! | 576 | The Reply for the answer |
//! | 584 | The server's place in the chain of this client, from 1 to 8 |
//! | 592 | 1 if the server pays for itself for now, otherwise 0 |
//!
//! Byte 56 of the Reply names the server. Addresses are stored plus 1. Rule 29 of the
//! invariants says how all of this fits together.

use crate::addr::{PhysAddr, SizeBits};
use crate::mem::Window;
use crate::message;
use crate::share::{Number, Shares, Stored};
use crate::slot::{decode_address, encode_address};
use crate::thread::{Scheduler, State, load_own_share, load_state};

/// Where in a Thread the client's share is.
const CLIENT: u64 = 568;
/// Where the Reply of its request is.
const REQUEST: u64 = 576;
/// Where its place in the chain is.
const PLACE: u64 = 584;
/// Where it says whether it pays for itself.
const PAYS_ITSELF: u64 = 592;
/// Where a Reply names the server.
const SERVER: u64 = 56;

/// How many servers in a chain one client pays for.
pub(crate) const MOST_SERVERS: u64 = 8;

/// The fields about the request of a Thread, as they are stored. For `check_all`, which
/// must not stop at a wrong value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RawRequest {
    /// The share of the client.
    pub client: u64,
    /// The address of the Reply plus 1, or 0 for no request.
    pub reply: u64,
    /// The place in the chain.
    pub place: u64,
    /// Whether the server pays for itself: 0 or 1.
    pub pays_itself: u64,
}

impl RawRequest {
    /// The Thread works on no request.
    pub(crate) const NONE: Self = Self {
        client: 0,
        reply: 0,
        place: 0,
        pays_itself: 0,
    };
}

/// Reads the fields about the request of a Thread.
pub(crate) fn load_raw_request(mem: &Window, thread: PhysAddr) -> RawRequest {
    RawRequest {
        client: mem.read_word(thread.plus(CLIENT)),
        reply: mem.read_word(thread.plus(REQUEST)),
        place: mem.read_word(thread.plus(PLACE)),
        pays_itself: mem.read_word(thread.plus(PAYS_ITSELF)),
    }
}

/// Reads which server a Reply names, as it is stored: the address plus 1, or 0 for none.
pub(crate) fn load_raw_server(mem: &Window, reply: PhysAddr) -> u64 {
    mem.read_word(reply.plus(SERVER))
}

/// Returns the server that works on the request of a Reply, if there is one.
fn load_server(mem: &Window, reply: PhysAddr) -> Option<PhysAddr> {
    decode_address(load_raw_server(mem, reply), SizeBits::THREAD)
}

/// Changes what [`load_server`] returns, and nothing else.
fn store_server(mem: &mut Window, reply: PhysAddr, server: Option<PhysAddr>) {
    mem.write_word(reply.plus(SERVER), encode_address(server));
}

/// Changes all fields about the request of a Thread, and nothing else.
fn store_request(mem: &mut Window, thread: PhysAddr, request: RawRequest) {
    mem.write_word(thread.plus(CLIENT), request.client);
    mem.write_word(thread.plus(REQUEST), request.reply);
    mem.write_word(thread.plus(PLACE), request.place);
    mem.write_word(thread.plus(PAYS_ITSELF), request.pays_itself);
}

/// Returns the share that stands for a Thread, and whether that is the one of a client.
/// `None` if no share does.
pub(crate) fn payer(mem: &Window, shares: &Shares, thread: PhysAddr) -> Option<(Number, bool)> {
    if mem.read_word(thread.plus(PAYS_ITSELF)) == 0
        && let Some(client) = shares.right(Stored::from_raw(mem.read_word(thread.plus(CLIENT))))
    {
        return Some((client, true));
    }
    let own = shares.right(load_own_share(mem, thread))?;
    Some((own, false))
}

/// Decides who pays for a Thread from now on: the client if its share has time left, and
/// otherwise the Thread itself. Does nothing for a Thread that works on no request. The
/// Thread must be in no queue, because its group can change.
///
/// Call this only at the moments that the specification names. In between, a server stays
/// with the one that pays, even if the client's share has got its next amount.
pub(crate) fn decide(mem: &mut Window, shares: &Shares, thread: PhysAddr) {
    let request = load_raw_request(mem, thread);
    if request.reply == 0 {
        return;
    }
    let client = shares.right(Stored::from_raw(request.client));
    let pays_itself = match client {
        Some(client) => !shares.covers(client),
        None => true,
    };
    mem.write_word(thread.plus(PAYS_ITSELF), u64::from(pays_itself));
}

/// Lets a server pay for itself if the share of its client has nothing left. If the server
/// pays for itself already, that does not change. It must be in no queue.
pub(crate) fn leave_empty_client(mem: &mut Window, shares: &Shares, thread: PhysAddr) {
    if mem.read_word(thread.plus(PAYS_ITSELF)) == 0 {
        decide(mem, shares, thread);
    }
}

/// Lets `server` work on the request of `caller`, which gets its answer through `reply`.
/// The server works on no other request, and is in no queue.
///
/// If the caller is a server itself, both have the same client, also if the caller pays for
/// itself at the moment. A caller without a right client, and the last one that fits into
/// the chain, is the client itself.
pub(crate) fn begin(
    mem: &mut Window,
    shares: &Shares,
    server: PhysAddr,
    caller: PhysAddr,
    reply: PhysAddr,
) {
    let above = load_raw_request(mem, caller);
    let has_client = shares.right(Stored::from_raw(above.client)).is_some();
    let (client, place) = if has_client && above.place < MOST_SERVERS {
        (above.client, above.place.saturating_add(1))
    } else {
        (own_share(mem, shares, caller), 1)
    };
    let request = RawRequest {
        client,
        reply: encode_address(Some(reply)),
        place,
        pays_itself: 0,
    };
    store_request(mem, server, request);
    store_server(mem, reply, Some(server));
    decide(mem, shares, server);
}

/// Returns the share that a Thread uses, as a server stores it: 0 if there is none any
/// more. So two servers with the same client always store the same.
fn own_share(mem: &Window, shares: &Shares, thread: PhysAddr) -> u64 {
    let own = load_own_share(mem, thread);
    match shares.right(own) {
        Some(_) => own.raw(),
        None => 0,
    }
}

/// Ends the request that a Thread works on. Does nothing if there is none. From then on
/// the Thread pays for itself, and goes to the front of its queue if it is Ready.
///
/// If it waits for the answer of another server, it is the client from now on: for that
/// one, and for all further down that had the same client. Those have the places 2 to 8,
/// so there are at most 7. A server in place 1 has the Thread above it as its client
/// already, and everything below it stays as it is.
pub(crate) fn end(mem: &mut Window, threads: &mut Scheduler, thread: PhysAddr) {
    let request = load_raw_request(mem, thread);
    let Some(reply) = decode_address(request.reply, SizeBits::SMALL_OBJECT) else {
        return;
    };
    store_request(mem, thread, RawRequest::NONE);
    store_server(mem, reply, None);
    let client = own_share(mem, threads.shares(), thread);
    let mut above = thread;
    let mut place: u64 = 1;
    while place < MOST_SERVERS {
        let Some(server) = server_of(mem, above) else {
            break;
        };
        if load_raw_request(mem, server).place <= 1 {
            break;
        }
        mem.write_word(server.plus(CLIENT), client);
        mem.write_word(server.plus(PLACE), place);
        threads.change_payer(mem, server);
        above = server;
        place = place.saturating_add(1);
    }
    threads.change_payer(mem, thread);
}

/// Returns the server whose answer a Thread awaits, if that works on the request.
fn server_of(mem: &Window, caller: PhysAddr) -> Option<PhysAddr> {
    match load_state(mem, caller) {
        State::AwaitingAnswer | State::AwaitingFaultAnswer => {
            load_server(mem, message::load_wait(mem, caller).reply?)
        }
        _ => None,
    }
}

/// Ends the request of the server whose answer a Thread awaits, if there is one. The
/// Thread is about to stop waiting.
pub(crate) fn end_of(mem: &mut Window, threads: &mut Scheduler, caller: PhysAddr) {
    if let Some(server) = server_of(mem, caller) {
        end(mem, threads, server);
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::vec::Vec;

    use super::*;
    use crate::cap::ObjectType;
    use crate::machine::REGISTERS;
    use crate::ops::Progress;
    use crate::share::Amount;
    use crate::testing::{MACHINE, Program, SHARES, steps, with_program};
    use crate::thread::Priority;

    /// One thousandth of a second, in ticks of the clock in these tests.
    const MS: u64 = MACHINE.ticks_per_second / 1000;
    /// Where the slots of Endpoints and Replies begin. The Thread in slot 10 receives at
    /// the first Endpoint with the first Reply, and so on.
    const ENDPOINT: u64 = 25;
    const REPLY: u64 = 40;

    /// Prepares `count` Threads from slot 10 on, with an Endpoint and a Reply for each. The
    /// first program is Stopped.
    fn with_threads(count: u64, test: impl FnOnce(Program)) {
        with_program(|mut program| {
            program.add_shares();
            program.core.stop(program.slot(2)).unwrap();
            program.retype(ObjectType::Endpoint, count, ENDPOINT);
            program.retype(ObjectType::Reply, count, REPLY);
            for index in 10..10 + count {
                program.make_thread(index, 20);
            }
            test(program);
        });
    }

    fn set_share(program: &mut Program, number: u64, thousandths: u64) {
        let shares = program.slot(SHARES);
        let amount = Amount::new(thousandths).unwrap();
        let run = program
            .core
            .set_share(shares, number, amount, &mut steps(100));
        assert_eq!(run, Ok(Progress::Done));
    }

    fn use_share(program: &mut Program, index: u64, number: u64) {
        let (thread, shares) = (program.slot(index), program.slot(SHARES));
        program.core.use_share(thread, shares, number).unwrap();
    }

    /// Checks that the Thread in slot `index` runs, and clears its registers.
    fn runs(program: &mut Program, index: u64) {
        assert_eq!(program.core.schedule(), Some(program.object(index)));
        program.core.save_registers(&[0; REGISTERS]);
        program.check_rules();
    }

    /// Starts a Thread, which receives at its own Endpoint.
    fn serve(program: &mut Program, index: u64) {
        program.core.start(program.slot(index)).unwrap();
        runs(program, index);
        receive(program, index);
        assert_eq!(program.core.schedule(), None);
    }

    /// The running Thread, which is the one in slot `index`, answers and receives.
    fn receive(program: &mut Program, index: u64) {
        let endpoint = program.slot(ENDPOINT + index - 10);
        let reply = program.slot(REPLY + index - 10);
        let core = &mut program.core;
        core.reply_recv(endpoint, reply, None, None).unwrap();
    }

    /// The running Thread calls the one in slot `index`.
    fn call(program: &mut Program, index: u64) {
        let endpoint = program.slot(ENDPOINT + index - 10);
        program.core.call(endpoint, None).unwrap();
    }

    /// Returns which share pays for a Thread, and whether that is the one of a client.
    fn pays(program: &Program, index: u64) -> Option<(u64, bool)> {
        let shares = program.core.threads().shares();
        let payer = payer(program.core.mem(), shares, program.object(index));
        payer.map(|(share, is_client)| (share.get(), is_client))
    }

    fn left(program: &Program, number: u64) -> u64 {
        let shares = program.core.threads().shares();
        shares.left(Number::new(number).unwrap())
    }

    /// The second part of the example in the specification, from 50 ms on.
    #[test]
    fn a_client_pays_for_the_terminal() {
        with_threads(2, |mut program| {
            let [program_slot, terminal] = [10, 11];
            for (index, number) in [(program_slot, 1), (terminal, 3)] {
                set_share(&mut program, number, 200);
                use_share(&mut program, index, number);
            }
            let slot = program.slot(terminal);
            let priority = Priority::new(50).unwrap();
            program.core.set_priority(slot, priority).unwrap();
            serve(&mut program, terminal);
            program.core.start(program.slot(program_slot)).unwrap();
            runs(&mut program, program_slot);
            program.core.advance(50 * MS);
            assert_eq!(left(&program, 1), 0);
            runs(&mut program, program_slot);

            call(&mut program, terminal);
            runs(&mut program, terminal);
            assert_eq!(pays(&program, terminal), Some((3, false)));
            program.core.advance(52 * MS);
            assert_eq!(left(&program, 3), 18 * MS);
            receive(&mut program, terminal);
            runs(&mut program, program_slot);
            program.core.advance(100 * MS);
            runs(&mut program, program_slot);
            assert_eq!([1, 3].map(|number| left(&program, number)), [20 * MS; 2]);

            call(&mut program, terminal);
            runs(&mut program, terminal);
            assert_eq!(pays(&program, terminal), Some((1, true)));
            assert_eq!(program.core.deadline(), Some(108 * MS), "its turn ends");
            program.core.advance(102 * MS);
            assert_eq!(
                [1, 3].map(|number| left(&program, number)),
                [18 * MS, 20 * MS]
            );
            receive(&mut program, terminal);
            runs(&mut program, program_slot);
        });
    }

    /// Lets the Threads from slot 10 on call each other in a chain, each with the share of
    /// its own number, from 0 on. The last one runs.
    fn build_chain(program: &mut Program, count: u64) {
        for number in 0..count {
            set_share(program, number, 100);
            use_share(program, 10 + number, number);
        }
        for index in (11..10 + count).rev() {
            serve(program, index);
        }
        program.core.start(program.slot(10)).unwrap();
        for index in 10..9 + count {
            runs(program, index);
            call(program, index + 1);
        }
        runs(program, 9 + count);
    }

    /// Returns the client's share of each server in a chain, and its place.
    fn chain(program: &Program, count: u64) -> Vec<(u64, u64)> {
        let servers = 11..10 + count;
        let load = |index| load_raw_request(program.core.mem(), program.object(index));
        servers
            .map(load)
            .map(|request| (request.client % 64, request.place))
            .collect()
    }

    /// "A client has at most 8 servers in a chain. For a ninth one, the eighth one is the
    /// client."
    #[test]
    fn the_eighth_server_is_the_client_of_the_ninth() {
        with_threads(11, |mut program| {
            build_chain(&mut program, 11);
            let mut expected: Vec<_> = (1..=8).map(|place| (0, place)).collect();
            expected.extend([(8, 1), (8, 2)]);
            assert_eq!(chain(&program, 11), expected);
            assert_eq!(pays(&program, 20), Some((8, true)));

            // The first one stops waiting. The walk stops before the ninth server, whose
            // client was the eighth one before.
            program.core.stop(program.slot(10)).unwrap();
            let mut expected: Vec<_> = (0..8).map(|place| (1, place)).collect();
            expected[0] = (0, 0);
            expected.extend([(8, 1), (8, 2)]);
            assert_eq!(chain(&program, 11), expected);
            assert_eq!(pays(&program, 20), Some((8, true)));
            program.check_rules();
        });
    }

    /// "If the server itself waits for the answer of another one then, it is the client from
    /// now on." In every place of the chain, and also if it uses no share.
    #[test]
    fn who_waits_below_a_request_that_ends_is_the_client() {
        for stopped in 0..5 {
            for has_share in [true, false] {
                with_threads(6, |mut program| {
                    build_chain(&mut program, 6);
                    let heir = stopped + 1;
                    if !has_share {
                        // All that use the share lose it.
                        let (shares, amount) = (program.slot(SHARES), Amount::new(0).unwrap());
                        let core = &mut program.core;
                        let run = core.set_share(shares, heir, amount, &mut steps(100));
                        assert_eq!(run, Ok(Progress::Done));
                    }
                    program.core.stop(program.slot(10 + stopped)).unwrap();
                    program.check_rules();
                    for server in heir + 1..6 {
                        let mem = program.core.mem();
                        let request = load_raw_request(mem, program.object(10 + server));
                        assert_eq!(request.place, server - heir);
                        let own = load_own_share(mem, program.object(10 + heir)).raw();
                        let expected = if has_share { own } else { 0 };
                        assert_eq!(request.client, expected, "{server} below {heir}");
                    }
                    let expected = match heir {
                        5 if has_share => (5, false),
                        5 => return assert_eq!(pays(&program, 15), None),
                        _ if has_share => (heir, true),
                        _ => (5, false),
                    };
                    assert_eq!(pays(&program, 15), Some(expected));
                });
            }
        }
    }

    /// A server that causes a fault, and is Stopped by the answer or by the death of the
    /// Reply, works on no request any more.
    #[test]
    fn a_fault_that_stops_a_server_ends_its_request() {
        for dies in [true, false] {
            with_threads(3, |mut program| {
                let handler = program.slot(ENDPOINT + 2);
                program.core.attach(program.slot(11), 3, handler).unwrap();
                serve(&mut program, 12);
                serve(&mut program, 11);
                program.core.start(program.slot(10)).unwrap();
                runs(&mut program, 10);
                call(&mut program, 11);
                runs(&mut program, 11);
                assert!(program.core.fault([14, 0, 0, 0]));
                runs(&mut program, 12);
                if dies {
                    program.core.delete(program.slot(REPLY + 2));
                } else {
                    let mut registers = [0; REGISTERS];
                    registers[MACHINE.registers.label] = 1;
                    program.core.save_registers(&registers);
                    receive(&mut program, 12);
                }
                let server = program.object(11);
                assert_eq!(load_state(program.core.mem(), server), State::Stopped);
                let request = load_raw_request(program.core.mem(), server);
                assert_eq!(request, RawRequest::NONE);
                program.check_rules();
            });
        }
    }

    /// "It is also decided again whenever the kernel is entered and finds that a running
    /// server pays for itself, but has no share or one with nothing left."
    #[test]
    fn a_client_pays_again_in_the_next_period() {
        // The server's own share: none, one with the amount 0, and one with 5 ms.
        for own in [None, Some(0), Some(50)] {
            with_threads(2, |mut program| {
                set_share(&mut program, 1, 10);
                use_share(&mut program, 10, 1);
                serve(&mut program, 11);
                if let Some(amount) = own {
                    set_share(&mut program, 2, amount);
                    use_share(&mut program, 11, 2);
                }
                program.core.start(program.slot(10)).unwrap();
                runs(&mut program, 10);
                call(&mut program, 11);
                runs(&mut program, 11);
                let itself = own.map(|_| (2, false));
                let client = Some((1, true));
                // Its own 5 ms come first, if it has some.
                let [first, second] = match own {
                    Some(50) => [itself, client],
                    _ => [client, itself],
                };
                for (now, payer) in [
                    (MS - 1, client),
                    (MS, itself),
                    (4 * MS, itself),
                    (99 * MS, itself),
                    // This time is from before the period.
                    (100 * MS, itself),
                    (101 * MS, first),
                    (105 * MS, second),
                    (106 * MS, itself),
                ] {
                    program.core.advance(now);
                    runs(&mut program, 11);
                    assert_eq!(pays(&program, 11), payer, "{own:?} at {now}");
                }
            });
        }
    }

    /// Lets six servers with priorities from 20 to 22 be Ready. So many shares of clients pay
    /// for them, from share 1 on. Another Thread with share 1 runs, and has a higher priority.
    fn with_ready_servers(shares: u64, test: impl FnOnce(Program)) {
        with_threads(13, |mut program| {
            for number in 1..=shares {
                set_share(&mut program, number, 100);
            }
            for index in 10..16 {
                serve(&mut program, index);
            }
            for index in (10..23).rev() {
                let priority = match index {
                    10..16 => 20 + index % 3,
                    16..22 => 30,
                    _ => 25,
                };
                let thread = program.slot(index);
                let priority = Priority::new(priority).unwrap();
                program.core.set_priority(thread, priority).unwrap();
            }
            for index in 16..23 {
                use_share(&mut program, index, 1 + index % shares);
                program.core.start(program.slot(index)).unwrap();
            }
            for server in 10..16 {
                runs(&mut program, server + 6);
                call(&mut program, server);
            }
            runs(&mut program, 22);
            test(program);
        });
    }

    /// Returns the slots of the Ready servers in the order in which they are in the queues,
    /// from the highest priority down, and how many of them the client does not pay for.
    fn servers(program: &Program) -> (Vec<u64>, usize) {
        let queues = program.core.threads().queues();
        let priorities = [22, 21, 20].map(|raw| Priority::new(raw).unwrap());
        let order = priorities.map(|priority| queues.order(program.core.mem(), priority));
        let slot = |thread| (10..16).find(|index| program.object(*index) == thread);
        let slots: Vec<u64> = order
            .into_iter()
            .flatten()
            .map(|at| slot(at).unwrap())
            .collect();
        let moved = slots
            .iter()
            .filter(|index| pays(program, **index).is_none());
        let count = moved.count();
        (slots, count)
    }

    /// "The kernel moves 64 of them each time it is entered, or all if there are fewer. It
    /// begins with the highest priority, and there with the last one in the queue. Until it
    /// has moved all, it looks again after at most 50 microseconds."
    #[test]
    fn servers_move_when_the_share_of_their_client_is_used_up() {
        with_ready_servers(1, |mut program| {
            let (order, moved) = servers(&program);
            assert_eq!((order.len(), moved), (6, 0));
            program.core.advance(10 * MS);
            assert_eq!(servers(&program), (order, 6));
            program.check_rules();
        });
        for most in 1..7 {
            with_ready_servers(1, |mut program| {
                let (order, _) = servers(&program);
                let share = Number::new(1).unwrap();
                program
                    .core
                    .threads_mut()
                    .shares_mut()
                    .charge(share, 10 * MS);
                let mut moved = 0;
                while moved < 6 {
                    let (mem, watched) = program.core.parts();
                    watched.threads.move_servers(mem, most);
                    moved = (moved + most).min(6);
                    let (now, paying) = servers(&program);
                    assert_eq!(paying, moved as usize);
                    assert!(moved < 6 || now == order, "{now:?}");
                    program.check_rules();
                    let highest = order.iter().take_while(|index| **index % 3 == 2);
                    let highest = highest.filter(|index| pays(&program, **index).is_none());
                    assert_eq!(
                        highest.count() as u64,
                        moved.min(2),
                        "the priority comes first"
                    );
                    let soon = MACHINE.ticks_per_second / 20_000;
                    let deadline = program.core.deadline().unwrap();
                    assert_eq!(deadline <= soon, moved < 6, "{deadline}");
                }
            });
        }
    }

    /// The servers of two shares keep their order too, if both are used up.
    #[test]
    fn servers_of_two_shares_keep_their_order() {
        with_ready_servers(2, |mut program| {
            let (order, moved) = servers(&program);
            assert_eq!((order.len(), moved), (6, 0));
            for number in [1, 2] {
                let share = Number::new(number).unwrap();
                program
                    .core
                    .threads_mut()
                    .shares_mut()
                    .charge(share, 10 * MS);
            }
            for moved in 1..=6 {
                let (mem, watched) = program.core.parts();
                watched.threads.move_servers(mem, 1);
                assert_eq!(servers(&program).1, moved);
                program.check_rules();
            }
            assert_eq!(servers(&program).0, order);
        });
    }

    /// "A server keeps the Reply, and answers later: it pays for itself from its next `recv`
    /// on." A `recv` that fails changes nothing.
    #[test]
    fn a_server_that_receives_again_pays_for_itself() {
        with_threads(3, |mut program| {
            for (index, number) in [(10, 1), (11, 2)] {
                set_share(&mut program, number, 200);
                use_share(&mut program, index, number);
            }
            serve(&mut program, 11);
            program.core.start(program.slot(10)).unwrap();
            runs(&mut program, 10);
            call(&mut program, 11);
            runs(&mut program, 11);
            assert_eq!(pays(&program, 11), Some((1, true)));
            let [endpoint, reply, other] =
                [ENDPOINT + 1, REPLY + 1, REPLY + 2].map(|index| program.slot(index));
            assert!(program.core.recv(endpoint, Some(reply), None).is_err());
            assert_eq!(pays(&program, 11), Some((1, true)));

            program.core.recv(endpoint, Some(other), None).unwrap();
            let request = load_raw_request(program.core.mem(), program.object(11));
            assert_eq!(request, RawRequest::NONE);
            assert_eq!(pays(&program, 11), Some((2, false)));
            assert_eq!(program.core.schedule(), None);
            program.check_rules();
            // The client still waits, and the kept Reply still answers it.
            let state = load_state(program.core.mem(), program.object(10));
            assert_eq!(state, State::AwaitingAnswer);
        });
    }

    /// "Those that are still left when the next period begins stay with the client."
    #[test]
    fn servers_stay_with_a_client_that_has_time_again() {
        with_ready_servers(1, |mut program| {
            let share = Number::new(1).unwrap();
            program
                .core
                .threads_mut()
                .shares_mut()
                .charge(share, 10 * MS);
            let (mem, watched) = program.core.parts();
            watched.threads.move_servers(mem, 2);
            program
                .core
                .threads_mut()
                .shares_mut()
                .begin_period(100 * MS);
            let (_, moved) = servers(&program);
            assert_eq!(moved, 2);
            assert_eq!(program.core.threads().shares().to_move(), 0);
            program.check_rules();
        });
    }

    /// Rule 28: "The same goes for servers whose client's share is used up, until the kernel
    /// has moved them." Without the mark, it would never move them.
    #[test]
    fn a_missing_mark_for_servers_breaks_rule_28() {
        with_ready_servers(1, |mut program| {
            let share = Number::new(1).unwrap();
            let shares = program.core.threads_mut().shares_mut();
            shares.charge(share, 10 * MS);
            assert_eq!(program.broken_rule(), None);
            let marks = [0, 0, share.bit()];
            program.core.threads_mut().shares_mut().break_marks(marks);
            assert_eq!(program.broken_rule(), Some(28));
        });
    }

    /// The kernel can choose a server that it has not moved yet, if nobody is covered. That
    /// one pays for itself then.
    #[test]
    fn a_server_that_runs_before_it_has_moved_pays_for_itself() {
        with_ready_servers(1, |mut program| {
            use_share(&mut program, 14, 2);
            let share = Number::new(1).unwrap();
            program
                .core
                .threads_mut()
                .shares_mut()
                .charge(share, 10 * MS);
            program.core.stop(program.slot(22)).unwrap();
            let chosen = program.core.schedule().unwrap();
            program.check_rules();
            assert_eq!(chosen, program.object(14));
            assert_eq!(pays(&program, 14), Some((2, false)));
        });
    }

    /// "Ready Threads that lose the share go to the back of their queues […], unless a client
    /// pays for them", and "A Ready Thread goes to the back of its queue, unless a client
    /// pays for it".
    #[test]
    fn a_server_keeps_its_place_when_its_own_share_changes() {
        with_ready_servers(1, |mut program| {
            let (order, _) = servers(&program);
            for index in 10..16 {
                use_share(&mut program, index, 7);
            }
            set_share(&mut program, 7, 5);
            assert_eq!(servers(&program), (order.clone(), 0));
            // If the client's share is set, they pay for themselves and go to the front.
            set_share(&mut program, 1, 5);
            assert_eq!(servers(&program), (order, 6));
            program.check_rules();
        });
    }
}
