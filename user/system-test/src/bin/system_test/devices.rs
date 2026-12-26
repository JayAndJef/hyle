//! RAM for devices, and where the PCI devices are.

use orders::{LIMIT, Order, failure};
use protocol::Error;
use protocol::memory::DeviceRange;
use protocol::pci::Place;

use crate::{HELPER, Init, passed};

/// The place of the bridge between the processor and the first bus. Every computer has it, and it
/// needs no driver. An IOMMU of Intel may refuse places without a device.
const HOST_BRIDGE: Place = Place(0);

impl Init {
    /// Lets two drivers use RAM for a device, one after the other.
    pub fn lend_to_devices(&mut self) {
        let root = self.root;
        let not_found = Err(failure(Error::NotFound));
        for _ in 0..2 {
            let before = self.free_ram();
            let loaded = self.load(self.helper, LIMIT, HELPER, &[]).unwrap();
            let driver = loaded.program;
            assert_eq!(root.device_is_off(driver), not_found);
            let is_limited = root.give_device(driver, HOST_BRIDGE).unwrap();
            let order = Order::UseDevicePages.encode();
            assert_eq!(root.begin(driver, loaded.start, order), Ok(()));
            let too_early = root.device_is_off(driver);
            assert_eq!(too_early, Err(failure(Error::NotAllowed)));
            self.expect(driver, 0);
            let meanwhile = self.free_ram();
            if is_limited {
                // The device cannot reach them any more.
                assert_eq!(meanwhile, before);
                assert_eq!(root.device_is_off(driver), Ok(0));
            } else {
                // Nobody else gets these 5 Pages, because the device could still write to them.
                assert!(meanwhile + 5 <= before, "{before} before, {meanwhile} now");
                assert_eq!(root.device_is_off(driver), Ok(5));
            }
            assert_eq!(self.free_ram(), before);
            assert_eq!(root.device_is_off(driver), not_found);
        }
        passed!("the RAM of a device is free only when the device cannot write to it any more");
    }

    /// Lets a program read the settings of the first PCI device.
    pub fn find_pci(&mut self) {
        let root = self.root;
        let area = root.pci_area().unwrap().unwrap();
        // The settings of one bus.
        let bus = DeviceRange::new(area.address, 256).unwrap();
        let loaded = self.load(self.helper, LIMIT, HELPER, &[]).unwrap();
        assert_eq!(root.give_memory(loaded.program, bus), Ok(()));
        let order = Order::ReadPci(area.address.get()).encode();
        assert_eq!(root.begin(loaded.program, loaded.start, order), Ok(()));
        self.expect(loaded.program, 0);
        let count = area.bus_count;
        passed!(
            "the firmware says where the settings of {count} PCI buses are, and they are there"
        );
    }
}
