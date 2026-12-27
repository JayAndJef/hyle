//! Tests of the file server with its files on a disk. The disk is on paper, but RedoxFS is the
//! real one.
//!
//! | Module | Tests |
//! |---|---|
//! | `clients` to `views` | The whole suite in `tests/server` once more. See there |
//! | `opening` | Which disks the server uses, and what it says about others |
//! | `kept` | What a disk keeps of links, times and sizes, and links that Linux has made |
//! | `names` | Names that the library would lose, and how it stores them |
//! | `failures` | A disk that fails, ends and comes back, and one that is full |
//! | `cuts` | Power cuts at any moment, also after failures |
//! | `several` | Several requests to the disk at the same time: how much waiting that saves, and that nothing gets mixed up |
//! | `service` | The way to the server `disk`, with an imitation of that server |
//! | `stack` | How much stack the server needs |
//! | `speed` | Nothing. It prints how long requests take, if somebody asks for it |
//!
//! The first group has one difference: the page does not say how many blocks something needs on
//! a disk. So there, `Program::expect_free` compares no numbers.

#[path = "../server/clients.rs"]
mod clients;
#[path = "../server/common.rs"]
mod common;
#[path = "../server/details.rs"]
mod details;
#[path = "../server/examples.rs"]
mod examples;
#[path = "../server/folders.rs"]
mod folders;
#[path = "../server/junk.rs"]
mod junk;
#[path = "../server/links.rs"]
mod links;
#[path = "../server/model.rs"]
mod model;
#[path = "../server/open.rs"]
mod open;
#[path = "../server/paths.rs"]
mod paths;
#[path = "../server/places.rs"]
mod places;
#[path = "../server/positions.rs"]
mod positions;
#[path = "../server/programs.rs"]
mod programs;
#[path = "../server/random.rs"]
mod random;
#[path = "../server/ready.rs"]
mod ready;
#[path = "../../src/bin/redox_disk.rs"]
mod redox_disk;
#[path = "../server/streams.rs"]
mod streams;
#[path = "../server/views.rs"]
mod views;

mod check;
mod cuts;
mod failures;
mod kept;
mod names;
mod opening;
mod paper;
mod place;
mod service;
mod several;
mod speed;
mod stack;
