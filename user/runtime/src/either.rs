//! Two protocols on one Endpoint.

use protocol::{Error, Failure, Message, TypedAnswer, TypedRequest};

/// A request of one of two protocols, or the answer to it. A server that speaks both has
/// this as its [`Request`](crate::server::Server::Request). For three protocols, one of the
/// two is an `Either` again.
///
/// # Examples
/// ```
/// use protocol::example::Request;
/// use protocol::{Error, Message, TypedRequest};
/// use runtime::either::Either;
///
/// // Two different protocols in a real server.
/// type Both = Either<Request, Request>;
///
/// let message = Request::Add { left: 20, right: 22 }.encode();
/// let request = Both::decode(&message);
/// assert_eq!(request, Ok(Either::First(Request::Add { left: 20, right: 22 })));
///
/// let unknown = Message { label: 0x9_0010, words: [0; 4], capability: None };
/// assert_eq!(Both::decode(&unknown), Err(Error::UnknownOperation));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Either<A, B> {
    /// Of the first protocol.
    First(A),
    /// Of the second one.
    Second(B),
}

impl<A: TypedRequest, B: TypedRequest> TypedRequest for Either<A, B> {
    type Answer = Either<A::Answer, B::Answer>;

    fn encode(&self) -> Message {
        match self {
            Self::First(request) => request.encode(),
            Self::Second(request) => request.encode(),
        }
    }

    fn decode(message: &Message) -> Result<Self, Error> {
        match A::decode(message) {
            // It is a request of the second protocol, or of none.
            Err(Error::UnknownOperation) => B::decode(message).map(Self::Second),
            result => result.map(Self::First),
        }
    }
}

impl<A: TypedAnswer, B: TypedAnswer> TypedAnswer for Either<A, B> {
    type Request = Either<A::Request, B::Request>;

    fn encode(&self) -> Message {
        match self {
            Self::First(answer) => answer.encode(),
            Self::Second(answer) => answer.encode(),
        }
    }

    fn decode(request: &Self::Request, message: &Message) -> Result<Self, Failure> {
        match request {
            Either::First(request) => A::decode(request, message).map(Self::First),
            Either::Second(request) => B::decode(request, message).map(Self::Second),
        }
    }
}
