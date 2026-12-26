//! `shutdown`.

use protocol::Error;

use crate::world::{World, ran};

/// What it says if it cannot do more.
const HOLD: &str = "Hold the power button.";

#[test]
fn it_says_what_to_do_if_the_computer_stays_on() {
    let world = World::new();
    world.answer_switch_off(Some(Error::NotFound));
    let message = format!("shutdown: this computer does not switch off by itself. {HOLD}\n");
    assert_eq!(world.run("shutdown"), ran(1, "", &message));
    assert_eq!((world.switched_off(), world.restarts()), (1, 0));
}

#[test]
fn any_other_answer_is_shown_with_its_reason() {
    for (refusal, reason) in [
        (Some(Error::NotAllowed), "not allowed"),
        (Some(Error::Gone), "the server has ended"),
        (
            Some(Error::UnknownOperation),
            "the server does not know this request",
        ),
        // An answer to another request.
        (None, "the server has sent a wrong answer"),
    ] {
        let world = World::new();
        world.answer_switch_off(refusal);
        let message = format!("shutdown: the power server: {reason}. {HOLD}\n");
        assert_eq!(world.run("shutdown"), ran(1, "", &message));
    }
}

/// That there is no server says nothing about the computer. Both are `NotFound` for the runtime:
/// it connects only with the first request.
#[test]
fn without_a_power_server_it_does_not_blame_the_computer() {
    let world = World::new();
    world.end(5);
    let message = format!("shutdown: the power server: not found. {HOLD}\n");
    assert_eq!(world.run("shutdown"), ran(1, "", &message));
}

/// On Linux, `shutdown` takes a time and many options.
#[test]
fn it_takes_no_time_and_no_options() {
    let world = World::new();
    for line in [
        "shutdown now",
        "shutdown +5",
        "shutdown 22:00",
        "shutdown -h",
        "shutdown -h now",
        "shutdown -r",
        "shutdown -- -c",
        "shutdown --help",
        "shutdown ''",
    ] {
        let ran = world.run(line);
        assert_eq!((ran.result, ran.out.as_str()), (1, ""), "{line}");
        assert!(ran.errors.starts_with("shutdown: "), "{line}");
        assert!(!ran.errors.contains("power button"), "{line}");
    }
    // It has done nothing.
    assert_eq!((world.switched_off(), world.restarts()), (0, 0));
    world.fails("shutdown -h", "shutdown: -h: there is no such option");
    world.fails("shutdown now", "shutdown: now: this tool has no arguments");
}
