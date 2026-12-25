//! What a driver needs whose device reads and writes RAM.

use orders::failure;
use protocol::Error;
use protocol::memory::{DeviceAccess, DeviceAddress, DeviceRange, Pages};

use crate::Helper;

/// The size of a Page in bytes.
const PAGE: u64 = 4096;

impl Helper {
    /// Asks for two ranges, writes to every Page of them, and gives one back.
    pub fn use_device_pages(&mut self) {
        let root = self.root;
        let before = root.usage().unwrap().used;
        let [four, one] = [4, 1].map(|count| root.device_pages(Pages::new(count).unwrap()));
        let (four, one) = (four.unwrap(), one.unwrap());
        assert!(root.usage().unwrap().used >= before + 5);
        assert_eq!(
            (four.size(), one.size()),
            (4 * PAGE as usize, PAGE as usize)
        );
        let [first, last] = [four.device().get(), one.device().get()];
        assert!(first % PAGE == 0 && last % PAGE == 0);
        assert!(!(first..first + 4 * PAGE).contains(&last), "they overlap");

        for (memory, pages) in [(&four, 4), (&one, 1)] {
            for page in 0..pages {
                // The second program gets the RAM that the first one has written to.
                for place in [page * PAGE, page * PAGE + PAGE - 8] {
                    assert_eq!(memory.read_word::<u64>(place), Ok(0));
                    assert_eq!(memory.write_word(place, u64::MAX), Ok(()));
                    assert_eq!(memory.read_word::<u64>(place), Ok(u64::MAX));
                }
            }
        }
        root.unmap_device_pages(four).unwrap();
        assert_eq!(one.read_word::<u64>(0), Ok(u64::MAX));
    }

    /// Reads who has made the first PCI device. In QEMU, that is always Intel.
    pub fn read_pci(&mut self, address: u64) {
        let root = self.root;
        let page = |number: u64| {
            let address = DeviceAddress::new(address + number * PAGE).unwrap();
            DeviceRange::new(address, 1).unwrap()
        };
        let settings = root.map_device(page(0), DeviceAccess::Registers).unwrap();
        assert_eq!(settings.read_register::<u16>(0), Ok(0x8086));
        // `init` has permitted only the first bus.
        let next = root.map_device(page(256), DeviceAccess::Registers);
        assert_eq!(next.unwrap_err(), failure(Error::NotAllowed));
        let refused = root.device_pages(Pages::new(1).unwrap());
        assert_eq!(refused.unwrap_err(), failure(Error::NotAllowed));
    }
}
