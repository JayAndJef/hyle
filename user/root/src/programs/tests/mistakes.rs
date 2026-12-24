//! Tests of the tests: the model accepts a root program that follows the pages, and notices
//! each [`Mistake`].

use proptest::test_runner::{Config, RngAlgorithm, TestCaseError, TestRng, TestRunner};

use super::sequences::{run, small_computer, steps};
use super::subject::Computer;
use super::tiny::{Mistake, Tiny};

/// Runs always the same random sequences with the tiny root program. Returns whether one of
/// them has failed.
fn fails(mistake: Option<Mistake>, cases: u32) -> bool {
    let config = Config {
        cases,
        failure_persistence: None,
        max_shrink_iters: 0,
        ..Config::default()
    };
    let rng = TestRng::deterministic_rng(RngAlgorithm::ChaCha);
    let mut runner = TestRunner::new_with_rng(config, rng);
    let strategy = (steps(1..150, 60), small_computer());
    let result = runner.run(&strategy, |(steps, mut computer): (_, Computer)| {
        // The limits of the programs run out before the places do, up to 4,096 of them. So
        // half of these computers have fewer places than the page says.
        if computer.avx512 {
            computer.places = computer.places / 2 + 1;
        }
        run(Tiny::start(computer, mistake), computer, &steps);
        Ok::<(), TestCaseError>(())
    });
    result.is_err()
}

#[test]
fn the_model_accepts_what_the_pages_say() {
    assert!(!fails(None, 400));
}

#[test]
fn the_model_notices_every_mistake() {
    for mistake in Mistake::ALL {
        assert!(fails(Some(mistake), 2000), "nobody notices: {mistake:?}");
    }
}
