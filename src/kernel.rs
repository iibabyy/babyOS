//! A minimal 32-bit x86 kernel

#![no_main]
#![no_std]

use kernel::alloc::boxed::Box;
use kernel::alloc::rc::Rc;
use kernel::alloc::string::String;
use kernel::alloc::vec::Vec;
use kernel::{
	heap_stats,
	println,
	vbrk,
	vfree,
	vmalloc,
	vsize,
};

/// First rust function called by the link.ld file
#[unsafe(no_mangle)]
pub extern "C" fn _entrypoint(magic_number: u32, multiboot_info_ptr: u32) -> ! {
	kernel::init(magic_number, multiboot_info_ptr);

	test_heap_allocation();
	test_virtual_allocator();

	kernel::shell_loop();
}

/// Tests vmalloc, vsize, vfree and vbrk, then checks that the heap grows and merges free blocks
pub fn test_virtual_allocator() {
	assert!(vmalloc(0).is_none());

	let buf = vmalloc(128).expect("vmalloc(128) failed");
	unsafe {
		assert_eq!(vsize(buf), Some(128));
		buf.write_bytes(0xa5, 128);
		assert_eq!(buf.add(127).read(), 0xa5);

		assert!(vfree(buf));
		assert!(!vfree(buf), "a double free must be rejected");
		assert_eq!(vsize(buf), None);
	}

	// freeing every other block first leaves holes, which must merge back into one free block
	let blocks: [_; 16] = core::array::from_fn(|_| vmalloc(256).expect("vmalloc(256) failed"));
	for block in blocks.iter().step_by(2).chain(blocks.iter().skip(1).step_by(2)) {
		assert!(unsafe { vfree(*block) });
	}
	assert_eq!(heap_stats().free_blocks, 1);

	// 256 KiB is more than the 128 KiB mapped at boot, so the heap has to grow
	let mapped_before = heap_stats().mapped_bytes;
	let big = vmalloc(256 * 1024).expect("vmalloc(256 KiB) failed");
	assert_eq!(unsafe { vsize(big) }, Some(256 * 1024));
	assert!(heap_stats().mapped_bytes > mapped_before);
	assert!(unsafe { vfree(big) });
	assert_eq!(heap_stats().free_blocks, 1);

	// the heap starts at 0xd0000000, so these sizes would end past 4 GiB. They must fail without
	// wrapping around to a low address
	let before = heap_stats();
	assert!(vmalloc(0x7000_0000).is_none());
	let mut vec: Vec<u8> = Vec::new();
	assert!(vec.try_reserve_exact(1 << 30).is_err());
	assert_eq!(heap_stats(), before);

	let brk0 = vbrk(0).expect("vbrk(0) failed");
	assert!(vbrk(-1).is_none(), "the break can't go below its start");
	assert_eq!(vbrk(8192), Some(brk0));
	assert_eq!(vbrk(0), Some(unsafe { brk0.add(8192) }));
	unsafe {
		let word = brk0.cast::<u32>();
		assert_eq!(word.read(), 0, "vbrk must map zeroed pages");
		word.write(0x1234_5678);
		assert_eq!(word.read(), 0x1234_5678);
	}
	assert_eq!(vbrk(-8192), Some(unsafe { brk0.add(8192) }));
	assert_eq!(vbrk(0), Some(brk0));

	println!("[+] All virtual allocator tests passed!");
}

pub fn test_heap_allocation() {
	// We assume you have a working print! or serial_println! macro.
	// Replace `crate::println!` with whatever you use in babyOS.

	{
		// 1. Test basic allocation
		let heap_value = Box::new(42);
		assert_eq!(*heap_value, 42);
	}
	crate::println!("[-] Box allocation successful.");

	{
		// 2. Test large allocations and reallocations (Growing)
		let mut vec = Vec::with_capacity(500);
		for i in 0..500 {
			vec.push(i);
		}
		assert_eq!(vec.len(), 500);
		assert_eq!(vec[499], 499);
	}
	crate::println!("[-] Vec reallocation and growth successful.");

	{
		// 3. Test Strings (dynamic UTF-8 arrays)
		let mut s = String::from("Kernel ");
		s.push_str("Global Allocator");
		assert_eq!(s, "Kernel Global Allocator");
	}
	crate::println!("[-] String allocation successful.");

	{
		// 4. Test Reference Counting (allocating metadata on the heap)
		let rc = Rc::new(100);
		let rc_clone = Rc::clone(&rc);
		assert_eq!(Rc::strong_count(&rc), 2);
		drop(rc_clone);
		assert_eq!(Rc::strong_count(&rc), 1);
	}
	crate::println!("[-] Rc allocation successful.");

	{
		// 5. Test Memory Churn (Deallocation)
		// If your `dealloc` is broken, this loop will exhaust a small kernel heap quickly.
		for i in 0..20_000 {
			let x = Box::new(i);
			assert_eq!(*x, i);
		}
	}
	crate::println!("[-] Memory churn (allocation/deallocation) successful.");

	crate::println!("[+] All heap allocation tests passed!");
}
