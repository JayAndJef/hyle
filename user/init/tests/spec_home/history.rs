//! All that has happened, as one list. It joins the requests to the root program with what the
//! servers on paper have heard.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use protocol::pci::Place;
use protocol::{ProgramNumber, programs};
use runtime::either::Either;

use crate::computer::{At, Computer, Event, at};

/// One thing that has happened.
#[derive(Clone, Debug)]
pub enum What {
    /// `init` has let a program begin.
    Begins(ProgramNumber, Vec<String>),
    /// A program has ended by itself, with this code.
    Ends(ProgramNumber, u64),
    /// `init` has stopped a program that ran.
    Stops(ProgramNumber),
    /// `init` has asked how a program has ended, so it knows of the end.
    Known(ProgramNumber),
    Offers(ProgramNumber, String),
    /// `init` has tried to connect to a service.
    Connects(String),
    PciRuns,
    HandOver(Place, ProgramNumber),
    TakeBack(Place),
    /// `device_is_off`.
    Off(ProgramNumber),
    FilesAsked,
    /// The root program has refused a request of `init`.
    Refused(String),
    Log(String),
}

/// The list, with the time of each entry.
#[derive(Clone, Debug, Default)]
pub struct History {
    pub list: Vec<(u64, What)>,
    names: BTreeMap<ProgramNumber, String>,
}

pub fn history(computer: &Computer) -> History {
    let refused = computer.refused();
    let notes = computer.notes.borrow();
    let requests: Vec<_> = {
        let root = computer.root.server();
        root.requests().to_vec()
    };
    let mut events = notes.events.iter().peekable();
    let mut history = History::default();
    let mut now = 0;
    let mut gone = BTreeSet::new();
    let number = |program: u64| ProgramNumber::new(program).unwrap();
    for (index, (client, request)) in requests.iter().enumerate() {
        while let Some((_, event)) = events.next_if(|(at, _)| *at <= index) {
            history.event(event, &mut now);
        }
        let Either::Second(request) = request else {
            continue;
        };
        if refused == Some(index) {
            history
                .list
                .push((now, What::Refused(format!("{request:?}"))));
            continue;
        }
        use programs::Request;
        let what = match request {
            // The network ends everybody once more who is gone already.
            Request::Exit { code } if gone.insert(*client) => What::Ends(*client, *code),
            Request::Offer { name } => What::Offers(*client, name.as_str().to_owned()),
            _ if *client != ProgramNumber::INIT => continue,
            Request::SetName { program, name } => {
                history
                    .names
                    .insert(number(*program), name.as_str().to_owned());
                continue;
            }
            Request::Begin { program, .. } => {
                let program = number(*program);
                What::Begins(program, computer.words(program))
            }
            Request::Stop { program } if gone.insert(number(*program)) => {
                What::Stops(number(*program))
            }
            Request::Wait {
                program: Some(program),
            } => What::Known(number(program.get())),
            Request::Connect { name } => What::Connects(name.as_str().to_owned()),
            Request::DeviceIsOff { program } => What::Off(number(*program)),
            _ => continue,
        };
        history.list.push((now, what));
    }
    for (_, event) in events {
        history.event(event, &mut now);
    }
    history
}

impl History {
    fn event(&mut self, event: &Event, now: &mut u64) {
        let what = match event {
            Event::Time(time) => {
                *now = *time;
                return;
            }
            Event::PciRuns => What::PciRuns,
            Event::HandOver(place, program) => What::HandOver(*place, *program),
            Event::TakeBack(place) => What::TakeBack(*place),
            Event::FilesAsked => What::FilesAsked,
            Event::Log(text) => {
                // A line comes in pieces.
                if let Some((_, What::Log(last))) = self.list.last_mut()
                    && !last.ends_with('\n')
                {
                    last.push_str(text);
                    return;
                }
                What::Log(text.clone())
            }
        };
        self.list.push((*now, what));
    }

    /// The name of a program for lists.
    pub fn name(&self, program: ProgramNumber) -> &str {
        self.names.get(&program).map_or("", String::as_str)
    }

    /// When each run of a program began, with its words.
    pub fn begins(&self, name: &str) -> Vec<(u64, Vec<String>)> {
        let runs = self.list.iter().filter_map(|(time, what)| match what {
            What::Begins(program, words) if self.name(*program) == name => {
                Some((*time, words.clone()))
            }
            _ => None,
        });
        runs.collect()
    }

    /// When programs with this name have ended or were stopped.
    pub fn ends(&self, name: &str) -> Vec<u64> {
        let ends = self.list.iter().filter_map(|(time, what)| match what {
            What::Ends(program, _) | What::Stops(program) if self.name(*program) == name => {
                Some(*time)
            }
            _ => None,
        });
        ends.collect()
    }

    /// The names of all programs in the order in which they began.
    pub fn order(&self) -> Vec<String> {
        let begins = self.list.iter().filter_map(|(_, what)| match what {
            What::Begins(program, _) => Some(self.name(*program).to_owned()),
            _ => None,
        });
        begins.collect()
    }

    /// The whole log.
    pub fn log(&self) -> String {
        let texts = self.list.iter().filter_map(|(_, what)| match what {
            What::Log(text) => Some(text.as_str()),
            _ => None,
        });
        texts.collect()
    }

    /// The story for people. Of many questions in a row, only the first one is there.
    pub fn text(&self) -> String {
        let mut text = String::new();
        let mut last = String::new();
        for (time, what) in &self.list {
            let name =
                |program: &ProgramNumber| format!("{} ({})", self.name(*program), program.get());
            let device = |place: &Place| match at(*place) {
                At::Disk(number) => format!("disk {number}"),
                At::Controller(number) => format!("controller {number}"),
            };
            let line = match what {
                What::Begins(program, words) => {
                    format!(
                        "begin {} with {:?}",
                        name(program),
                        words.get(1..).unwrap_or_default()
                    )
                }
                What::Ends(program, code) if !self.name(*program).is_empty() => {
                    format!("{} ends with {code}", name(program))
                }
                What::Stops(program) => format!("stop {}", name(program)),
                What::Known(program) => format!("`init` knows of the end of {}", name(program)),
                What::Offers(program, service) => format!("{} offers {service}", name(program)),
                What::Connects(service) => format!("`init` looks for {service}"),
                What::HandOver(place, program) => {
                    format!("hand over {} to {}", device(place), name(program))
                }
                What::TakeBack(place) => format!("take back {}", device(place)),
                What::Off(program) => format!("the device of {} is off", name(program)),
                What::FilesAsked => "`init` asks files".to_owned(),
                What::Refused(request) => format!("the root program refuses {request}"),
                What::Log(text) => format!("log: {}", text.trim_end()),
                What::Ends(..) | What::PciRuns => continue,
            };
            if line != last {
                writeln!(text, "{time:>6} {line}").unwrap();
                last = line;
            }
        }
        text
    }
}
