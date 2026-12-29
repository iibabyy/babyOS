use core::fmt::{
	self,
	Write,
};
use core::panic::PanicInfo;

use crate::shared::outb;

#[unsafe(no_mangle)]
extern "C" fn _entrypoint(magic: u32, info: u32) -> ! {
	crate::init(magic, info);
	crate::test_main();
	exit(0x10)
}

// QEMU's debug console forwards each byte to host stdout.
struct Console;

impl Write for Console {
	fn write_str(&mut self, s: &str) -> fmt::Result {
		for byte in s.bytes() {
			unsafe { outb(0xe9, byte) };
		}
		Ok(())
	}
}

pub(crate) trait Testable {
	fn run(&self);
}

impl<T: Fn()> Testable for T {
	fn run(&self) {
		write!(Console, "{} ... ", core::any::type_name::<T>()).unwrap();
		self();
		writeln!(Console, "ok").unwrap();
	}
}

pub(crate) fn run(tests: &[&dyn Testable]) {
	writeln!(Console, "Running {} tests", tests.len()).unwrap();
	for test in tests {
		test.run();
	}
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
	writeln!(Console, "FAILED\n{info}").unwrap();
	exit(0x11)
}

fn exit(code: u8) -> ! {
	// isa-debug-exit returns (code << 1) | 1 to the host.
	unsafe { outb(0xf4, code) };
	loop {
		core::hint::spin_loop();
	}
}
