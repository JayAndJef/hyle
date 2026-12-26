//! System calls: from the numbers in a program's registers to an operation of
//! [`Core`], and from its result back to a number.
//!
//! `docs/spec/abi.md` fixes the numbers. `docs/spec/syscalls.md` fixes the order
//! in which errors are found: first those in the numbers, then those of finding
//! the slots, then those that the operation finds itself. So every function here
//! decodes and checks its numbers before it looks for a slot. The operation checks
//! some of them again, because it can also be called directly.
//!
//! The core never touches a device. So [`handle`] returns what the `kernel` crate
//! must still do for a call about one. The debug calls are only about hardware,
//! so the `kernel` crate handles them alone.

use abi::{Error, SlotName};

use crate::addr::ProgramAddr;
use crate::cap::{ObjectType, Rights};
use crate::device::{DeviceWork, PortSize, check_range_count};
use crate::machine::REGISTERS;
use crate::mem::limit;
use crate::ops::{Budget, Core, Count, Progress, check_attach_index};
use crate::share::Amount;
use crate::slot::SlotAddr;
use crate::thread::Priority;

/// The first number after those of all calls that the core handles.
const NUMBERS: u64 = abi::number::DISTRUST + 1;

/// What the kernel does after a call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub enum Outcome {
    /// Put this into `rax`: 0, or the number of an error.
    Return(u64),
    /// Let interrupts in, then make the same call again.
    Again,
    /// The Thread that made the call is not current any more. The call destroyed
    /// or stopped it, it let others run, or it waits. If it waits, whatever ends
    /// that stores the result.
    NotCurrent,
}

/// Handles the call whose registers are saved in the current Thread, and puts the
/// result there. Prepares the call to be repeated if it is not finished. Does
/// nothing without a current Thread.
///
/// Returns what the kernel must do for the call before it does anything else. The
/// caller is still current then.
///
/// Afterwards the Thread may not be current any more, so the kernel asks
/// [`Core::schedule`] who runs.
pub fn handle(core: &mut Core, budget: &mut Budget) -> Option<DeviceWork> {
    let registers = core.registers()?;
    let format = core.machine().registers;
    // A Thread that stops itself is not current any more after the call, but must
    // find a result when somebody starts it again. The same goes for one that waits:
    // storing a result afterwards could overwrite the one that ended the wait.
    core.save_register(format.number, 0);
    let (outcome, work) = carry_out(core, &registers, budget);
    match outcome {
        Outcome::Return(result) => core.save_register(format.number, result),
        Outcome::Again => {
            // The Thread makes the same call again by itself, after any waiting
            // interrupt.
            let number = register(&registers, format.number);
            let next = register(&registers, format.instruction);
            core.save_register(format.number, number);
            core.save_register(format.instruction, next.wrapping_sub(format.call_length));
        }
        Outcome::NotCurrent => {}
    }
    work
}

/// Returns the register at `position`. `Core::new` checked the positions, so
/// there always is one.
fn register(registers: &[u64; REGISTERS], position: usize) -> u64 {
    registers.get(position).copied().unwrap_or(0)
}

/// Carries out a call. Reads its number and arguments from the saved registers of
/// the current Thread, but does not store the result. [`handle`] does both.
///
/// If the Thread is not current any more afterwards, the outcome is
/// [`Outcome::NotCurrent`], whether the call finished, failed or has to run
/// again. The same goes for a call without a current Thread.
///
/// An unknown number gives `InvalidCall`, and so do the debug calls.
///
/// This leaves out what the kernel must do for a call about a device. Only
/// [`handle`] returns that.
pub fn call(core: &mut Core, budget: &mut Budget) -> Outcome {
    match core.registers() {
        Some(registers) => carry_out(core, &registers, budget).0,
        None => Outcome::NotCurrent,
    }
}

/// Carries out the call that these registers of the current Thread describe. The
/// core may hold another value already where the number was. Also returns what the
/// kernel must do for a device.
fn carry_out(
    core: &mut Core,
    registers: &[u64; REGISTERS],
    budget: &mut Budget,
) -> (Outcome, Option<DeviceWork>) {
    let format = core.machine().registers;
    let number = register(registers, format.number);
    if number >= NUMBERS {
        return (Outcome::Return(Error::InvalidCall.number()), None);
    }
    // The compiler can make tables of places in the code from the numbers.
    let number = limit(number, NUMBERS);
    let mut arguments = [0; 5];
    for (argument, position) in arguments.iter_mut().zip(format.arguments) {
        *argument = register(registers, position);
    }
    let names = Names {
        first: register(registers, format.arguments[0]),
        capability: register(registers, format.capability),
        reply: register(registers, format.reply),
        notification: register(registers, format.arrived),
    };
    let mut work = None;
    let result = match number {
        abi::number::RETYPE => retype(core, arguments, budget),
        abi::number::REVOKE => revoke(core, arguments, budget),
        abi::number::SET_SHARE => set_share(core, arguments, budget),
        abi::number::NARROW..=abi::number::SET_TIMER => {
            match device_call(core, number, arguments) {
                Ok(needed) => {
                    work = needed;
                    Ok(Progress::Done)
                }
                Err(error) => Err(error),
            }
        }
        _ => {
            let result = match number {
                abi::number::SEND..=abi::number::WAIT => message_call(core, number, names),
                _ => call_in_one_run(core, number, arguments),
            };
            match result {
                Ok(()) => Ok(Progress::Done),
                Err(error) => Err(error),
            }
        }
    };
    let outcome = if core.current().is_none() {
        Outcome::NotCurrent
    } else {
        match result {
            Ok(Progress::Done) => Outcome::Return(0),
            Ok(Progress::Unfinished) => Outcome::Again,
            Err(error) => Outcome::Return(error.number()),
        }
    };
    (outcome, work)
}

/// Carries out a call that always finishes at once.
fn call_in_one_run(core: &mut Core, number: u64, arguments: [u64; 5]) -> Result<(), Error> {
    match number {
        abi::number::COPY => copy(core, arguments),
        abi::number::MOVE => move_cap(core, arguments),
        abi::number::DELETE => delete(core, arguments),
        abi::number::MAP_PAGE => map_page(core, arguments),
        abi::number::MAP_TABLE => map_table(core, arguments),
        abi::number::UNMAP => unmap(core, arguments),
        abi::number::ATTACH => attach(core, arguments),
        abi::number::SET_REGISTERS => set_registers(core, arguments),
        abi::number::SET_PRIORITY => set_priority(core, arguments),
        abi::number::START => start(core, arguments),
        abi::number::STOP => stop(core, arguments),
        abi::number::USE_SHARE => use_share(core, arguments),
        abi::number::TIME_USED => time_used(core, arguments),
        abi::number::CONNECT_DEVICE => connect_device(core, arguments),
        abi::number::DISTRUST => distrust(core, arguments),
        abi::number::YIELD => {
            core.yield_now();
            Ok(())
        }
        _ => Err(Error::InvalidCall),
    }
}

/// The registers of a call for messages or signals that name slots. The operations
/// read the message itself from the saved registers.
#[derive(Clone, Copy)]
struct Names {
    /// The Endpoint, the Notification, or the Reply for `reply`.
    first: u64,
    /// The capability to send, or 0.
    capability: u64,
    /// The Reply for `recv` and `reply_recv`, or 0.
    reply: u64,
    /// The Notification for `recv` and `reply_recv`, or 0. After a call, the same
    /// register says what has arrived.
    notification: u64,
}

/// Carries out a call that passes a message or a signal. Looks up all slots first,
/// in the order in which the specification lists them.
///
/// `target` is not looked up here. If it cannot take a capability when one comes,
/// the message arrives without it.
fn message_call(core: &mut Core, number: u64, names: Names) -> Result<(), Error> {
    let first = core.find(SlotName::from_raw(names.first))?;
    match number {
        abi::number::SEND => {
            let capability = find_unless_0(core, names.capability)?;
            core.send(first, capability)
        }
        abi::number::CALL => {
            let capability = find_unless_0(core, names.capability)?;
            core.call(first, capability)
        }
        abi::number::RECV => {
            let reply = find_unless_0(core, names.reply)?;
            let notification = find_unless_0(core, names.notification)?;
            core.recv(first, reply, notification)
        }
        abi::number::REPLY => {
            let capability = find_unless_0(core, names.capability)?;
            core.reply(first, capability)
        }
        abi::number::REPLY_RECV => {
            // This call needs a Reply, so 0 is an error here.
            let reply = core.find(SlotName::from_raw(names.reply))?;
            let capability = find_unless_0(core, names.capability)?;
            let notification = find_unless_0(core, names.notification)?;
            core.reply_recv(first, reply, capability, notification)
        }
        abi::number::SIGNAL => core.signal(first),
        abi::number::WAIT => core.wait(first),
        _ => Err(Error::InvalidCall),
    }
}

/// Carries out a call about interrupts or ports, and returns what the kernel must
/// do for it.
fn device_call(
    core: &mut Core,
    number: u64,
    arguments: [u64; 5],
) -> Result<Option<DeviceWork>, Error> {
    match number {
        abi::number::NARROW => narrow(core, arguments).map(|()| None),
        abi::number::BIND => bind(core, arguments),
        abi::number::ACKNOWLEDGE => {
            let [interrupts, number, _, _, _] = arguments;
            let interrupts = core.find(SlotName::from_raw(interrupts))?;
            core.acknowledge(interrupts, number)
        }
        abi::number::MESSAGE_OF => message_of(core, arguments).map(|()| None),
        abi::number::PORT_IN => port_in(core, arguments).map(Some),
        abi::number::PORT_OUT => port_out(core, arguments).map(Some),
        abi::number::SET_TIMER => set_timer(core, arguments).map(|()| None),
        _ => Err(Error::InvalidCall),
    }
}

/// Finds a slot that a call can name, but does not need to. 0 means none.
fn find_unless_0(core: &Core, name: u64) -> Result<Option<SlotAddr>, Error> {
    if name == 0 {
        return Ok(None);
    }
    core.find(SlotName::from_raw(name)).map(Some)
}

/// `retype(source, type, size, count, target)`
fn retype(core: &mut Core, arguments: [u64; 5], budget: &mut Budget) -> Result<Progress, Error> {
    let [source, kind, size, count, target] = arguments;
    let kind = ObjectType::new(kind, size)?;
    core.check_size(kind)?;
    let count = Count::new(count)?;
    let source = core.find(SlotName::from_raw(source))?;
    let target = SlotName::from_raw(target);
    let target = core.slots(core.find_table(target)?, target.index(), count)?;
    core.retype(source, kind, target, budget)
}

/// `set_share(shares, number, amount)`
fn set_share(core: &mut Core, arguments: [u64; 5], budget: &mut Budget) -> Result<Progress, Error> {
    let [shares, number, amount, _, _] = arguments;
    let amount = Amount::new(amount)?;
    let shares = core.find(SlotName::from_raw(shares))?;
    core.set_share(shares, number, amount, budget)
}

/// `use_share(thread, shares, number)`
fn use_share(core: &mut Core, arguments: [u64; 5]) -> Result<(), Error> {
    let [thread, shares, number, _, _] = arguments;
    let thread = core.find(SlotName::from_raw(thread))?;
    let shares = core.find(SlotName::from_raw(shares))?;
    core.use_share(thread, shares, number)
}

/// `time_used(shares, number)`
fn time_used(core: &mut Core, arguments: [u64; 5]) -> Result<(), Error> {
    let [shares, number, _, _, _] = arguments;
    let shares = core.find(SlotName::from_raw(shares))?;
    let used = core.time_used(shares, number)?;
    let badge = core.machine().registers.badge;
    core.save_register(badge, used);
    Ok(())
}

/// `copy(source, target, rights, badge)`
fn copy(core: &mut Core, arguments: [u64; 5]) -> Result<(), Error> {
    let [source, target, rights, badge, _] = arguments;
    let source = core.find(SlotName::from_raw(source))?;
    let target = core.find(SlotName::from_raw(target))?;
    core.copy(source, target, Rights::from_bits(rights), badge)
}

/// `move(source, target)`
fn move_cap(core: &mut Core, arguments: [u64; 5]) -> Result<(), Error> {
    let [source, target, _, _, _] = arguments;
    let source = core.find(SlotName::from_raw(source))?;
    let target = core.find(SlotName::from_raw(target))?;
    core.move_cap(source, target)
}

/// `delete(slot)`
fn delete(core: &mut Core, arguments: [u64; 5]) -> Result<(), Error> {
    let [slot, _, _, _, _] = arguments;
    let slot = core.find(SlotName::from_raw(slot))?;
    core.delete(slot);
    Ok(())
}

/// `revoke(slot)`
fn revoke(core: &mut Core, arguments: [u64; 5], budget: &mut Budget) -> Result<Progress, Error> {
    let [slot, _, _, _, _] = arguments;
    let slot = core.find(SlotName::from_raw(slot))?;
    core.revoke(slot, budget)
}

/// `map_page(page, space, address, access)`
fn map_page(core: &mut Core, arguments: [u64; 5]) -> Result<(), Error> {
    let [page, space, address, access, _] = arguments;
    let address = ProgramAddr::new_page(address)?;
    let combine = access & abi::COMBINE != 0;
    let access = Rights::for_mapping(access & !abi::COMBINE)?;
    let page = core.find(SlotName::from_raw(page))?;
    let space = core.find(SlotName::from_raw(space))?;
    core.map_page(page, space, address, access, combine)
}

/// `map_table(table, space, address)`
fn map_table(core: &mut Core, arguments: [u64; 5]) -> Result<(), Error> {
    let [table, space, address, _, _] = arguments;
    let address = ProgramAddr::new(address)?;
    let table = core.find(SlotName::from_raw(table))?;
    let space = core.find(SlotName::from_raw(space))?;
    core.map_table(table, space, address)
}

/// `unmap(slot)`
fn unmap(core: &mut Core, arguments: [u64; 5]) -> Result<(), Error> {
    let [slot, _, _, _, _] = arguments;
    let slot = core.find(SlotName::from_raw(slot))?;
    core.unmap(slot)
}

/// `attach(thread, index, source)`
fn attach(core: &mut Core, arguments: [u64; 5]) -> Result<(), Error> {
    let [thread, index, source, _, _] = arguments;
    check_attach_index(index)?;
    let thread = core.find(SlotName::from_raw(thread))?;
    let source = core.find(SlotName::from_raw(source))?;
    core.attach(thread, index, source)
}

/// `set_registers(thread, entry, stack, argument)`
fn set_registers(core: &mut Core, arguments: [u64; 5]) -> Result<(), Error> {
    let [thread, entry, stack, argument, _] = arguments;
    let entry = ProgramAddr::new(entry)?;
    let thread = core.find(SlotName::from_raw(thread))?;
    core.set_registers(thread, entry, stack, argument)
}

/// `set_priority(thread, priority)`
fn set_priority(core: &mut Core, arguments: [u64; 5]) -> Result<(), Error> {
    let [thread, priority, _, _, _] = arguments;
    let priority = Priority::new(priority)?;
    // `None` is less than any priority, so without a caller this always fails.
    if Some(priority) > core.current_priority() {
        return Err(Error::InvalidPriority);
    }
    let thread = core.find(SlotName::from_raw(thread))?;
    core.set_priority(thread, priority)
}

/// `start(thread)`
fn start(core: &mut Core, arguments: [u64; 5]) -> Result<(), Error> {
    let [thread, _, _, _, _] = arguments;
    let thread = core.find(SlotName::from_raw(thread))?;
    core.start(thread)
}

/// `stop(thread)`
fn stop(core: &mut Core, arguments: [u64; 5]) -> Result<(), Error> {
    let [thread, _, _, _, _] = arguments;
    let thread = core.find(SlotName::from_raw(thread))?;
    core.stop(thread)
}

/// `distrust(thread)`
fn distrust(core: &mut Core, arguments: [u64; 5]) -> Result<(), Error> {
    let [thread, _, _, _, _] = arguments;
    let thread = core.find(SlotName::from_raw(thread))?;
    core.distrust(thread)
}

/// `narrow(source, target, first, count)`
fn narrow(core: &mut Core, arguments: [u64; 5]) -> Result<(), Error> {
    let [source, target, first, count, _] = arguments;
    check_range_count(count)?;
    let source = core.find(SlotName::from_raw(source))?;
    let target = core.find(SlotName::from_raw(target))?;
    core.narrow(source, target, first, count)
}

/// `bind(interrupts, number, notification)`
fn bind(core: &mut Core, arguments: [u64; 5]) -> Result<Option<DeviceWork>, Error> {
    let [interrupts, number, notification, _, _] = arguments;
    let interrupts = core.find(SlotName::from_raw(interrupts))?;
    let notification = find_unless_0(core, notification)?;
    core.bind(interrupts, number, notification)
}

/// `message_of(interrupts, number, devices, place)`. Stores the two numbers that it returns
/// where a message has its badge and its label.
fn message_of(core: &mut Core, arguments: [u64; 5]) -> Result<(), Error> {
    let [interrupts, number, devices, place, _] = arguments;
    let interrupts = core.find(SlotName::from_raw(interrupts))?;
    let devices = core.find(SlotName::from_raw(devices))?;
    let (address, value) = core.message_of(interrupts, number, devices, place)?;
    let format = core.machine().registers;
    core.save_register(format.badge, address);
    core.save_register(format.label, value);
    Ok(())
}

/// `connect_device(devices, place, space)`
fn connect_device(core: &mut Core, arguments: [u64; 5]) -> Result<(), Error> {
    let [devices, place, space, _, _] = arguments;
    let devices = core.find(SlotName::from_raw(devices))?;
    let space = find_unless_0(core, space)?;
    core.connect_device(devices, place, space)
}

/// `port_in(ports, port, size)`
fn port_in(core: &Core, arguments: [u64; 5]) -> Result<DeviceWork, Error> {
    let [ports, port, size, _, _] = arguments;
    let size = PortSize::new(size)?;
    let ports = core.find(SlotName::from_raw(ports))?;
    core.port_in(ports, port, size)
}

/// `port_out(ports, port, size, value)`
fn port_out(core: &Core, arguments: [u64; 5]) -> Result<DeviceWork, Error> {
    let [ports, port, size, value, _] = arguments;
    let size = PortSize::new(size)?;
    let ports = core.find(SlotName::from_raw(ports))?;
    core.port_out(ports, port, size, value)
}

/// `set_timer(interrupts, number, nanoseconds)`
fn set_timer(core: &mut Core, arguments: [u64; 5]) -> Result<(), Error> {
    let [interrupts, number, nanoseconds, _, _] = arguments;
    let interrupts = core.find(SlotName::from_raw(interrupts))?;
    let now = core.set_timer(interrupts, number, nanoseconds)?;
    let badge = core.machine().registers.badge;
    core.save_register(badge, now);
    Ok(())
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::vec::Vec;

    use super::*;
    use crate::addr::PhysAddr;
    use crate::cap::{Cap, ThreadSize};
    use crate::invariants::check_running;
    use crate::machine::PROGRAM_END;
    use crate::ops::Protect;
    use crate::testing::{Charge, MACHINE, Numbers, Program, SHARES, steps, with_program};
    use crate::thread::State;
    use abi::number;

    /// Where the instruction after the `syscall` is.
    const NEXT: u64 = 0x1234;

    /// Puts a call into the registers of the current Thread, and handles it.
    fn handle_call(program: &mut Program, number: u64, arguments: [u64; 5], budget: u32) {
        let format = MACHINE.registers;
        let mut registers = [0x77; REGISTERS];
        registers[format.instruction] = NEXT;
        registers[format.number] = number;
        for (position, argument) in format.arguments.into_iter().zip(arguments) {
            registers[position] = argument;
        }
        program.core.save_registers(&registers);
        handle(&mut program.core, &mut steps(budget));
    }

    /// Returns the result and the address of the next instruction.
    fn result(program: &Program) -> (u64, u64) {
        let registers = program.core.registers().unwrap();
        let format = MACHINE.registers;
        (registers[format.number], registers[format.instruction])
    }

    /// Makes a call that finishes at once.
    fn make(program: &mut Program, number: u64, arguments: &[u64]) -> Result<(), Error> {
        let format = MACHINE.registers;
        let mut registers = program.core.registers().unwrap();
        registers[format.number] = number;
        for (position, argument) in format.arguments.into_iter().zip(arguments) {
            registers[position] = *argument;
        }
        program.core.save_registers(&registers);
        match call(&mut program.core, &mut steps(100)) {
            Outcome::Return(0) => Ok(()),
            Outcome::Return(error) => Err(Error::from_number(error).unwrap()),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_result_replaces_the_number_and_nothing_else() {
        with_program(|mut program| {
            handle_call(&mut program, number::COPY, [1, 10, 7, 0, 5], 1);
            assert_eq!(result(&program), (0, NEXT));
            let mut expected = [0x77; REGISTERS];
            expected[MACHINE.registers.instruction] = NEXT;
            expected[MACHINE.registers.number] = Error::SlotInUse.number();
            for (position, argument) in MACHINE
                .registers
                .arguments
                .into_iter()
                .zip([1, 10, 7, 0, 5])
            {
                expected[position] = argument;
            }
            handle_call(&mut program, number::COPY, [1, 10, 7, 0, 5], 1);
            assert_eq!(program.core.registers(), Some(expected));
            handle_call(&mut program, 999, [0; 5], 1);
            assert_eq!(result(&program), (Error::InvalidCall.number(), NEXT));
        });
    }

    #[test]
    fn an_unfinished_call_is_made_again() {
        with_program(|mut program| {
            let arguments = [4, abi::object::PAGE, 0, 2, 10];
            handle_call(&mut program, number::RETYPE, arguments, 1);
            let mut runs = 1;
            while result(&program).0 == number::RETYPE {
                assert_eq!(result(&program).1, NEXT - MACHINE.registers.call_length);
                assert_eq!(program.core.cap(program.slot(10)), Cap::Empty);
                handle_call(&mut program, number::RETYPE, arguments, 1);
                runs += 1;
            }
            assert_eq!(result(&program), (0, NEXT));
            // One run for each 4 KiB of the Untyped, and one to make the Pages.
            assert_eq!(runs, 65);
            assert!(matches!(
                program.core.cap(program.slot(11)),
                Cap::Page { .. }
            ));
        });
    }

    #[test]
    fn a_thread_that_stops_itself_finds_a_result_later() {
        with_program(|mut program| {
            for number in [number::STOP, number::YIELD] {
                handle_call(&mut program, number, [2, 0, 0, 0, 0], 1);
                assert_eq!(program.core.current(), None);
                program.core.start(program.slot(2)).unwrap();
                assert!(program.core.schedule().is_some());
                assert_eq!(result(&program), (0, NEXT));
            }
        });
    }

    #[test]
    fn a_thread_that_destroys_itself_gets_no_result() {
        with_program(|mut program| {
            handle_call(&mut program, number::DELETE, [2, 0, 0, 0, 0], 1);
            assert_eq!(
                (program.core.current(), program.core.schedule()),
                (None, None)
            );
            program.check_rules();
            handle(&mut program.core, &mut steps(1));
            let outcome = call(&mut program.core, &mut steps(1));
            assert_eq!(outcome, Outcome::NotCurrent);
        });
    }

    #[test]
    fn nobody_gives_away_more_than_their_own_priority() {
        with_program(|mut program| {
            program.make_thread(10, 0);
            let set = number::SET_PRIORITY;
            assert_eq!(make(&mut program, set, &[10, 40]), Ok(()));
            // The number is checked before the slot.
            for (slot, priority) in [(10, 41), (50, 41), (50, 64), (50, u64::MAX)] {
                let result = make(&mut program, set, &[slot, priority]);
                assert_eq!(result, Err(Error::InvalidPriority));
            }
            assert_eq!(make(&mut program, set, &[50, 40]), Err(Error::EmptySlot));
            assert_eq!(make(&mut program, set, &[1, 40]), Err(Error::WrongKind));
            assert_eq!(make(&mut program, set, &[2, 39]), Ok(()));
            assert_eq!(
                make(&mut program, set, &[2, 40]),
                Err(Error::InvalidPriority)
            );
        });
    }

    #[test]
    fn numbers_are_checked_before_slots_and_slots_in_order() {
        with_program(|mut program| {
            program.retype(ObjectType::Page, 1, 10);
            // Slot 99 does not exist, slot 50 is empty, slot 10 holds a Page.
            let past = PROGRAM_END;
            for (number, arguments, error) in [
                (number::MAP_PAGE, [99, 99, past, 0], Error::InvalidAddress),
                (number::MAP_PAGE, [99, 99, 0x5001, 0], Error::InvalidAddress),
                (number::MAP_PAGE, [99, 99, 0x5000, 0], Error::InvalidAccess),
                (number::MAP_PAGE, [99, 99, 0x5000, 6], Error::InvalidAccess),
                (number::MAP_PAGE, [99, 99, 0x5000, 8], Error::InvalidAccess),
                (number::MAP_PAGE, [99, 99, 0x5000, 17], Error::InvalidAccess),
                (number::MAP_PAGE, [50, 99, 0x5000, 9], Error::InvalidSlot),
                (number::MAP_PAGE, [50, 99, 0x5000, 1], Error::InvalidSlot),
                (
                    number::MAP_PAGE,
                    [50, 50 << 32, 0x5000, 1],
                    Error::EmptySlot,
                ),
                (number::MAP_PAGE, [3, 50, 0x5000, 1], Error::WrongKind),
                (number::MAP_TABLE, [99, 99, past, 0], Error::InvalidAddress),
                (number::MAP_TABLE, [50, 99, past - 1, 0], Error::InvalidSlot),
                (number::MAP_TABLE, [10, 50, 0x5001, 0], Error::WrongKind),
                (number::UNMAP, [99, 0, 0, 0], Error::InvalidSlot),
                (number::UNMAP, [50, 0, 0, 0], Error::EmptySlot),
                (number::UNMAP, [1, 0, 0, 0], Error::WrongKind),
                (number::ATTACH, [99, 0, 99, 0], Error::InvalidSlot),
                (number::ATTACH, [50 << 32, 4, 99, 0], Error::InvalidSlot),
                (number::ATTACH, [50 << 32, 1, 99, 0], Error::EmptySlot),
                (number::ATTACH, [50, 1, 99, 0], Error::InvalidSlot),
                (number::ATTACH, [10, 1, 50, 0], Error::WrongKind),
                (
                    number::SET_REGISTERS,
                    [99, past, 0, 0],
                    Error::InvalidAddress,
                ),
                (number::SET_REGISTERS, [99, 0, 0, 0], Error::InvalidSlot),
                (number::SET_REGISTERS, [10, 0, 0, 0], Error::WrongKind),
                (number::SET_REGISTERS, [2, 0, 0, 0], Error::NotStopped),
                (number::START, [50, 0, 0, 0], Error::EmptySlot),
                (number::START, [10, 0, 0, 0], Error::WrongKind),
                (number::DISTRUST, [99, 0, 0, 0], Error::InvalidSlot),
                (number::DISTRUST, [50, 0, 0, 0], Error::EmptySlot),
                (number::DISTRUST, [10, 0, 0, 0], Error::WrongKind),
                (number::DISTRUST, [2, 0, 0, 0], Error::NotStopped),
                (number::STOP, [50, 0, 0, 0], Error::EmptySlot),
                (number::STOP, [10, 0, 0, 0], Error::WrongKind),
            ] {
                let result = make(&mut program, number, &arguments);
                assert_eq!(result, Err(error), "call {number} with {arguments:x?}");
            }
            program.check_rules();
        });
    }

    #[test]
    fn a_program_can_build_and_start_another_thread() {
        with_program(|mut program| {
            program.retype(ObjectType::Thread(ThreadSize::Small), 1, 10);
            program.retype(ObjectType::Page, 1, 11);
            let thread = program.object(10);
            for (number, arguments) in [
                (number::MAP_PAGE, [11, 3, 0x7000, 5]),
                (number::ATTACH, [10, 1, 1, 0]),
                (number::ATTACH, [10, 2, 3, 0]),
                (number::SET_REGISTERS, [10, 0x7000, 0x9000, 3]),
                (number::SET_PRIORITY, [10, 40, 0, 0]),
                (number::START, [10, 0, 0, 0]),
            ] {
                assert_eq!(make(&mut program, number, &arguments), Ok(()));
                program.check_rules();
            }
            handle_call(&mut program, number::YIELD, [0; 5], 1);
            assert_eq!(program.core.schedule(), Some(thread));
            assert_eq!(result(&program), (0, 0x7000));
            // It has the same table, and can stop the first Thread.
            assert_eq!(make(&mut program, number::STOP, &[2]), Ok(()));
            assert_eq!(make(&mut program, number::UNMAP, &[11]), Ok(()));
            assert!(program.core.take_flush());
        });
    }

    impl Numbers {
        /// Returns a slot from 2 to 19. Prefers one with a capability that `fits`.
        fn slot(&mut self, program: &Program, fits: fn(Cap) -> bool) -> u64 {
            let mut slot = 2 + self.below(18);
            for _ in 0..self.below(18) {
                if fits(program.core.cap(program.slot(slot))) {
                    break;
                }
                slot = 2 + (slot - 1) % 18;
            }
            slot
        }

        /// Returns a call whose arguments often fit.
        fn call(&mut self, program: &Program) -> (u64, [u64; 5]) {
            // Slots 1 to 3 are the program's own, and slot 4 is the Untyped. Few
            // calls would succeed without them, so they stay where they are.
            let [a, b] = [0; 2].map(|_| 5 + self.below(15));
            let full = 5 + (self.slot(program, |cap| cap != Cap::Empty) - 2) % 15;
            let empty = self.slot(program, |cap| cap == Cap::Empty);
            let mapped = self.slot(program, |cap| cap.mapped().is_some());
            let page = self.slot(program, |cap| matches!(cap, Cap::Page { mapped: None, .. }));
            let table = self.slot(program, |cap| {
                matches!(cap, Cap::PageTable { mapped: None, .. })
            });
            let thread = self.slot(program, |cap| matches!(cap, Cap::Thread { .. }));
            let address = self.one_of(&ADDRESSES);
            let share = self.below(4);
            let number = self.one_of(&CHOSEN);
            let arguments = match number {
                number::RETYPE => {
                    let kind = self.one_of(&[1, 2, 2, 3, 6, 6, 6, 6, 7, 7, 7, 8]);
                    let size = if kind == 1 { 8 } else { 0 };
                    [4, kind, size, 1 + self.below(4), a]
                }
                number::COPY => [full, empty, 7, 0, 0],
                number::MOVE => [full, empty, 0, 0, 0],
                // Revoking the Untyped ends most of what there is.
                number::REVOKE if self.below(4) != 0 => [5 + self.below(15), 0, 0, 0, 0],
                number::REVOKE => [4, 0, 0, 0, 0],
                number::DELETE => [full, 0, 0, 0, 0],
                number::STOP | number::DISTRUST => [thread, 0, 0, 0, 0],
                number::MAP_PAGE => [page, 3, address, self.one_of(&[1, 3, 5, 7]), 0],
                number::MAP_TABLE => [table, 3, address, 0, 0],
                number::ATTACH => {
                    let index = 1 + self.below(2);
                    [thread, index, self.one_of(&[1, 1, 3, 3, b]), 0, 0]
                }
                number::SET_PRIORITY => [thread, self.below(41), 0, 0, 0],
                number::START | number::SET_REGISTERS => [thread, 0x1000, 0, 0, 0],
                number::SET_SHARE => [SHARES, share, self.one_of(&[0, 5, 50, 1000]), 0, 0],
                number::USE_SHARE => [thread, SHARES, share, 0, 0],
                number::TIME_USED => [SHARES, share, 0, 0, 0],
                // `unmap`, and `yield`, which has no arguments.
                _ => [mapped, 0, 0, 0, 0],
            };
            (number, arguments)
        }
    }

    /// The calls that a random sequence makes.
    const CHOSEN: [u64; 18] = [
        1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 29, 30, 31, 33,
    ];

    /// Two addresses in tables of boot, and three that need more tables.
    const ADDRESSES: [u64; 5] = [0x3000, 0x4000, 1 << 21, 1 << 40, (1 << 40) + 0x1000];

    /// Returns the entry that maps each of [`ADDRESSES`] for the first program, or
    /// 0, without looking at any back link.
    fn mappings(program: &Program, top: u64) -> [u64; 5] {
        ADDRESSES.map(|address| {
            let mut table = top;
            let mut value = 0;
            for shift in [39, 30, 21, 12] {
                let entry = PhysAddr::new(table + (address >> shift & 511) * 8);
                value = program.core.mem().read_entry(entry);
                if value == 0 {
                    break;
                }
                table = crate::machine::target(value).raw();
            }
            value
        })
    }

    /// Starts the first Thread again, whatever it lost. Fails if slot 2 does not
    /// hold a Thread any more.
    fn restart(program: &mut Program) -> bool {
        let [table, thread, space] = [1, 2, 3].map(|index| program.slot(index));
        let priority = Priority::new(40).unwrap();
        program.core.attach(thread, 1, table).is_ok()
            && program.core.attach(thread, 2, space).is_ok()
            && program.core.boot_start(thread, priority).is_ok()
            && program.core.schedule().is_some()
    }

    /// Who is untrusted, and who ran last, without a look at what the core says.
    #[derive(Default)]
    struct Marks {
        /// The Threads with a mark.
        marked: Vec<PhysAddr>,
        /// The one that ran last, if it still exists.
        last: Option<PhysAddr>,
    }

    impl Marks {
        /// Returns the Thread that this call would mark, if it succeeds.
        fn candidate(&self, program: &Program, call: (u64, [u64; 5])) -> Option<PhysAddr> {
            let (number, [slot, ..]) = call;
            let slot = program.core.slot(program.table, slot).ok()?;
            let thread = program.core.thread(slot).ok()?;
            let mem = program.core.mem();
            let is_stopped = crate::thread::load_state(mem, thread) == State::Stopped;
            let is_caller_marked = self.marked.contains(&program.core.current()?);
            let is_marked = match number {
                number::DISTRUST => is_stopped,
                number::START => is_caller_marked && is_stopped,
                number::ATTACH => is_caller_marked,
                _ => false,
            };
            is_marked.then_some(thread)
        }

        /// Forgets the Threads that exist no more.
        fn forget_dead(&mut self, program: &Program) {
            let live: Vec<PhysAddr> = (1..64)
                .filter_map(|slot| program.core.thread(program.slot(slot)).ok())
                .collect();
            self.marked.retain(|thread| live.contains(thread));
            self.last = self.last.filter(|thread| live.contains(thread));
        }

        /// Checks who has a mark.
        fn check(&self, program: &Program) {
            for slot in 1..64 {
                if let Ok(thread) = program.core.thread(program.slot(slot)) {
                    let is_marked = crate::thread::is_marked(program.core.mem(), thread);
                    assert_eq!(is_marked, self.marked.contains(&thread), "{thread:?}");
                }
            }
        }

        /// Returns what the kernel must do for the Thread that runs now.
        fn next(&mut self, program: &Program) -> Protect {
            let Some(thread) = program.core.current() else {
                return Protect {
                    forget: false,
                    is_marked: false,
                };
            };
            let is_marked = self.marked.contains(&thread);
            let is_same = self.last.replace(thread) == Some(thread);
            Protect {
                forget: is_marked && !is_same,
                is_marked,
            }
        }
    }

    /// Makes calls as a kernel does, and checks after each run that the rules
    /// hold, also rule 22: whenever a mapping goes away, the core says so. Counts
    /// the calls that succeeded in `successes`, by their number.
    ///
    /// An unfinished call is made again, perhaps by another Thread.
    fn run_random_calls(seed: u64, calls: u32, successes: &mut [u32; 34]) {
        with_program(|mut program| {
            program.add_shares();
            let mut numbers = Numbers(seed);
            let top = program.object(3).raw();
            let mut call = numbers.call(&program);
            let mut marks = Marks::default();
            for _ in 0..calls {
                let before = mappings(&program, top);
                let (number, arguments) = call;
                let budget = u32::try_from(1 + numbers.below(80)).unwrap();
                let caller = program.core.current();
                // Few Threads would get both by chance, and only those can start.
                if number == number::START && numbers.below(2) == 0 {
                    let [thread, space] = [arguments[0], 3].map(|index| program.slot(index));
                    let _ = program.core.attach(thread, 1, program.table);
                    let _ = program.core.attach(thread, 2, space);
                }
                let candidate = marks.candidate(&program, call);
                handle_call(&mut program, number, arguments, budget);
                let is_finished = caller != program.core.current() || result(&program).1 == NEXT;
                if caller == program.core.current() && result(&program) == (0, NEXT) {
                    successes[usize::try_from(number).unwrap()] += 1;
                    marks.marked.extend(candidate);
                }
                let flush = program.core.take_flush();
                let after = mappings(&program, top);
                for (old, new) in before.into_iter().zip(after) {
                    assert!(old == 0 || old == new || flush, "{number} {arguments:?}");
                }
                let most = numbers.one_of(&[400, 400, 400, 12_000]);
                program.core.charge(numbers.below(most));
                let _ = program.core.sweep(&mut steps(1));
                marks.forget_dead(&program);
                // A Thread without a table can make no call that does anything.
                while program.core.schedule().is_some()
                    && program.core.find(SlotName::own(1)).is_err()
                {
                    assert!(!program.core.fault([0; 4]));
                }
                if !cfg!(miri) {
                    assert_eq!(program.broken_rule(), None, "{number} {arguments:?}");
                }
                assert_eq!(check_running(&program.core), Ok(()));
                if program.core.current().is_none() {
                    // Sometimes the first Thread goes on with a mark, and can pass it on.
                    let first = program.slot(2);
                    if numbers.below(4) == 0 && program.core.distrust(first).is_ok() {
                        marks.marked.push(program.object(2));
                    }
                    if !restart(&mut program) {
                        return;
                    }
                }
                marks.check(&program);
                let expected = marks.next(&program);
                assert_eq!(
                    program.core.protect_next(),
                    expected,
                    "{number} {arguments:?}"
                );
                if is_finished {
                    call = numbers.call(&program);
                }
            }
        });
    }

    #[test]
    fn random_calls_keep_the_rules() {
        let mut successes = [0; 34];
        let (seeds, calls) = if cfg!(miri) { (1, 12) } else { (80, 60) };
        for seed in 1..=seeds {
            run_random_calls(0x9e37_79b9_7f4a_7c15 ^ seed, calls, &mut successes);
        }
        // `yield` and `stop` of oneself leave no caller, so only `yield` never
        // counts.
        if !cfg!(miri) {
            for number in CHOSEN.map(|number| usize::try_from(number).unwrap()) {
                let is_yield = number == 14;
                assert!(
                    is_yield || successes[number] >= 10,
                    "call {number}: {successes:?}"
                );
            }
        }
    }
}
