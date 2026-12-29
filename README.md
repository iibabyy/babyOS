# babyOS

A small `#![no_std]` x86 (i386) kernel written in Rust. It boots
via GRUB (multiboot), and runs under QEMU.

## Requirements

- Docker
- Qemu (`qemu-system-i386` command)

## Quick start

```sh
make # Builds the iso, then runs Qemu
```

## Layout

- `src/kernel.rs` — normal kernel entry point
- `src/lib.rs` — kernel initialization and panic handler
- `src/testing.rs` — test entry point, runner and panic handler
- `src/allocator/` and `src/paging/` — heap and memory management
- `src/vga/` — VGA text output
- `src/idt/` — IDT and exception handlers
- `tools/build/` — boot stubs, linker script, target spec, GRUB config
