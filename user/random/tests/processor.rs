//! Tries the real instructions on the computer that runs the tests. Whatever it has, the check
//! must come to an end, and a source that it calls good must deliver.
#![cfg(target_arch = "x86_64")]

#[path = "../src/bin/processor.rs"]
mod processor;

use processor::RealProcessor;
use random::{Instruction, Problem, Processor, RandomServer};

#[test]
fn the_processor_of_this_computer_can_be_checked() {
    let mut processor = RealProcessor::new();
    let instructions = [Instruction::RdSeed, Instruction::RdRand];
    let there = instructions.map(|instruction| processor.has(instruction));
    // The standard library asks the processor in its own way.
    let expected = [
        std::arch::is_x86_feature_detected!("rdseed"),
        std::arch::is_x86_feature_detected!("rdrand"),
    ];
    assert_eq!(there, expected);
    for (instruction, is_there) in instructions.into_iter().zip(there) {
        if !is_there {
            assert_eq!(processor.number(instruction), None);
        }
    }
    match RandomServer::start(processor) {
        Ok(mut server) => {
            assert_ne!(server.draw(), server.draw());
        }
        Err(problems) => {
            for ((_, problem), is_there) in problems.into_iter().zip(there) {
                assert_eq!(problem == Problem::Missing, !is_there);
            }
        }
    }
    assert!(processor.counter() < processor.counter());
}
