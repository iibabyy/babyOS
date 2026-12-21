//! Unit tests for the kernel code that doesn't touch the hardware
//!
//! We include the kernel files with `#[path]`, at the same module paths as in the kernel, and stub
//! what they import from the rest of the kernel.
//!
//! The kernel's `.cargo/config.toml` builds for a custom target, so we run the tests from outside
//! the repository (cf. `run.sh`). Under Miri, they also catch undefined behavior, on i686 like the
//! kernel.

#![cfg(test)]

#[path = "../../../src/allocator"]
mod allocator {
	#![allow(dead_code)]

	pub mod heap;
	pub mod linked_list;
	pub mod virtual_break;
}

mod paging {
	pub mod pmm {
		pub const FRAME_SIZE: usize = 4096;
	}
}

mod tests;
