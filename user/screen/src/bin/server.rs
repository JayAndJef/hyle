//! The program around the [screen server](screen). It needs a start page with the setting
//! `screen`, which can also have `font` and `colours`. It needs the permission to use the memory
//! of that screen, and those to offer `screen` and to connect to `keyboard` and `log`. It ends only if something goes wrong, and writes the reason
//! to the log.
//!
//! Its code is 1 if the root program has refused something, 2 if there is no screen that it can
//! use, 101 for a panic, and 102 for a wrong start page.
#![no_std]
#![no_main]

use core::convert::Infallible;

use protocol::memory::DeviceAccess;
use protocol::screen::SERVICE;
use protocol::start_page::Words;
use protocol::{Error, Failure, Name, keyboard};
use runtime::calls::SystemCalls;
use runtime::clients::Clients;
use runtime::command::Command;
use runtime::server::{Loop, Slots};
use runtime::slots::FreeSlots;
use screen::{CLIENTS, Colours, Font, KeyboardLink, Layout, ScreenServer, Settings};

runtime::command!(main);

/// Serves, and returns a code if that is not possible any more.
fn main(command: &'static Command, words: Words<'static>) -> u64 {
    let settings = Settings::read(words, |ignored| {
        runtime::println!("WARN screen: {ignored}");
    });
    let Some(screen) = settings.screen else {
        runtime::println!("ERROR screen: the setting `screen` is missing");
        return 2;
    };
    let layout = match Layout::new(screen, settings.font) {
        Ok(layout) => layout,
        Err(reason) => {
            runtime::println!("ERROR screen: it cannot use this screen: {reason}");
            return 2;
        }
    };
    if settings.font.is_some_and(|font| font != layout.font()) {
        runtime::println!("WARN screen: not a single character of this font fits");
    }
    let Err(failure) = serve(command, layout, settings.colours);
    runtime::println!("ERROR screen: {failure:?}");
    1
}

/// Makes what the server needs, and receives requests until it fails. Returns the reason.
fn serve(
    command: &'static Command,
    layout: Layout,
    colours: Colours,
) -> Result<Infallible, Failure> {
    let root = *command.root();
    let mut slots = FreeSlots::new();
    let notification = root.make_notification(&mut slots)?;
    let reply = root.make_reply(&mut slots)?;
    let target = slots.take().ok_or(Error::LimitReached)?;
    let mut listeners = [target; CLIENTS];
    for listener in &mut listeners {
        *listener = slots.take().ok_or(Error::LimitReached)?;
    }

    let clients = Clients::new(root, notification)?;
    let name = Name::new(keyboard::SERVICE).ok_or(Error::NotFound)?;
    let keyboard = KeyboardLink::new(command.link(name)?, notification);
    if let Err(failure) = keyboard.listen() {
        runtime::println!("WARN screen: there are no keys: {failure:?}");
    }
    let pixels = root.map_device(layout.range(), DeviceAccess::Combine)?;
    // The files of the font are a part of this program, and its tests have read them.
    let font = Font::new(layout.font()).ok_or(Error::NotFound)?;
    let mut server =
        ScreenServer::new(clients, listeners, layout, font, colours, pixels, keyboard)?;

    // From here on, clients can send requests. So this comes last.
    let name = Name::new(SERVICE).ok_or(Error::NotFound)?;
    let endpoint = root.offer(name, &mut slots)?;
    let slots = Slots {
        endpoint,
        // It answers every request at once, so one Reply is enough.
        replies: [reply],
        notification: Some(notification),
        // For the Notifications of the clients.
        target: Some(target),
    };
    Loop::new(slots).run(&mut server, &mut SystemCalls);
    // The Endpoint is gone, which happens only if the root program takes it back.
    Err(Error::Gone.into())
}
