//! Any computer with up to ten controllers, any trouble at any moment, and a model that says who
//! must run at the end. The rules of `rules.rs` count in each of these computers too.

use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::select;
use runtime::start::PANICKED;

use crate::computer::{Act, CRASHES, Device, Fault, HANGS, Setup, Started, WORKS, exits};

/// What the spec says about one controller, if nobody ends but its own drivers.
///
/// This is written a second time on purpose: `rules.rs` looks at what `init` has done, and this
/// looks only at the controller.
#[derive(Clone, Debug)]
struct Model {
    device: Device,
    serves: usize,
    resets: usize,
    /// How often its driver has crashed since the last time that a minute has passed.
    crashes: usize,
    runs: bool,
}

impl Model {
    fn new(device: &Device) -> Self {
        let mut model = Self {
            device: device.clone(),
            serves: 0,
            resets: 0,
            crashes: 0,
            runs: true,
        };
        model.serve();
        model
    }

    fn act(acts: &[Act], run: &mut usize) -> Act {
        let act = acts.get(*run).or(acts.last()).copied().unwrap();
        *run += 1;
        act
    }

    /// The next driver starts.
    fn serve(&mut self) {
        let act = Self::act(&self.device.serve, &mut self.serves);
        if let Some((_, code)) = act.ends {
            self.ends(code);
        }
    }

    /// The driver has ended with this code.
    fn ends(&mut self, code: u64) {
        if !self.runs {
            return;
        }
        if code == 2 {
            self.runs = false;
            return;
        }
        self.crashes += 1;
        if self.crashes >= 5 {
            self.runs = false;
            return;
        }
        self.reset();
    }

    /// The controller is reset, and then the next driver starts.
    fn reset(&mut self) {
        let act = Self::act(&self.device.reset, &mut self.resets);
        let works = act.after < 10_000 && act.ends.is_some_and(|(_, code)| code == 0);
        if works {
            self.serve();
        } else {
            self.runs = false;
        }
    }
}

fn reset() -> impl Strategy<Value = Act> {
    prop_oneof![
        8 => Just(exits(0)),
        2 => Just(exits(0).late(4_000)),
        1 => Just(exits(1)),
        1 => Just(CRASHES),
        1 => Just(HANGS),
        1 => Just(exits(1).late(9_000)),
    ]
}

fn serve() -> impl Strategy<Value = Act> {
    prop_oneof![
        8 => Just(WORKS),
        1 => Just(HANGS),
        2 => Just(CRASHES),
        1 => Just(exits(1)),
        1 => Just(exits(0)),
        1 => Just(exits(2)),
    ]
}

fn device() -> impl Strategy<Value = Device> {
    let parts = (vec(serve(), 1..4), vec(reset(), 1..4));
    parts.prop_map(|(serves, resets)| Device::good().serves(&serves).resets(&resets))
}

fn setup() -> impl Strategy<Value = Setup> {
    let who = select(vec![
        "pci", "pci", "usb/1", "usb/2", "disk", "log", "keyboard", "files", "stick",
    ]);
    let fault = (0..200_usize, who).prop_map(|(moment, who)| Fault {
        moment,
        who,
        code: PANICKED,
    });
    let faults = prop_oneof![3 => Just(Vec::new()), 2 => vec(fault, 1..4)];
    let interrupts = prop_oneof![
        3 => Just(None),
        2 => (0..=8_usize, 129..=168_u64).prop_map(Some),
    ];
    let parts = (
        vec(device(), 0..=10),
        interrupts,
        any::<bool>(),
        prop::bool::weighted(0.8),
        faults,
    );
    parts.prop_map(|(controllers, interrupts, is_limited, has_disk, faults)| {
        let mut setup = Setup::new(&controllers).limited(is_limited);
        if let Some((count, first)) = interrupts {
            setup = setup.interrupts(count, first);
        }
        if !has_disk {
            setup.disk = None;
        }
        Setup { faults, ..setup }
    })
}

/// Who ends together a minute later, and who else some moments after that.
type Round = (Vec<(usize, u64)>, bool, Option<(usize, &'static str)>);

fn round() -> impl Strategy<Value = Round> {
    let code = select(vec![PANICKED, PANICKED, 0, 1, 2]);
    let later = select(vec!["pci", "usb/1", "disk", "files", "stick"]);
    let later = proptest::option::weighted(0.2, (0..40_usize, later));
    (
        vec((1..=10_usize, code), 0..4),
        prop::bool::weighted(0.2),
        later,
    )
}

/// Compares who runs.
fn compare(started: &Started, models: &[Model]) -> Result<(), TestCaseError> {
    for (number, model) in (1..).zip(models) {
        let runs = started.runs(&format!("usb/{number}"));
        prop_assert_eq!(runs, model.runs, "usb/{}: {}", number, started.report());
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 250, failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn whoever_can_run_runs(setup in setup(), rounds in vec(round(), 0..5)) {
        let used = setup.used();
        let mut models: Vec<_> = setup.controllers[..used].iter().map(Model::new).collect();
        // Two things at once can count in any order. The rules look at them all the same.
        let mut is_sure = setup.faults.is_empty();
        let mut started = setup.start();
        if is_sure && started.computer.now() < 50_000 {
            compare(&started, &models)?;
        }
        // If many controllers hang, the crashes of the others are more than a minute apart.
        is_sure &= started.computer.now() < 50_000;
        started.forget_plans();
        for (mut ends, pci_ends, later) in rounds {
            started.pass(120_000);
            for model in &mut models {
                model.crashes = 0;
            }
            if let Some((distance, who)) = later {
                let now = started.computer.notes.borrow().moments;
                started.add_fault(now + distance, who, PANICKED);
                is_sure = false;
            }
            is_sure &= !pci_ends || ends.is_empty();
            ends.sort_unstable();
            ends.dedup_by_key(|(number, _)| *number);
            let before = started.computer.now();
            for (number, code) in ends {
                if started.computer.end_name(&format!("usb/{number}"), code) {
                    models[number - 1].ends(code);
                }
            }
            if pci_ends && started.computer.end_name("pci", PANICKED) {
                // "Then `init` starts all of them again", after a reset.
                for model in models.iter_mut().filter(|model| model.runs) {
                    model.reset();
                }
            }
            started.go_on();
            is_sure &= started.computer.now() < before + 50_000;
            if is_sure {
                compare(&started, &models)?;
            }
        }
    }
}
