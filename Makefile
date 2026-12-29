BINARY_NAME		 ?= baby
BUILD_DIR        ?= build
TARGET_NAME      ?= x86-target
CARGO_TARGET_DIR ?= target
TARGET_DIR       ?= $(CARGO_TARGET_DIR)/$(TARGET_NAME)/debug
KERNEL           ?= $(TARGET_DIR)/$(BINARY_NAME)
ISO_DIR          ?= $(BUILD_DIR)/isodir
ISO              ?= $(BUILD_DIR)/$(BINARY_NAME).iso
GRUBCFG          ?= tools/build/grub.cfg
QEMU             ?= qemu-system-i386
QEMU_FLAGS		 := -cdrom $(ISO) -m 512M
BUILD_FLAGS      := -Zjson-target-spec

.PHONY: all
all: run

# Boots the generated ISO image using QEMU
.PHONY: run
run: iso
	$(QEMU) $(QEMU_FLAGS)

debug: iso
	$(QEMU) $(QEMU_FLAGS) -s -S -d int

# Rebuild the shared toolchain image only when missing or its inputs change.
IMAGE_STAMP := $(BUILD_DIR)/.dev-image
$(IMAGE_STAMP): Dockerfile docker-compose.yml rust-toolchain.toml
	mkdir -p $(BUILD_DIR)
	docker compose build dev
	touch $@

# Build the ISO using a one-shot Docker container
.PHONY: iso
iso: $(IMAGE_STAMP)
	docker compose run --rm dev

# Internal native ISO build target (used inside the container)
.PHONY: build-iso
build-iso: $(ISO)

# Let Cargo check for changes, including manifest and toolchain updates.
.PHONY: FORCE
FORCE:

$(KERNEL): FORCE
	mkdir -p $(BUILD_DIR)
	cargo build $(BUILD_FLAGS)

# Constructs the GRUB filesystem structure and generates the bootable ISO image
$(ISO): $(KERNEL) $(GRUBCFG)
	rm -rf $(ISO_DIR)
	mkdir -p $(ISO_DIR)/boot/grub
	cp $(KERNEL) $(ISO_DIR)/boot/babyOS
	cp $(GRUBCFG) $(ISO_DIR)/boot/grub/grub.cfg
	grub-file --is-x86-multiboot $(ISO_DIR)/boot/babyOS
	grub-mkrescue -o $(ISO) $(ISO_DIR)

# Stop and remove the dev container (volumes are preserved)
.PHONY: down
down:
	docker compose down

# Wipe persistent caches (toolchain + cargo target) and docker compose cache. Forces a cold rebuild.
.PHONY: docker-clean
docker-clean:
	rm -f $(IMAGE_STAMP)
	docker compose down -v --remove-orphans --rmi local
	podman image prune --build-cache -f
	docker builder prune -f
	podman image prune -f
	docker image prune -f

# Build the test kernel in Docker and boot it with the host's QEMU.
.PHONY: test
test: $(IMAGE_STAMP)
	docker compose run --rm -T -e TEST_KERNEL_OUT=$(BUILD_DIR)/test-kernel dev cargo test --lib
	QEMU="$(QEMU)" sh tools/run-tests.sh $(BUILD_DIR)/test-kernel

# Cleans up the project: wipes Docker caches/volumes, the build directory, and cargo artifacts
.PHONY: clean
clean: docker-clean
	rm -rf $(BUILD_DIR)
	rm -rf target

# Cold restart: wipe persistent caches (named volumes) then do a fresh ISO build
.PHONY: re
re: clean run
