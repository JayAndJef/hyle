//! The part for IOMMUs of Intel. Its author had seen the specification and Intel's manual
//! D51397, revision 5.20, but not the code. Only `real` and `boot` were written later. Numbers of
//! sections and tables are those of the manual.
//!
//! - `paper` is an IOMMU on paper, which reads its tables from `copies`: RAM of which the
//!   processor has a newer copy in its caches.
//! - `hand` has tables and commands written by hand, and `manual` tests both with each other.
//! - `pretend` is the stand-in for the kernel, and `real` is the core.
//! - `units` has the tests for what only Intel has: several IOMMUs, and those that cannot
//!   protect the caches. `lines` tests interrupts on lines.
//! - `mistakes` shows that every missing flush, every missing or wrong command and every wrong
//!   bit is noticed.
//! - `dmar` tests how the table of the firmware is read, and `boot` what else the kernel gets
//!   from the core before the first program runs.
//!
//! The tests for what both makers have in common are those of the other files. [`scenes`] says
//! on which computers they run.

mod boot;
mod copies;
mod dmar;
mod fault;
mod hand;
mod lines;
mod manual;
mod mistakes;
mod paper;
mod pretend;
mod real;
mod units;

pub use copies::DIRT;
pub use fault::Fault;
pub use pretend::Pretend;
pub use real::Real;

use crate::numbers::{Line, Scene, Unit};

/// The place of the built-in graphics chip.
pub const GRAPHICS: u16 = 0x0010;

/// An IOMMU that makes everything as hard as the manual allows.
fn hard(scope: Option<Vec<u16>>) -> Unit {
    Unit {
        scope,
        is_coherent: false,
        controls_snoop: true,
        remembers_missing: true,
        width: 39,
    }
}

/// A laptop. None of its IOMMUs reads through the caches, and that of the graphics chip cannot
/// protect them.
pub fn laptop(scene: &Scene) -> Scene {
    let graphics = Unit {
        controls_snoop: false,
        ..hard(Some(vec![GRAPHICS]))
    };
    with_units(
        scene,
        vec![graphics, hard(Some(vec![25, 0x0100])), hard(None)],
    )
}

/// A virtual machine: one IOMMU, which reads through the caches.
fn virtual_machine(scene: &Scene) -> Scene {
    let unit = Unit {
        is_coherent: true,
        width: 48,
        ..hard(None)
    };
    with_units(scene, vec![unit])
}

/// Two IOMMUs that differ. Neither remembers what is missing, as real ones.
fn mixed(scene: &Scene) -> Scene {
    let first = Unit {
        is_coherent: true,
        remembers_missing: false,
        width: 48,
        ..hard(Some(vec![24, 32]))
    };
    let second = Unit {
        remembers_missing: false,
        width: 48,
        ..hard(None)
    };
    with_units(scene, vec![first, second])
}

/// A virtual machine as QEMU describes it: "each device on the first bus" is named, and there is
/// no IOMMU for all others.
pub fn all_named(scene: &Scene) -> Scene {
    let scope = [24, 25, 32, Scene::IOMMU, Scene::CONTROLLER].to_vec();
    with_units(scene, vec![hard(Some(scope))])
}

fn with_units(scene: &Scene, units: Vec<Unit>) -> Scene {
    let line = |number, stays_active| Line {
        place: Scene::CONTROLLER,
        number,
        stays_active,
    };
    Scene {
        units,
        lines: vec![line(1, false), line(16, true), line(127, true)],
        ..scene.clone()
    }
}

/// Returns the computers of Intel on which a test runs that was written for this one.
pub fn scenes(scene: &Scene) -> Vec<Scene> {
    [laptop, virtual_machine, mixed].map(|of| of(scene)).into()
}
