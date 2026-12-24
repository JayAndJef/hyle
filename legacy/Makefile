# Nuke built-in rules and variables
MAKEFLAGS += -rR
.SUFFIXES:

# Detect architecture and conditionally enable KVM for x86_64
override ARCH := $(shell uname -m)
override KVM_FLAGS := $(if $(filter-out x86_64,$(ARCH)),,-enable-kvm -cpu host,+x2apic -machine q35,accel=kvm)

override QEMUFLAGS := -M q35 -m 2G -serial stdio -no-reboot -no-shutdown -smp 2 $(KVM_FLAGS)

override NVME_IMG := nvme-disk.img
override NVME_SIZE := 4G

override IMAGE_NAME := locos

# v9.x-binary, pinned so the build does not change underneath us.
override LIMINE_COMMIT := ee5d29cd0a8034612dcd1df3f00052480db785c5

override BUILD_DIR := build
override INPUT := kernel.elf

.PHONY: all
all: $(IMAGE_NAME).iso

.PHONY: run
run: $(IMAGE_NAME).iso $(NVME_IMG)
	qemu-system-x86_64 \
		-cdrom $(IMAGE_NAME).iso \
		-drive file=$(NVME_IMG),if=none,format=raw,id=nvme0 \
		-device nvme,serial=deadbeef,drive=nvme0 \
		$(QEMUFLAGS)

.PHONY: test
test: $(IMAGE_NAME)-test.iso $(NVME_IMG)
	@qemu-system-x86_64 \
		-cdrom $(IMAGE_NAME)-test.iso \
		-drive file=$(NVME_IMG),if=none,format=raw,id=nvme0 \
		-device nvme,serial=deadbeef,drive=nvme0 \
		-device isa-debug-exit,iobase=0xf4,iosize=0x04 \
		-display none \
		$(QEMUFLAGS); \
	EXIT_CODE=$$?; \
	if [ $$EXIT_CODE -eq 33 ]; then \
		echo "all tests passed!"; \
		exit 0; \
	else \
		echo "not all tests passed :("; \
		exit $$EXIT_CODE; \
	fi


$(NVME_IMG):
	qemu-img create -f raw $@ $(NVME_SIZE)

limine/limine:
	rm -rf limine
	git init -q limine
	git -C limine fetch -q --depth=1 https://github.com/limine-bootloader/limine.git $(LIMINE_COMMIT)
	git -C limine checkout -q FETCH_HEAD
	$(MAKE) -C limine

.PHONY: kernel
kernel:
	$(MAKE) -C kernel

.PHONY: kernel-test
kernel-test:
	$(MAKE) -C kernel test

$(IMAGE_NAME).iso: limine/limine kernel
	rm -rf iso_root
	mkdir -p iso_root/boot
	cp -v $(BUILD_DIR)/$(INPUT) iso_root/boot/
	mkdir -p iso_root/boot/limine
	cp -v limine.conf iso_root/boot/limine/
	mkdir -p iso_root/EFI/BOOT
	cp -v limine/limine-bios.sys limine/limine-bios-cd.bin limine/limine-uefi-cd.bin iso_root/boot/limine/
	cp -v limine/BOOTX64.EFI iso_root/EFI/BOOT/
	cp -v limine/BOOTIA32.EFI iso_root/EFI/BOOT/
	xorriso -as mkisofs -b boot/limine/limine-bios-cd.bin \
		-no-emul-boot -boot-load-size 4 -boot-info-table \
		--efi-boot boot/limine/limine-uefi-cd.bin \
		-efi-boot-part --efi-boot-image --protective-msdos-label \
		iso_root -o $(IMAGE_NAME).iso
	./limine/limine bios-install $(IMAGE_NAME).iso
	rm -rf iso_root

$(IMAGE_NAME)-test.iso: limine/limine kernel-test
	rm -rf iso_root_test
	mkdir -p iso_root_test/boot
	cp -v $(BUILD_DIR)/kernel-test.elf iso_root_test/boot/kernel.elf
	mkdir -p iso_root_test/boot/limine
	cp -v limine.conf iso_root_test/boot/limine/
	mkdir -p iso_root_test/EFI/BOOT
	cp -v limine/limine-bios.sys limine/limine-bios-cd.bin limine/limine-uefi-cd.bin iso_root_test/boot/limine/
	cp -v limine/BOOTX64.EFI iso_root_test/EFI/BOOT/
	cp -v limine/BOOTIA32.EFI iso_root_test/EFI/BOOT/
	xorriso -as mkisofs -b boot/limine/limine-bios-cd.bin \
		-no-emul-boot -boot-load-size 4 -boot-info-table \
		--efi-boot boot/limine/limine-uefi-cd.bin \
		-efi-boot-part --efi-boot-image --protective-msdos-label \
		iso_root_test -o $(IMAGE_NAME)-test.iso
	./limine/limine bios-install $(IMAGE_NAME)-test.iso
	rm -rf iso_root_test

.PHONY: clean
clean:
	$(MAKE) -C kernel clean
	rm -rf iso_root iso_root_test $(IMAGE_NAME).iso $(IMAGE_NAME)-test.iso

.PHONY: clean-nvme
clean-nvme:
	rm -f $(NVME_IMG)

.PHONY: distclean
distclean: clean clean-nvme
	$(MAKE) -C kernel distclean
	rm -rf limine
