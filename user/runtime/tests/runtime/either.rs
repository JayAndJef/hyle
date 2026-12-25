//! One server with two protocols.

use crate::common::{Answer, Request, Tester};
use protocol::{Argument, Error, Failure, Message, example};
use runtime::either::Either;
use runtime::example::ExampleServer;
use runtime::server::{AnswerTo, Call, Outcome, Server};
use runtime::stand_in::StandIn;

struct Both(ExampleServer<1>);

type Requests = Either<example::Request, Request>;

impl Server for Both {
    type Request = Requests;

    fn request(
        &mut self,
        request: Requests,
        call: &mut Call<'_, Requests>,
    ) -> Result<Outcome<AnswerTo<Requests>>, Error> {
        let answer = match request {
            Either::First(request) => Either::First(self.0.answer(call.client(), request)?),
            Either::Second(Request::Echo(number)) => Either::Second(Answer::Number(number)),
            Either::Second(_) => return Err(Error::NotAllowed),
        };
        Ok(Outcome::Answer(answer))
    }
}

#[test]
fn each_client_uses_the_protocol_that_it_knows() {
    let stand_in = StandIn::new(Both(ExampleServer::new()));
    let client = stand_in.client(1);
    let add = example::Request::Add { left: 1, right: 2 };
    assert_eq!(client.ask(add), Ok(example::Answer::Add { sum: 3 }));
    assert_eq!(client.ask(Request::Echo(7)), Ok(Answer::Number(7)));
    let refused = client.ask(Request::Finish);
    assert_eq!(refused, Err(Failure::Error(Error::NotAllowed)));
    // Also as one type for both.
    let both = client.ask(Requests::First(add));
    assert_eq!(both, Ok(Either::First(example::Answer::Add { sum: 3 })));
    let both = client.ask(Requests::Second(Request::Echo(7)));
    assert_eq!(both, Ok(Either::Second(Answer::Number(7))));
}

#[test]
fn errors_come_from_the_right_protocol() {
    let stand_in = StandIn::new(Both(ExampleServer::new()));
    let answer = |label, word| {
        let message = Message {
            label,
            words: [0, 0, 0, word],
            capability: None,
        };
        stand_in.message(1, message)
    };
    let unused = Some(Error::InvalidArgument(Argument::Unused).encode());
    let unknown = Some(Error::UnknownOperation.encode());
    assert_eq!(answer(0x3_0010, 1), unused);
    assert_eq!(answer(0xffff_0010, 1), unused);
    for label in [0x3_0063, 0xffff_0063, 0x4_0010] {
        assert_eq!(answer(label, 1), unknown);
    }
    // A server for one protocol does not know the other one.
    let tester = StandIn::new(Tester::new());
    let add = example::Request::Add { left: 1, right: 2 };
    let refused = tester.client(1).ask(add);
    assert_eq!(refused, Err(Failure::Error(Error::UnknownOperation)));
}
