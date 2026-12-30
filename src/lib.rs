//! A minimal 32-bit x86 kernel library

#![no_std]
#![no_main]
#![cfg_attr(test, feature(custom_test_frameworks))]
#![cfg_attr(test, test_runner(crate::testing::run))]
#![cfg_attr(test, reexport_test_harness_main = "test_main")]
#![feature(abi_x86_interrupt)]
#![feature(const_cmp)]
#![feature(const_trait_impl)]
#![feature(const_convert)]
#![warn(missing_docs)]
#![allow(clippy::tabs_in_doc_comments)]
#![allow(dead_code)]

mod allocator;
mod gdt;
mod idt;
mod keyboard;
mod macros;
mod paging;
mod pic;
mod shared;
mod shell;
#[cfg(test)]
mod testing;
mod vga;

use crate::allocator::init_virtual_allocator;
pub use crate::gdt::dump::dump_kernel_stack;
use crate::idt::interrupts::enable_hardware_interrupts;
pub use crate::idt::interrupts::without_interrupts;
use crate::paging::page_directory::enable_paging;
use crate::paging::{
	GRUB_MULTIBOOT_MAGIC,
	MultibootInfo,
	init_physical_memory,
	init_virtual_memory,
};
pub use crate::shell::shell_loop;
#[cfg(test)]
use crate::testing::_serial_print as _print;
#[cfg(not(test))]
use crate::vga::_print;

pub extern crate alloc;

// TODO: add options to asm!() calls (for better compiler optimizations)

/// Initializes the kernel systems
pub fn init(magic_number: u32, multiboot_info_ptr: u32) {
	// validates magic_number
	assert_eq!(magic_number, GRUB_MULTIBOOT_MAGIC, "invalid magic number");

	gdt::init_gdt();
	pic::init_pics();

	// Safety: GDT is initialized
	unsafe { idt::init_idt() };

	let multiboot_info_ptr = unsafe { &*(multiboot_info_ptr as *const MultibootInfo) };
	init_physical_memory(multiboot_info_ptr);

	// Safety: physical memory is initialized
	let directory_phys_addr = unsafe { init_virtual_memory() };

	unsafe {
		enable_paging(directory_phys_addr);
	}

	init_virtual_allocator();

	// enables CPU hardware interrupts (e.g. keyboard keys)
	enable_hardware_interrupts();
}

#[cfg(not(test))]
#[panic_handler]
pub fn panic(info: &core::panic::PanicInfo) -> ! {
	println!("{info}");

	loop {
		crate::idt::interrupts::disable_hardware_interrupts();
		unsafe {
			core::arch::asm!("hlt");
		}
	}
}
