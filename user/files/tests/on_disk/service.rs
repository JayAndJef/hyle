//! The way to the server `disk`, with an imitation of that server. It answers as
//! `docs/spec/disk.md` says, and keeps its blocks on paper.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use abi::SlotName;
use files::{BLOCK, Blocks, Broken, DiskFiles, DiskService, DiskSize, FileServer, MOST, PLACES};
use protocol::disk::{Answer, BUFFER_PAGES, DISK_FAILED, MAX_BLOCKS, READ_ONLY, Request, VERSION};
use protocol::files::EntryKind;
use protocol::memory::Pages;
use protocol::streams;
use protocol::{Argument, Error, Failure, Name, TypedRequest};
use runtime::clients::Clients;
use runtime::root::{Root, RootCalls};
use runtime::server::{Call, Context, Outcome, Server};
use runtime::stand_in::root::RootStandIn;
use runtime::stand_in::{Client, Network, StandIn};

use crate::check::check;
use crate::common::{SERVER, TestClock};
use crate::paper::Paper;
use crate::redox_disk::ServerDisk;

/// The number of the first server `disk`.
const DISK: u64 = 30;

/// The slot of the file server for the disk.
const SLOT: SlotName = SlotName::own(9);

/// The server `disk` on paper.
struct DiskServer<C> {
    clients: Clients<(), 1, C>,
    disk: Paper,
    /// How many blocks each read in progress has.
    reads: [Option<usize>; PLACES],
}

/// How many bytes a place in the buffer has.
const PLACE: u64 = (MOST * BLOCK) as u64;

impl<C: RootCalls> Server for DiskServer<C> {
    type Request = Request;

    fn request(
        &mut self,
        request: Request,
        call: &mut Call<'_, Request>,
    ) -> Result<Outcome<Answer>, Error> {
        let client = call.client();
        self.clients.find_or_add(client)?;
        let broken = |Broken| DISK_FAILED;
        let size = self.disk.how_large();
        let check = |first: u64, count: u64| {
            let count = Some(count).filter(|count| (1..=MAX_BLOCKS).contains(count));
            let count = count.ok_or(Error::InvalidArgument(Argument::Word2))?;
            let size = size.map_err(broken)?;
            let fits = first
                .checked_add(count)
                .is_some_and(|end| end <= size.blocks);
            let bytes = vec![0; usize::try_from(count).unwrap() * BLOCK];
            fits.then_some((size, bytes))
                .ok_or(Error::InvalidArgument(Argument::Word1))
        };
        Ok(Outcome::Answer(match request {
            Request::Describe => Answer::Describe { version: VERSION },
            Request::Buffer => {
                // The disk was reset after the end of the old server.
                self.disk.forget_requests();
                let pages = Pages::new(BUFFER_PAGES).unwrap();
                Answer::Buffer(self.clients.open_buffer(client, pages)?)
            }
            Request::Size => {
                let DiskSize {
                    blocks,
                    is_writable,
                } = size.map_err(broken)?;
                Answer::Size {
                    blocks,
                    is_writable,
                }
            }
            Request::BeginRead {
                first,
                count,
                place,
            } => {
                let buffer = self.clients.buffer(client)?;
                let (_, bytes) = check(first, count)?;
                // Before `finish`, there can be anything.
                buffer.write(place * PLACE, &bytes).unwrap();
                let index = usize::try_from(place).unwrap();
                let count = bytes.len() / BLOCK;
                self.disk.begin_read(index, first, count).map_err(broken)?;
                self.reads[index] = Some(count);
                Answer::BeginRead
            }
            Request::BeginWrite {
                first,
                count,
                place,
            } => {
                let buffer = self.clients.buffer(client)?;
                let (size, mut bytes) = check(first, count)?;
                size.is_writable.then_some(()).ok_or(READ_ONLY)?;
                buffer.read(place * PLACE, &mut bytes).unwrap();
                let index = usize::try_from(place).unwrap();
                self.disk
                    .begin_write(index, first, &bytes)
                    .map_err(broken)?;
                Answer::BeginWrite
            }
            Request::Finish { place } => {
                let buffer = self.clients.buffer(client)?;
                let index = usize::try_from(place).unwrap();
                let count = self.reads[index].take().unwrap_or(0);
                let mut bytes = vec![0; count * BLOCK];
                self.disk.finish(index, &mut bytes).map_err(broken)?;
                buffer.write(place * PLACE, &bytes).unwrap();
                Answer::Finish
            }
            Request::Flush => {
                self.clients.buffer(client)?;
                self.disk.flush().map_err(broken)?;
                Answer::Flush
            }
        }))
    }

    fn signal(&mut self, _: u64, _: &mut Context<'_, Request>) {
        self.clients.forget_ended(|_, ()| {});
    }
}

type DiskStandIn<'a> = StandIn<DiskServer<Client<'a, RootStandIn>>>;

/// Returns a server `disk`, which nobody can reach yet.
fn disk_server<'a>(root: &'a StandIn<RootStandIn>, number: u64, disk: &Paper) -> DiskStandIn<'a> {
    let calls = Root::with_calls(root.client(number));
    StandIn::new(DiskServer {
        clients: Clients::new(calls, root.notification()).unwrap(),
        disk: disk.clone(),
        reads: [None; PLACES],
    })
}

/// Reads blocks and waits for them.
fn read(disk: &mut impl Blocks, first: u64, bytes: &mut [u8]) -> Result<(), Broken> {
    disk.begin_read(3, first, bytes.len() / BLOCK)?;
    disk.finish(3, bytes)
}

/// Writes blocks and waits for them.
fn write(disk: &mut impl Blocks, first: u64, bytes: &[u8]) -> Result<(), Broken> {
    disk.begin_write(7, first, bytes)?;
    disk.finish(7, &mut [])
}

fn name(name: &str) -> Name {
    Name::new(name).unwrap()
}

#[test]
fn every_block_goes_to_its_place_and_comes_back() {
    let disk = Paper::with(vec![blank(); 40]);
    let root = StandIn::root();
    let server = disk_server(&root, DISK, &disk);
    let network = Network::new(&root);
    network.add(DISK, name("disk"), &server).unwrap();
    let mut service = DiskService::new(network.root(SERVER), SLOT);
    let size = DiskSize {
        blocks: 40,
        is_writable: true,
    };
    assert_eq!(service.size(), Ok(size));
    let bytes: Vec<u8> = (0..16 * BLOCK).map(|place| (place / 7) as u8).collect();
    assert_eq!(write(&mut service, 24, &bytes), Ok(()));
    assert_eq!(write(&mut service, 3, &bytes[..BLOCK]), Ok(()));
    assert_eq!(service.flush(), Ok(()));
    let mut copy = vec![0; 16 * BLOCK];
    assert_eq!(read(&mut service, 24, &mut copy), Ok(()));
    assert!(copy == bytes);
    assert_eq!(disk.blocks()[3][..], bytes[..BLOCK]);
    assert_eq!(read(&mut service, 25, &mut copy), Err(Broken));
    disk.set_writable(false);
    assert_eq!(write(&mut service, 0, &bytes), Err(Broken));
}

/// Returns a block of zeros.
fn blank() -> crate::paper::Bytes {
    std::rc::Rc::new([0; BLOCK])
}

#[test]
fn without_the_service_there_is_an_error_at_once() {
    let root = StandIn::root();
    let network = Network::new(&root);
    let mut service = DiskService::new(network.root(SERVER), SLOT);
    assert_eq!(service.size(), Err(Broken));
    let files = DiskFiles::<ServerDisk<_>>::open(service, 9);
    assert_eq!(files.unwrap_err(), files::WhyNot::Broken);
}

/// Whatever was written since the last flush can be lost with the server, so that must be an
/// error once. Without such writes, nobody notices.
#[test]
fn a_new_server_counts_as_an_error_only_if_something_can_be_lost() {
    let disk = Paper::new(600);
    let root = StandIn::root();
    let servers: Vec<_> = (DISK..DISK + 6)
        .map(|number| disk_server(&root, number, &disk))
        .collect();
    let network = Network::new(&root);
    let mut numbers = (DISK..).zip(&servers);
    let (mut last, server) = numbers.next().unwrap();
    network.add(last, name("disk"), server).unwrap();
    let mut service = DiskService::new(network.root(SERVER), SLOT);
    let mut replace = || {
        network.end(last);
        let (number, server) = numbers.next().unwrap();
        network.add(number, name("disk"), server).unwrap();
        last = number;
    };
    let mut bytes = [1; BLOCK];
    service.size().unwrap();
    replace();
    assert_eq!(read(&mut service, 1, &mut bytes), Ok(()));
    replace();
    assert_eq!(write(&mut service, 599, &bytes), Ok(()));
    replace();
    assert_eq!(service.flush(), Err(Broken));
    assert_eq!(service.flush(), Ok(()));
    assert_eq!(write(&mut service, 599, &bytes), Ok(()));
    replace();
    assert_eq!(read(&mut service, 1, &mut bytes), Err(Broken));
    assert_eq!(read(&mut service, 1, &mut bytes), Ok(()));
    assert_eq!(write(&mut service, 599, &bytes), Ok(()));
    assert_eq!(service.flush(), Ok(()));
    replace();
    assert_eq!(write(&mut service, 599, &bytes), Ok(()));
}

/// A new server knows nothing of what the old one had begun. Reads begin once more, and a write
/// has failed, unless a flush has stored it.
#[test]
fn what_was_in_progress_when_the_server_ended() {
    let disk = Paper::new(600);
    let root = StandIn::root();
    let servers: Vec<_> = (DISK..DISK + 5)
        .map(|number| disk_server(&root, number, &disk))
        .collect();
    let network = Network::new(&root);
    let mut numbers = (DISK..).zip(&servers);
    let (mut last, server) = numbers.next().unwrap();
    network.add(last, name("disk"), server).unwrap();
    let mut service = DiskService::new(network.root(SERVER), SLOT);
    let mut replace = || {
        network.end(last);
        let (number, server) = numbers.next().unwrap();
        network.add(number, name("disk"), server).unwrap();
        last = number;
    };
    let block = |number: usize| disk.blocks()[number].clone();
    let mut bytes = [1; BLOCK];
    service.size().unwrap();

    // Only reads.
    service.begin_read(0, 256, 1).unwrap();
    service.begin_read(5, 257, 1).unwrap();
    replace();
    assert_eq!(service.finish(5, &mut bytes), Ok(()));
    assert_eq!(bytes, *block(257));
    // Also if the next one ends too.
    replace();
    assert_eq!(service.finish(0, &mut bytes), Ok(()));
    assert_eq!(bytes, *block(256));
    assert_eq!(service.flush(), Ok(()));

    // A write that nobody has flushed. The first call hears of it, whatever it asks for.
    service.begin_write(1, 590, &[2; BLOCK]).unwrap();
    service.begin_read(2, 256, 1).unwrap();
    replace();
    assert!(!service.has_lost());
    assert_eq!(service.finish(2, &mut bytes), Err(Broken));
    assert!(service.has_lost() && !service.has_lost());
    assert_eq!(service.finish(1, &mut []), Err(Broken));
    assert_eq!(service.flush(), Ok(()));

    // A write that is stored.
    service.begin_write(1, 590, &[3; BLOCK]).unwrap();
    assert_eq!(service.flush(), Ok(()));
    replace();
    assert_eq!(service.finish(1, &mut []), Ok(()));
    assert_eq!(*block(590), [3; BLOCK]);
    assert_eq!(service.flush(), Ok(()));
}

#[test]
fn a_disk_of_another_size_is_another_disk() {
    let (disk, other) = (Paper::new(600), Paper::new(601));
    let root = StandIn::root();
    let first = disk_server(&root, DISK, &disk);
    let second = disk_server(&root, DISK + 1, &other);
    let network = Network::new(&root);
    network.add(DISK, name("disk"), &first).unwrap();
    let mut service = DiskService::new(network.root(SERVER), SLOT);
    service.size().unwrap();
    network.end(DISK);
    network.add(DISK + 1, name("disk"), &second).unwrap();
    assert_eq!(read(&mut service, 1, &mut [0; BLOCK]), Err(Broken));
    assert_eq!(write(&mut service, 1, &[0; BLOCK]), Err(Broken));
    assert_eq!(other.counts(), [0; 3]);
}

/// The whole way: `init`, the file server, and `disk`, which ends and comes back.
#[test]
fn files_stay_open_while_the_disk_is_gone() {
    let disk = Paper::new(2_000);
    let root = StandIn::root();
    let first = disk_server(&root, DISK, &disk);
    let second = disk_server(&root, DISK + 1, &disk);
    let network = Network::new(&root);
    network.add(DISK, name("disk"), &first).unwrap();

    let files = DiskFiles::open(DiskService::new(network.root(SERVER), SLOT), 9).unwrap();
    let calls = Root::with_calls(root.client(SERVER));
    let clock = TestClock::new(5);
    let files: DiskFiles<ServerDisk<_>> = files;
    let server = FileServer::with_disk(calls, root.notification(), clock, 50, Some(files));
    let server = StandIn::new(server.unwrap());
    let ask = |request: protocol::files::Request| -> Result<_, Failure> {
        let answer = server.message(1, request.encode()).unwrap();
        protocol::TypedAnswer::decode(&request, &answer)
    };
    let protocol::files::Answer::Buffer(buffer) = ask(protocol::files::Request::Buffer).unwrap()
    else {
        panic!("this is no buffer");
    };
    let own = Root::with_calls(root.client(1));
    let buffer = own.map_shared(buffer.number, None).unwrap();
    buffer.write(0, b"/home/a").unwrap();
    let write = |stream, bytes: &[u8]| -> Result<(), Failure> {
        buffer.write(0, bytes).unwrap();
        let request = streams::Request::Write {
            stream,
            count: bytes.len() as u64,
        };
        let answer = server.message(1, request.encode()).unwrap();
        let answer: Result<streams::Answer, _> = protocol::TypedAnswer::decode(&request, &answer);
        answer.map(|_| ())
    };
    let how = protocol::files::How::Write {
        also_read: true,
        append: false,
        create: protocol::files::Create::IfMissing,
        empty: false,
    };
    let open = protocol::files::Request::Open {
        path: 7,
        how,
        follow: true,
    };
    let protocol::files::Answer::Open { stream, .. } = ask(open).unwrap() else {
        panic!("this is no stream");
    };
    write(stream, b"one").unwrap();

    network.end(DISK);
    let failed = Err(Failure::Error(protocol::files::DISK_FAILED));
    for _ in 0..3 {
        assert_eq!(write(stream, b"two"), failed);
    }
    // `init` could start it again only now, because no request has waited for it.
    network.add(DISK + 1, name("disk"), &second).unwrap();
    write(stream, b"+six").unwrap();
    buffer.write(0, b"/home/a").unwrap();
    let look_up = protocol::files::Request::LookUp { path: 7 };
    let protocol::files::Answer::LookUp { kind, size, .. } = ask(look_up).unwrap() else {
        panic!("this is no file");
    };
    assert_eq!((kind, size), (EntryKind::File, 7));
    assert_eq!(check(&disk), 0);
}
