use core::fmt::{
	self,
	Write,
};
use core::panic::PanicInfo;

use crate::shared::{
	IrqMutex,
	outb,
};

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

const BUFFER_SIZE: usize = 4096;

struct OutputBuffer {
	data: [u8; BUFFER_SIZE],
	len: usize,
}

static OUTPUT: IrqMutex<OutputBuffer> = IrqMutex::new(OutputBuffer {
	data: [0; BUFFER_SIZE],
	len: 0,
});

struct Capture;

impl Write for Capture {
	fn write_str(&mut self, s: &str) -> fmt::Result {
		// Formatting can panic, so lock only while copying the formatted bytes.
		let mut output = OUTPUT.lock();
		let start = output.len;
		let count = s.len().min(BUFFER_SIZE - start);
		output.data[start..start + count].copy_from_slice(&s.as_bytes()[..count]);
		output.len += count;
		Ok(())
	}
}

pub(crate) trait Testable {
	fn run(&self);
}

impl<T: Fn()> Testable for T {
	fn run(&self) {
		OUTPUT.lock().len = 0;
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
	writeln!(Console, "FAILED").unwrap();
	{
		let output = OUTPUT.lock();
		let bytes = &output.data[..output.len];
		if !bytes.is_empty() {
			writeln!(Console, "\n---- Begin captured test output ----").unwrap();
			for &byte in bytes {
				unsafe { outb(0xe9, byte) };
			}
			if !bytes.ends_with(b"\n") {
				writeln!(Console).unwrap();
			}
			writeln!(Console, "---- End captured test output ----\n").unwrap();
		}
	}
	writeln!(Console, "{info}").unwrap();
	exit(0x11)
}

fn exit(code: u8) -> ! {
	// isa-debug-exit returns (code << 1) | 1 to the host.
	unsafe { outb(0xf4, code) };
	loop {
		core::hint::spin_loop();
	}
}

pub fn _serial_print(args: fmt::Arguments) {
	Capture.write_fmt(args).unwrap();
}
