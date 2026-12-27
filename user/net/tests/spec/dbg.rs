use crate::lan::*;
use crate::wire::*;
use crate::world::*;
#[test]
fn dbg() {
    for place in [0usize, 2, 3, 10] {
        let world = World::new();
        let program = world.program(20);
        program.buffer();
        let (stream, flow) = program.open(FRIEND, 80, BY_HAND);
        world.take();
        let show = |what: &str| {
            for s in world.take().iter().filter_map(Frame::tcp) {
                let (o, m) = {
                    let p = world.peer(flow);
                    (p.other_first.unwrap(), p.first)
                };
                println!(
                    "{what} {}: seq {} ack {} fl {} win {} len {}",
                    world.now(),
                    s.seq.wrapping_sub(o),
                    s.ack.wrapping_sub(m),
                    s.flags,
                    s.window,
                    s.data.len()
                );
            }
        };
        world.peer_sends(flow, |peer| peer.data(b"ab"));
        println!("{:?}", program.get(stream));
        world.peer_sends(flow, |peer| peer.fin());
        show("fin");
        println!("{:?}", program.get(stream));
        let frame = {
            let p = world.peer(flow);
            p.pack(&p.segment(place, ACK, b"!!!")).bytes()
        };
        // around the judge
        let sent = world.exchange(&world.driver(), &[frame]).unwrap();
        for f in &sent {
            let s = Frame::read(f).unwrap().tcp().unwrap();
            println!(
                "place {place}: ack {} win {} {}",
                s.ack.wrapping_sub(world.peer(flow).first),
                s.window,
                s.flags
            );
        }
        println!("{:?} {:?}", program.get(stream), program.get(stream));
    }
}
