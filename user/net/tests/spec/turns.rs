//! How the packets of several connections take turns.

use crate::judge::Flow;
use crate::lan::{ALIVE, FRIEND, text};
use crate::wire::Frame;
use crate::world::World;

/// Takes one packet after the other, as a slow driver does. Returns to which connection each of
/// those with bytes belongs.
fn order(world: &World, count: usize) -> Vec<Flow> {
    let driver = world.driver();
    driver.room.set(1);
    let mut flows = Vec::new();
    while flows.len() < count {
        let packets = world.exchange(&driver, &[]).unwrap();
        let Some(packet) = packets.first() else {
            break;
        };
        let frame: Frame = world.judge().sends(packet, world.now());
        let segment = frame.tcp().unwrap();
        if !segment.data.is_empty() {
            flows.push((segment.from, frame.ip().unwrap().to, segment.to));
        }
    }
    flows
}

#[test]
fn each_one_sends_one_packet() {
    for count in [4, 7, 16] {
        let world = World::new();
        let program = world.program(20);
        let all: Vec<_> = (0..count)
            .map(|port| program.open(FRIEND, 1_000 + port, ALIVE))
            .collect();
        for (stream, _) in &all {
            // After this, `net` may have several packets on the way (RFC 5681).
            for _ in 0..3 {
                program.put(*stream, &text(2, 40_000));
            }
        }
        // Nobody takes packets while the programs write. The first one has the most.
        for (index, (stream, _)) in all.iter().enumerate() {
            let length = if index == 0 { 60_000 } else { 40_000 };
            program.write(*stream, &text(1, length)).one().unwrap();
        }
        let flows = order(&world, 400);
        assert!(flows.len() > 100);
        // What the first program has written is ready before the others have anything to send. A
        // driver takes 64 packets at once, so `net` may have prepared as many.
        let flows = &flows[64..];
        for (index, flow) in flows.iter().enumerate() {
            let Some(next) = flows[index + 1..].iter().position(|other| other == flow) else {
                continue;
            };
            let (between, after) = flows[index + 1..].split_at(next);
            // Whoever sends later still has had something to send all the time.
            for other in after.iter().filter(|other| *other != flow) {
                assert!(between.contains(other), "{other:?} waits for {flow:?}");
            }
        }
    }
}

#[test]
fn one_that_comes_later_does_not_wait_for_the_others() {
    let world = World::new();
    let program = world.program(20);
    let all: Vec<_> = (0..4)
        .map(|port| program.open(FRIEND, 1_000 + port, ALIVE))
        .collect();
    for (stream, _) in &all {
        program.put(*stream, &text(2, 40_000));
    }
    let (late, flow) = program.open(FRIEND, 2_000, ALIVE);
    for (stream, _) in &all {
        program.write(*stream, &text(1, 60_000)).one().unwrap();
    }
    assert_eq!(order(&world, 2).len(), 2);
    program.write(late, b"a few bytes").one().unwrap();
    // Only what was ready before, and one packet of each other connection, come first.
    let flows = order(&world, 64 + 5);
    assert!(flows.contains(&flow), "{flows:?}");
}
