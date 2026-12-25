//! Which devices the server finds, also if bridges and devices say something wrong.

use runtime::stand_in::StandIn;

use super::machine::{Bar, Function};
use super::*;

/// Returns the place of a device on a bus.
fn place(bus: u16, device: u16, function: u16) -> u16 {
    bus << 8 | device << 3 | function
}

/// Returns the places that the server finds on such a computer.
fn found(functions: &[(u16, Function)], buses: (u8, u16)) -> Vec<u16> {
    let root = StandIn::root();
    let world = World::with_buses(&root, functions.iter().cloned(), buses);
    let places = world.places();
    assert_eq!(world.server.server().count(), places.len());
    places
}

#[test]
fn bridges_behind_bridges() {
    let functions = [
        (place(0, 0, 0), Function::host()),
        (place(0, 1, 0), Function::bridge(1)),
        (place(0, 31, 0), card()),
        (place(1, 0, 0), Function::bridge(2)),
        (place(1, 5, 0), Function::bridge(4)),
        (place(2, 0, 0), Function::bridge(3)),
        (place(3, 17, 0), card()),
        (place(4, 2, 0), card()),
        // No bridge leads there.
        (place(5, 0, 0), card()),
    ];
    let mut expected: Vec<_> = functions.iter().map(|(place, _)| *place).collect();
    expected.pop();
    assert_eq!(found(&functions, (0, 256)), expected);
}

#[test]
fn a_chain_through_all_buses() {
    let mut functions = vec![(place(255, 31, 0), card())];
    for bus in 0..255 {
        let next = u8::try_from(bus + 1).unwrap();
        functions.push((place(bus, 3, 0), Function::bridge(next)));
    }
    functions.sort_by_key(|(place, _)| *place);
    let expected: Vec<_> = functions.iter().map(|(place, _)| *place).collect();
    assert_eq!(found(&functions, (0, 256)), expected);
}

#[test]
fn wrong_numbers_in_bridges() {
    let functions = [
        // To itself, and to a bus twice.
        (place(0, 1, 0), Function::bridge(0)),
        (place(0, 2, 0), Function::bridge(7)),
        (place(0, 3, 0), Function::bridge(7)),
        // A bus that is also behind another one.
        (place(0, 4, 0), Function::bridge(9)),
        (place(7, 0, 0), Function::bridge(9)),
        // Back to the start, to its own bus, and below it.
        (place(7, 1, 0), Function::bridge(0)),
        (place(7, 2, 0), Function::bridge(7)),
        (place(7, 3, 0), Function::bridge(3)),
        (place(9, 0, 0), Function::bridge(7)),
        (place(9, 1, 0), card()),
    ];
    // Nobody finds this one, because the only bridge to it is on a higher bus.
    let hidden = (place(3, 0, 0), card());
    let expected: Vec<_> = functions.iter().map(|(place, _)| *place).collect();
    let all: Vec<_> = functions.into_iter().chain([hidden]).collect();
    assert_eq!(found(&all, (0, 256)), expected);
}

#[test]
fn a_bridge_to_a_lower_bus_does_not_hide_the_right_one() {
    // The bridge on bus 5 names bus 2 wrongly, and the one on bus 0 rightly.
    let functions = [
        (place(0, 1, 0), Function::bridge(5)),
        (place(0, 2, 0), Function::bridge(2)),
        (place(2, 0, 0), card()),
        (place(5, 0, 0), Function::bridge(2)),
    ];
    let expected: Vec<_> = functions.iter().map(|(place, _)| *place).collect();
    assert_eq!(found(&functions, (0, 256)), expected);
}

#[test]
fn buses_outside_of_the_area() {
    let functions = [
        (place(64, 0, 0), Function::host()),
        // Before the area, behind it, and the last one in it.
        (place(64, 1, 0), Function::bridge(3)),
        (place(64, 2, 0), Function::bridge(68)),
        (place(64, 3, 0), Function::bridge(255)),
        (place(64, 4, 0), Function::bridge(67)),
        (place(67, 0, 0), card()),
    ];
    let expected: Vec<_> = functions.iter().map(|(place, _)| *place).collect();
    // The computer on paper fails the test if the server looks outside.
    assert_eq!(found(&functions, (64, 4)), expected);
    assert_eq!(found(&functions[..5], (64, 1)), expected[..5]);
}

#[test]
fn an_area_at_the_very_end() {
    let functions = [
        (place(255, 0, 0), Function::bridge(255)),
        (place(255, 31, 0), Function::bridge(0)),
    ];
    assert_eq!(found(&functions, (255, 1)), [0xff00, 0xfff8]);
}

#[test]
fn functions_of_a_device() {
    let functions = [
        // It has the functions 0, 2 and 7.
        (place(0, 1, 0), card().with_others()),
        (place(0, 1, 2), card()),
        (place(0, 1, 7), card()),
        // This one says that it has only one, and answers for the others all the same.
        (place(0, 2, 0), card()),
        (place(0, 2, 1), card()),
        (place(0, 2, 7), card()),
        // Without a function 0, there is no device.
        (place(0, 3, 1), card().with_others()),
        // A bridge with a second function that is a bridge too.
        (place(0, 4, 0), Function::bridge(1).with_others()),
        (place(0, 4, 1), Function::bridge(2)),
        (place(1, 0, 0), card()),
        (place(2, 0, 0), card()),
    ];
    let expected = [
        place(0, 1, 0),
        place(0, 1, 2),
        place(0, 1, 7),
        place(0, 2, 0),
        place(0, 4, 0),
        place(0, 4, 1),
        place(1, 0, 0),
        place(2, 0, 0),
    ];
    assert_eq!(found(&functions, (0, 256)), expected);
}

#[test]
fn a_bridge_without_a_bus() {
    // The byte that holds the number of the bus in other bridges belongs to an address here.
    let host = Function::host().with_bar(2, Bar::Short(0xfe00_0500, 256));
    let functions = [(0, host), (place(5, 0, 0), card())];
    assert_eq!(found(&functions, (0, 256)), [0]);
}

#[test]
fn an_empty_computer() {
    assert_eq!(found(&[], (0, 256)), []);
}

#[test]
fn a_bus_that_cannot_be_reached() {
    let root = StandIn::root();
    let functions = [
        (place(0, 1, 0), Function::bridge(1)),
        (place(0, 2, 0), Function::bridge(2)),
        (place(1, 0, 0), card()),
        (place(2, 0, 0), card()),
    ];
    let machine = Machine {
        functions: functions.into_iter().collect(),
        bus_count: 256,
        unreachable: [1].into(),
        ..Machine::default()
    };
    let world = World::with_machine(&root, machine);
    assert_eq!(world.places(), [0x08, 0x10, 0x200]);
}

#[test]
fn devices_behind_a_bridge_work_like_others() {
    let root = StandIn::root();
    let far = place(8, 2, 3);
    let functions = [
        (place(0, 1, 0), Function::bridge(8)),
        (place(8, 2, 0), card().with_others()),
        (far, disk()),
    ];
    let world = World::new(&root, functions);
    let word = u64::from(far);
    assert_eq!(
        world.ask(INIT, AREA, [word, 4]),
        success([0xc000_0000, 16_384])
    );
    assert_eq!(world.ask(INIT, HAND_OVER, [word, 7]), success([]));
    assert_eq!(world.ask(7, READ_SETTING, [0, 4]), success([0x1042_1af4]));
    assert_eq!(world.ask(7, SWITCH_ON, []), success([]));
    assert!(world.function(far).sends_messages());
    assert!(!world.function(place(8, 2, 0)).uses_ram());
    world.end(7);
    assert!(world.function(far).is_off());
}
