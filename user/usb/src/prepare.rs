//! Getting one device ready, step by step ("A new device" in `docs/spec/usb.md`, and section 4.3
//! of xHCI 1.2).

use alloc::vec;
use alloc::vec::Vec;

use crate::controller::Look;
use crate::descriptors::{
    CONFIGURATION, Configuration, DEVICE, DEVICE_SIZE, Endpoint, HEAD_SIZE, HubFacts, MOST,
    MOST_CONFIGURATIONS, Names, START_SIZE, Use, packet_size, total_size,
};
use crate::device::{Device, Doubt, Hub, Keyboard, Kind, Plan, Preparing, State, Step, Stick};
use crate::driver::{CONFIGURATIONS, MOST_IN_USE, Usb};
use crate::hardware::Hardware;
use crate::keys::Keys;
use crate::path::{LAST_PORT, Path};
use crate::place::{Facts, Order, Translator, Use as PlaceUse, Work};
use crate::request::Request;
use crate::speed::Speed;
use crate::timer::Timer;
use crate::trouble::{Fault, Trouble};

/// How long a port of USB 3 may train its connection, in thousandths of a second.
const TRAINING_TIME: u32 = 1_000;
/// How long the reset of a port may take, in thousandths of a second.
const RESET_TIME: u32 = 1_000;
/// How long a device rests after that. Section 7.1.7.5 of USB 2.0 asks for 10 ms.
const REST_AFTER_RESET: u32 = 50;
/// How long a device rests after it has got an address. Section 9.2.6.3 of USB 2.0 asks for 2 ms.
const REST_AFTER_ADDRESS: u32 = 10;

/// How many bytes an answer has at most, apart from a configuration. A hub describes itself with up to
/// 71.
const LONGEST_ANSWER: usize = 128;

/// The packets that a device has until it has said more (section 4.3 of xHCI 1.2).
const fn first_packet(speed: Speed) -> u16 {
    match speed {
        Speed::Low | Speed::Full => 8,
        Speed::High => 64,
        Speed::Super(_) => 512,
    }
}

/// What happens after a step.
enum Next {
    /// This step comes.
    Step(Step),
    /// The device works, or is left alone. Everything about that is noted already.
    Over,
}

impl<H: Hardware, C> Usb<H, C> {
    /// Goes on with the step of a device that is being made ready. Returns whether something has
    /// changed. Without a clock, everything stays as it is.
    pub(crate) fn prepare(
        &mut self,
        device: Device,
        preparing: Preparing,
        now: u64,
    ) -> Result<bool, Trouble> {
        let path = device.path;
        if !self.has_clock() {
            return Ok(false);
        }
        if self.is_over(preparing.timer, now) {
            // Without the further configurations, the time would perhaps have been enough.
            let is_forgiven = preparing.first.is_some();
            self.change_preparing(path, |preparing| preparing.is_forgiven |= is_forgiven);
            self.fail(path, Fault::Late);
            return Ok(true);
        }
        Ok(match preparing.step {
            // It can have been waiting for long. If somebody has exchanged it meanwhile, the new
            // one must stay for a while first.
            Step::LookAgain => match path.hub() {
                None => {
                    self.look_at_port(path.root())?;
                    true
                }
                Some((hub, port)) => {
                    let bit = 1 << port;
                    let mut has_asked = false;
                    self.change_hub(hub, |hub| {
                        if hub.unseen & bit == 0 && !hub.is_looking_at(port) {
                            hub.unseen |= bit;
                            has_asked = true;
                        }
                    });
                    has_asked
                }
            },
            Step::Train(timer) => {
                let is_late = self.is_over(timer, now);
                if is_late {
                    self.set_step(path, Step::ResetPort);
                }
                is_late
            }
            // The hub does it itself, as soon as it has time.
            Step::ResetPort if path.hub().is_some() => false,
            Step::ResetPort => {
                self.controller.reset_port(path.root());
                self.begin_reset(path);
                true
            }
            Step::PortReset(timer) => {
                let is_late = self.is_over(timer, now);
                if is_late {
                    self.fail(path, Fault::Port);
                }
                is_late
            }
            Step::RestAfterReset(timer) => self.go_on_after(path, timer, Step::TakeSlot, now),
            Step::RestAfterAddress(timer) => self.go_on_after(path, timer, Step::ReadStart, now),
            step => match self.place_of(&device).map(|place| place.work) {
                None | Some(Work::None) => self.begin_step(device, preparing, step),
                Some(Work::Order(_) | Work::Request) => false,
                Some(Work::Done(result)) => {
                    self.set_work(&device, Work::None);
                    self.end_step(device, preparing, step, result);
                    true
                }
            },
        })
    }

    /// Notes that the port of a device is being reset.
    pub(crate) fn begin_reset(&mut self, path: Path) {
        let timer = self.begin(RESET_TIME);
        self.set_step(path, Step::PortReset(timer));
        let is_usb3 = self.controller.is_usb3(path.root());
        self.change(path, |device| {
            device.is_on = !is_usb3;
            device.is_fresh = false;
        });
    }

    /// Goes to the next step if the device has rested long enough.
    fn go_on_after(&mut self, path: Path, timer: Timer, next: Step, now: u64) -> bool {
        let is_over = self.is_over(timer, now);
        if is_over {
            self.set_step(path, next);
        }
        is_over
    }

    /// Notes which step comes.
    fn set_step(&mut self, path: Path, step: Step) {
        self.change_preparing(path, |preparing| preparing.step = step);
    }

    /// Changes something about a device that is being made ready.
    fn change_preparing(&mut self, path: Path, change: impl FnOnce(&mut Preparing)) {
        self.change(path, |device| {
            if let State::Preparing(preparing) = &mut device.state {
                change(preparing);
            }
        });
    }

    /// Notes what a device is waiting for.
    pub(crate) fn set_work(&mut self, device: &Device, work: Work) {
        let place = device.place.and_then(|number| self.places.get_mut(number));
        if let Some(place) = place {
            place.work = work;
        }
    }

    /// Notes how the port of a device is that is being made ready.
    pub(crate) fn see_prepared(&mut self, path: Path, preparing: Preparing, look: Look) {
        match preparing.step {
            // Whoever has changed is forgotten already, so this is still the same device.
            Step::LookAgain => {
                let is_fresh = self.device(path).is_some_and(|device| device.is_fresh);
                if !is_fresh || !self.controller.is_usb3(path.root()) {
                    self.set_step(path, Step::ResetPort);
                } else if look.is_enabled {
                    self.rest_after_reset(path, look);
                } else {
                    let timer = self.begin(TRAINING_TIME);
                    self.set_step(path, Step::Train(timer));
                }
            }
            Step::Train(_) if look.is_enabled => self.rest_after_reset(path, look),
            Step::Train(_) | Step::ResetPort => {}
            Step::PortReset(_) if !look.is_reset_over => {}
            Step::PortReset(_) if !look.is_enabled => self.fail(path, Fault::Port),
            Step::PortReset(_) => self.rest_after_reset(path, look),
            // It has switched itself off after an error.
            _ if !look.is_enabled => self.fail(path, Fault::Port),
            _ => {}
        }
    }

    /// Lets a device rest whose port is on now, and has told how fast it is.
    fn rest_after_reset(&mut self, path: Path, look: Look) {
        let Some(speed) = look.speed else {
            self.fail(path, Fault::Speed);
            return;
        };
        let timer = self.begin(REST_AFTER_RESET);
        self.set_step(path, Step::RestAfterReset(timer));
        self.change(path, |device| {
            device.speed = speed;
            device.is_fresh = false;
        });
        self.change_preparing(path, |preparing| preparing.packet = first_packet(speed));
    }

    /// Returns what the controller must know about a device.
    pub(crate) fn facts(&self, device: &Device) -> Facts {
        let ports = self.controller.ports_with(device.path.root());
        let packet = match device.state {
            State::Preparing(preparing) => preparing.packet,
            _ => 0,
        };
        Facts {
            path: device.path,
            speed: ports.map_or(0, |ports| ports.speeds.number(device.speed)),
            packet,
            is_fast: device.speed == Speed::High,
        }
    }

    /// Returns the fast hub that talks to a slow device (section 4.3.3 of xHCI 1.2). That is the
    /// nearest fast one, because those behind it are as slow as the device.
    fn translator(&self, device: &Device) -> Option<Translator> {
        if matches!(device.speed, Speed::High | Speed::Super(_)) {
            return None;
        }
        let mut path = device.path;
        while let Some((hub, port)) = path.hub() {
            let device = self.device(hub)?;
            if device.speed == Speed::High {
                let slot = self.place_of(device)?.slot;
                return Some(Translator { hub, slot, port });
            }
            path = hub;
        }
        None
    }

    /// Begins with a step, which is a command or a request. Returns whether that was possible.
    fn begin_step(&mut self, device: Device, preparing: Preparing, step: Step) -> bool {
        let configuration = preparing.plan.map_or(0, |plan| plan.configuration);
        let kind = preparing.plan.map(|plan| plan.kind);
        let interface = match kind {
            Some(Kind::Keyboard(interface, _)) => interface,
            _ => 0,
        };
        let request = match step {
            Step::TakeSlot => return self.take_place(&device),
            Step::SetAddress => return self.order(&device, Order::SetAddress),
            Step::SetPacketSize => return self.order(&device, Order::SetPacketSize),
            Step::AddEndpoints | Step::AddHub => {
                let (reporter, pair) = match kind {
                    Some(Kind::Keyboard(_, endpoint)) => (Some((endpoint, None)), None),
                    Some(Kind::Hub(endpoint, facts)) => (Some((endpoint, facts)), None),
                    Some(Kind::Stick(pair)) => (None, Some(pair)),
                    None => (None, None),
                };
                let place = device.place.and_then(|number| self.places.get_mut(number));
                if let Some(place) = place {
                    place.set_endpoints(reporter, pair);
                }
                return self.order(&device, Order::AddEndpoints);
            }
            Step::ReadStart => Request::describe(DEVICE, 0, START_SIZE),
            Step::ReadDevice => Request::describe(DEVICE, 0, DEVICE_SIZE),
            Step::ReadHead(index) => Request::describe(CONFIGURATION, index, HEAD_SIZE),
            Step::ReadConfiguration(index, size) => {
                Request::describe(CONFIGURATION, index, self.room_for(size))
            }
            Step::Choose => Request::choose(configuration),
            Step::ReadHub => Request::describe_hub(),
            Step::BootProtocol => Request::boot_protocol(interface),
            Step::OnlyChanges => Request::only_changes(interface),
            // These wait for something else.
            Step::LookAgain
            | Step::Train(_)
            | Step::ResetPort
            | Step::PortReset(_)
            | Step::RestAfterReset(_)
            | Step::RestAfterAddress(_) => return false,
        };
        let is_idle = self
            .place_of(&device)
            .is_some_and(|place| place.control.is_idle());
        if let Some(number) = device.place
            && is_idle
        {
            if let Step::ReadConfiguration(..) = step {
                self.ask_for_configuration(number, request);
            } else {
                self.send_request(number, request);
            }
            return true;
        }
        false
    }

    /// Gives a device a free place, and orders a slot for it.
    fn take_place(&mut self, device: &Device) -> bool {
        let translator = self.translator(device);
        // Each device gets another place than the last one, so also other addresses. If the
        // controller sends a late event for the last one, it names none of the new ones.
        let count = self.places.len();
        let mut numbers = (self.next_place..count).chain(0..self.next_place);
        let is_free = |number: &usize| {
            let place = self.places.get(*number);
            place.is_some_and(|place| place.usage == PlaceUse::Free)
        };
        let Some(number) = numbers.find(is_free) else {
            return false;
        };
        let Some(place) = self.places.get_mut(number) else {
            return false;
        };
        self.next_place = (number + 1) % count;
        place.take(&self.ram, translator);
        place.work = Work::Order(Order::TakeSlot);
        self.change(device.path, |device| device.place = Some(number));
        true
    }

    /// Orders a command for a device.
    fn order(&mut self, device: &Device, order: Order) -> bool {
        self.set_work(device, Work::Order(order));
        true
    }

    /// Reads how a step has ended, and chooses what comes next.
    fn end_step(
        &mut self,
        device: Device,
        preparing: Preparing,
        step: Step,
        result: Result<u32, Fault>,
    ) {
        let length = match (step, result) {
            // A keyboard may refuse that.
            (Step::OnlyChanges, Err(Fault::Refused)) => 0,
            (step, Err(_)) if step.is_further() => {
                self.skip_rest(device.path);
                return;
            }
            (_, Err(fault)) => {
                self.fail(device.path, fault);
                return;
            }
            (_, Ok(length)) => length,
        };
        match self.read_step(device, preparing, step, length) {
            Some(Next::Step(step)) => self.set_step(device.path, step),
            Some(Next::Over) => {}
            None if step.is_further() => self.skip_rest(device.path),
            None => self.fail(device.path, Fault::Senseless),
        }
    }

    /// Goes on without the further configurations of a device, because one of them could not be read.
    fn skip_rest(&mut self, path: Path) {
        self.change(path, |device| device.skips_rest = true);
        self.change_preparing(path, |preparing| preparing.is_forgiven = true);
        let Some(device) = self.device(path).copied() else {
            return;
        };
        let State::Preparing(Preparing {
            first: Some(first), ..
        }) = device.state
        else {
            return;
        };
        if let Some(Next::Step(step)) = self.plan(&device, first) {
            self.set_step(path, step);
        }
    }

    /// Copies the configuration that has come, which has so many bytes.
    fn configuration(&self, length: usize) -> Vec<u8> {
        let mut bytes = vec![0; length.min(MOST.into())];
        self.ram.copy(CONFIGURATIONS, 0, &mut bytes);
        bytes
    }

    /// Reads what a step has brought. Returns `None` if that makes no sense.
    fn read_step(
        &mut self,
        device: Device,
        preparing: Preparing,
        step: Step,
        length: u32,
    ) -> Option<Next> {
        let path = device.path;
        let length = usize::try_from(length).ok()?;
        if let Step::ReadConfiguration(index, _) = step {
            let bytes = self.configuration(length);
            let new = Configuration::read(&bytes, device.names.class, device.speed)?;
            // The first one says how the device is used. The others only say what else it can be.
            let first = preparing.first.map_or(new, |first| Configuration {
                doubt: first.doubt.max(new.doubt),
                ..first
            });
            let next = index.saturating_add(1);
            let count = device.names.configurations.min(MOST_CONFIGURATIONS);
            if next < count && !device.skips_rest {
                self.change_preparing(path, |preparing| preparing.first = Some(first));
                return Some(Next::Step(Step::ReadHead(next)));
            }
            return self.plan(&device, first);
        }
        let mut answer = [0; LONGEST_ANSWER];
        let (answer, _) = answer.split_at_mut_checked(length)?;
        self.place_of(&device)?.answer(&self.ram, answer);
        Some(Next::Step(match step {
            Step::LookAgain
            | Step::Train(_)
            | Step::ResetPort
            | Step::PortReset(_)
            | Step::RestAfterReset(_) => Step::TakeSlot,
            Step::TakeSlot => Step::SetAddress,
            Step::SetAddress => Step::RestAfterAddress(self.begin(REST_AFTER_ADDRESS)),
            Step::RestAfterAddress(_) => Step::ReadStart,
            Step::ReadStart => {
                let packet = packet_size(answer, device.speed)?;
                self.change_preparing(path, |preparing| preparing.packet = packet);
                if packet == preparing.packet {
                    Step::ReadDevice
                } else {
                    Step::SetPacketSize
                }
            }
            Step::SetPacketSize => Step::ReadDevice,
            Step::ReadDevice => {
                let names = Names::read(answer)?;
                if names.is_hub() && matches!(device.speed, Speed::Super(_)) {
                    // Its other half does the work.
                    self.switch_link_off(path.root());
                    return Some(Next::Over);
                }
                self.change(path, |device| device.names = names);
                if names.is_hub() && path.hub().is_none() {
                    self.see_hub(path.root());
                }
                Step::ReadHead(0)
            }
            Step::ReadHead(index) => Step::ReadConfiguration(index, total_size(answer)?),
            // This was read above.
            Step::ReadConfiguration(..) => return None,
            Step::AddEndpoints => Step::Choose,
            Step::Choose => match preparing.plan?.kind {
                Kind::Keyboard(..) => Step::BootProtocol,
                Kind::Hub(..) => Step::ReadHub,
                Kind::Stick(_) => {
                    self.finish(&device, State::Stick(Stick { owner: None }));
                    let names = device.names;
                    self.write(
                        path,
                        false,
                        format_args!("a stick, {:04x}:{:04x}", names.maker, names.model),
                    );
                    return Some(Next::Over);
                }
            },
            Step::ReadHub => {
                let facts = HubFacts::read(answer)?;
                self.change_preparing(path, |preparing| {
                    if let Some(plan) = &mut preparing.plan
                        && let Kind::Hub(_, known) = &mut plan.kind
                    {
                        *known = Some(facts);
                    }
                });
                Step::AddHub
            }
            Step::AddHub => {
                let Kind::Hub(endpoint, Some(facts)) = preparing.plan?.kind else {
                    return None;
                };
                self.finish(&device, hub(endpoint, facts));
                if facts.ports > LAST_PORT {
                    self.change(path, |device| device.doubt = Some(Doubt::Ports));
                }
                let names = device.names;
                self.write(
                    path,
                    false,
                    format_args!(
                        "a hub with {} ports, {:04x}:{:04x}",
                        facts.ports, names.maker, names.model
                    ),
                );
                return Some(Next::Over);
            }
            Step::BootProtocol => Step::OnlyChanges,
            Step::OnlyChanges => {
                let Kind::Keyboard(_, endpoint) = preparing.plan?.kind else {
                    return None;
                };
                let keyboard = Keyboard {
                    endpoint,
                    keys: Keys::default(),
                    errors: 0,
                };
                self.finish(&device, State::Keyboard(keyboard));
                let names = device.names;
                self.write(
                    path,
                    false,
                    format_args!("a keyboard, {:04x}:{:04x}", names.maker, names.model),
                );
                return Some(Next::Over);
            }
        }))
    }

    /// Notes that a device works.
    fn finish(&mut self, device: &Device, state: State) {
        self.change(device.path, |device| {
            device.state = state;
            device.failures = 0;
            device.is_known = true;
        });
    }

    /// Decides what happens with a device that has said what it is.
    fn plan(&mut self, device: &Device, configuration: Configuration) -> Option<Next> {
        let path = device.path;
        let names = device.names;
        let doubt = match configuration.usage {
            Use::Stick(_) => Some(Doubt::Stick),
            // A hub is one even if its configuration is of no use.
            _ if names.is_hub() => Some(Doubt::Hub),
            _ if names.configurations > 1 && device.skips_rest => {
                // What the driver has found out in an earlier attempt still counts.
                let known = match device.doubt {
                    Some(Doubt::Silent) => Some(Doubt::Failed),
                    known => known,
                };
                configuration.doubt.max(known)
            }
            _ if names.configurations > MOST_CONFIGURATIONS => {
                configuration.doubt.max(Some(Doubt::Many))
            }
            _ => configuration.doubt,
        };
        self.change(path, |device| device.doubt = doubt);
        let kind = match configuration.usage {
            Use::Keyboard {
                interface,
                endpoint,
            } => Kind::Keyboard(interface, endpoint),
            Use::Stick(pair) => Kind::Stick(pair),
            // Whatever is behind more than 5 hubs is ignored. So the sixth one is of no use.
            Use::Hub(endpoint) if path.has_room_behind() => Kind::Hub(endpoint, None),
            Use::Hub(_) | Use::Nothing { .. } => {
                let class = match configuration.usage {
                    Use::Nothing { class } if names.class == 0 => class,
                    _ => names.class,
                };
                self.put_away(path, State::Ignored(false));
                self.change(path, |device| device.is_known = false);
                self.write(
                    path,
                    false,
                    format_args!(
                        "Hyle cannot use this device, {:04x}:{:04x}, class {class}",
                        names.maker, names.model
                    ),
                );
                return Some(Next::Over);
            }
        };
        if self.count_in_use() >= MOST_IN_USE {
            self.put_away(path, State::Ignored(true));
            self.change(path, |device| device.is_known = false);
            let text = format_args!("there are {MOST_IN_USE} keyboards, hubs and sticks already");
            self.write(path, true, text);
            return Some(Next::Over);
        }
        let plan = Plan {
            configuration: configuration.number,
            kind,
        };
        self.change_preparing(path, |preparing| preparing.plan = Some(plan));
        // A hub must describe itself before the controller can hear of it, because it takes the
        // number of the ports only once (section 4.5.2). And it does that only after it has begun
        // to use its configuration (section 11.24.2.5 of USB 2.0).
        Some(Next::Step(if let Kind::Hub(..) = kind {
            Step::Choose
        } else {
            Step::AddEndpoints
        }))
    }
}

/// Returns a hub that begins to work now. All its ports need power.
fn hub(endpoint: Endpoint, facts: HubFacts) -> State {
    let ports = (1..=facts.ports.min(LAST_PORT)).fold(0, |ports, port| ports | 1 << port);
    State::Hub(Hub {
        endpoint,
        power_time: facts.power_time,
        ports,
        without_power: ports,
        powered: 0,
        power_timer: None,
        unseen: 0,
        seen: None,
        question: None,
        errors: 0,
        failures: 0,
    })
}
