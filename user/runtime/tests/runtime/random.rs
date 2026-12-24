//! Several clients do anything in any order, and a simple model says what each of them must
//! see: every request gets exactly one answer, or its client is gone.

use std::collections::BTreeMap;

use crate::common::{Answer, Request, Tester};
use proptest::collection::vec;
use proptest::prelude::*;
use protocol::{Error, Failure, Message, TypedRequest};
use runtime::stand_in::{Pending, StandIn};

/// How many Replies the server has.
const REPLIES: usize = 3;

/// One thing that happens. The first number is always the program.
#[derive(Clone, Copy, Debug)]
enum Step {
    Echo(u64, u64),
    Wait(u64, u64),
    /// Like `Wait`, but nobody waits for the answer.
    SendWait(u64, u64),
    Finish(u64),
    /// A message that the server does not understand.
    Nonsense(u64),
    /// A request with a capability that it does not need.
    WithGift(u64, u64),
    Fault(u64),
    End(u64),
    Signal(u64),
}

fn steps() -> impl Strategy<Value = Vec<Step>> {
    let program = 1..=4_u64;
    let step = prop_oneof![
        2 => (program.clone(), 0..9_u64).prop_map(|(program, number)| Step::Echo(program, number)),
        5 => (program.clone(), 0..9_u64).prop_map(|(program, number)| Step::Wait(program, number)),
        1 => (program.clone(), 0..9_u64)
            .prop_map(|(program, number)| Step::SendWait(program, number)),
        1 => program.clone().prop_map(Step::Finish),
        1 => program.clone().prop_map(Step::Nonsense),
        1 => (program.clone(), 0..9_u64)
            .prop_map(|(program, number)| Step::WithGift(program, number)),
        1 => program.clone().prop_map(Step::Fault),
        1 => program.prop_map(Step::End),
        1 => (1..100_u64).prop_map(Step::Signal),
    ];
    vec(step, 0..40)
}

type Seen = Option<Result<Answer, Failure>>;

/// What the clients must see.
#[derive(Default)]
struct Model {
    /// The result of each request, in the order in which they were sent. `None` while the
    /// client waits, and for ever if it has ended.
    results: Vec<Seen>,
    /// The kept request of each program: its number, and its position in the list. Without a
    /// position, nobody waits for it.
    kept: BTreeMap<u64, (u64, Option<usize>)>,
}

impl Model {
    /// Ends a kept request, if somebody waits for it.
    fn answer(&mut self, position: Option<usize>, result: Result<Answer, Failure>) {
        if let Some(position) = position {
            assert_eq!(self.results[position], None, "a second answer");
            self.results[position] = Some(result);
        }
    }

    /// A message from this program arrives.
    fn arrives(&mut self, program: u64) {
        if let Some((_, position)) = self.kept.remove(&program) {
            self.answer(position, Err(Failure::Error(Error::Gone)));
        }
    }

    /// Answers all kept requests with their number, or with `bits`. Returns how many there
    /// were.
    fn finish(&mut self, bits: Option<u64>) -> u64 {
        let kept = std::mem::take(&mut self.kept);
        for (number, position) in kept.values() {
            self.answer(*position, Ok(Answer::Number(bits.unwrap_or(*number))));
        }
        kept.len() as u64
    }

    /// Tries to keep a request.
    fn wait(&mut self, program: u64, number: u64, position: Option<usize>) {
        self.arrives(program);
        if self.kept.len() + 1 < REPLIES {
            self.kept.insert(program, (number, position));
        } else {
            self.answer(position, Err(Failure::Error(Error::LimitReached)));
        }
    }
}

/// Carries out the steps with the server and with the model, and compares them after each.
fn compare(steps: &[Step]) {
    let stand_in = StandIn::<_, REPLIES>::with_replies(Tester::new());
    let gift = stand_in.capability();
    let mut model = Model::default();
    let mut requests: Vec<Pending<'_, _, _, REPLIES>> = Vec::new();
    for step in steps {
        let position = Some(requests.len());
        match *step {
            Step::Echo(program, number) => {
                requests.push(stand_in.client(program).begin(Request::Echo(number)));
                model.arrives(program);
                model.results.push(Some(Ok(Answer::Number(number))));
            }
            Step::Wait(program, number) => {
                requests.push(stand_in.client(program).begin(Request::Wait(number)));
                model.results.push(None);
                model.wait(program, number, position);
            }
            Step::SendWait(program, number) => {
                stand_in.client(program).send(&Request::Wait(number));
                model.wait(program, number, None);
            }
            Step::Finish(program) => {
                requests.push(stand_in.client(program).begin(Request::Finish));
                model.arrives(program);
                let count = model.finish(None);
                model.results.push(Some(Ok(Answer::Number(count))));
            }
            Step::Nonsense(program) => {
                let nonsense = Message::success([1; 4]);
                let answer = stand_in.message(program, nonsense);
                assert_eq!(answer, Some(Error::UnknownOperation.encode()));
                model.arrives(program);
            }
            Step::WithGift(program, number) => {
                let request = Request::Echo(number).encode();
                let answer = stand_in.message(program, request.with_capability(gift));
                assert_eq!(answer, Some(Message::success([number, 0, 0, 0])));
                model.arrives(program);
            }
            Step::Fault(program) => {
                let fault = Message {
                    label: abi::FAULT,
                    ..Message::success([14, 0, 4, 0])
                };
                let answer = stand_in.message(1 << 63 | program, fault);
                assert_eq!(answer, Some(Error::NotAllowed.encode()));
            }
            Step::End(program) => {
                stand_in.client(program).end();
                // The server still keeps the request, but nobody waits any more.
                if let Some((_, position)) = model.kept.get_mut(&program) {
                    *position = None;
                }
            }
            Step::Signal(bits) => {
                stand_in.signal(bits);
                model.finish(Some(bits));
            }
        }
        let seen: Vec<Seen> = requests.iter().map(Pending::result).collect();
        assert_eq!(seen, model.results, "after {step:?}");
        assert_eq!(stand_in.server().waiting.len(), model.kept.len());
        assert_eq!(stand_in.held(gift), 0);
    }
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 2000,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn every_request_gets_one_answer_or_its_client_is_gone(steps in steps()) {
        compare(&steps);
    }
}
