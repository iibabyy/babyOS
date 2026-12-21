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
	with_free_frames,
};

/// First rust function called by the link.ld file
#[unsafe(no_mangle)]
pub extern "C" fn _entrypoint(magic_number: u32, multiboot_info_ptr: u32) -> ! {
	kernel::init(magic_number, multiboot_info_ptr);

	test_heap_allocation();
	test_virtual_allocator();
	test_vbrk_out_of_memory();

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

	// 256 KiB is more than the 128 KiB mapped at boot, so the heap has to grow. Everything is free,
	// so it only grows by what the free block at its end lacks: 260 KiB in total, with the header
	let before = heap_stats();
	assert_eq!(before.mapped_bytes, 128 * 1024);
	assert_eq!(before.free_bytes, before.mapped_bytes, "every allocation must be freed by now");
	let big = vmalloc(256 * 1024).expect("vmalloc(256 KiB) failed");
	assert_eq!(unsafe { vsize(big) }, Some(256 * 1024));
	assert_eq!(heap_stats().mapped_bytes, 260 * 1024);
	assert!(unsafe { vfree(big) });
	assert_eq!(heap_stats().free_blocks, 1);

	// the heap starts at 0xd0000000, so these sizes would end past 4 GiB. They must fail without
	// wrapping around to a low address
	let before = heap_stats();
	assert!(vmalloc(0x7000_0000).is_none());
	let mut vec: Vec<u8> = Vec::new();
	assert!(vec.try_reserve_exact(1 << 30).is_err());
	assert_eq!(heap_stats(), before);

	unsafe {
		let brk0 = vbrk(0).expect("vbrk(0) failed");
		assert!(vbrk(-1).is_none(), "the break can't go below its start");
		assert_eq!(vbrk(8192), Some(brk0));
		assert_eq!(vbrk(0), Some(brk0.add(8192)));

		let word = brk0.cast::<u32>();
		assert_eq!(word.read(), 0, "vbrk must map zeroed pages");
		word.write(0x1234_5678);
		assert_eq!(word.read(), 0x1234_5678);

		// a shrink keeps the page of the break mapped, so growing back must zero the bytes again
		assert_eq!(vbrk(-8092), Some(brk0.add(8192)));
		brk0.add(50).write_bytes(0xff, 50);
		assert_eq!(vbrk(-50), Some(brk0.add(100)));
		assert_eq!(vbrk(50), Some(brk0.add(50)));
		assert!((50..100).all(|i| brk0.add(i).read() == 0), "vbrk must hand out zeroed bytes");
		assert_eq!(word.read(), 0x1234_5678);

		assert_eq!(vbrk(-100), Some(brk0.add(100)));

		// growing maps the lowest free frame, which is the one a shrink just gave back with its old
		// bytes, so a new page must be zeroed too
		assert_eq!(vbrk(4096), Some(brk0));
		brk0.write_bytes(0xff, 4096);
		assert_eq!(vbrk(-4096), Some(brk0.add(4096)));
		assert_eq!(vbrk(4096), Some(brk0));
		assert!((0..4096).all(|i| brk0.add(i).read() == 0), "vbrk must map zeroed pages");
		assert_eq!(vbrk(-4096), Some(brk0.add(4096)));

		assert_eq!(vbrk(0), Some(brk0));
	}

	println!("[+] All virtual allocator tests passed!");
}

/// Runs out of physical memory while vbrk needs a new page table, and checks that vbrk fails
/// without panicking and gives back every frame it took
///
/// Note: test_virtual_allocator leaves the vbrk region empty, so its page table is freed and the
/// first page needs a new one
pub fn test_vbrk_out_of_memory() {
	// the pages, plus one frame for their page table
	const PAGES: usize = 3;
	const BYTES: isize = (PAGES * 4096) as isize;

	let brk0 = unsafe { vbrk(0) }.expect("vbrk(0) failed");

	for count in 0..=PAGES {
		let (result, free_frames) = with_free_frames(count, || unsafe { vbrk(BYTES) });
		assert!(
			result.is_none(),
			"{PAGES} pages and their page table need more than {count} frames"
		);
		assert_eq!(free_frames, count, "vbrk must free the frames it took before failing");
		assert_eq!(unsafe { vbrk(0) }, Some(brk0));
	}

	let (result, free_frames) = with_free_frames(PAGES + 1, || unsafe { vbrk(BYTES) });
	assert_eq!(result, Some(brk0));
	assert_eq!(free_frames, 0);

	// Safety: nothing uses the pages we give back
	let (result, free_frames) = with_free_frames(0, || unsafe { vbrk(-BYTES) });
	assert_eq!(result, Some(unsafe { brk0.add(PAGES * 4096) }));
	assert_eq!(free_frames, PAGES + 1, "shrinking must free the pages and their page table");

	// vbrk takes the two lowest free frames for a page and its page table, and gives them back on
	// shrink. A full heap then takes both to grow by two pages, so the next vbrk puts its page
	// table in another frame. If the backdoor address of the old page table still led to its
	// frame, vbrk would clear and fill the new page table in heap memory
	let stats = heap_stats();
	assert_eq!(stats.free_blocks, 1);
	let full_heap: Vec<u8> = Vec::with_capacity(stats.largest_free_block);
	assert_eq!(heap_stats().free_bytes, 0);

	// Safety: nothing uses the page we give back
	assert_eq!(unsafe { vbrk(4096) }, Some(brk0));
	assert_eq!(unsafe { vbrk(-4096) }, Some(unsafe { brk0.add(4096) }));

	// two pages, with the header
	const SIZE: usize = 8000;
	let data = vmalloc(SIZE).expect("heap growth failed");
	assert_eq!(heap_stats().mapped_bytes, stats.mapped_bytes + 2 * 4096);
	unsafe { data.write_bytes(0xaa, SIZE) };

	assert_eq!(unsafe { vbrk(4096) }, Some(brk0));
	unsafe { brk0.write_bytes(0x11, 4096) };
	assert!((0..SIZE).all(|i| unsafe { data.add(i).read() } == 0xaa), "vbrk wrote into the heap");

	assert_eq!(unsafe { vbrk(-4096) }, Some(unsafe { brk0.add(4096) }));
	assert!(unsafe { vfree(data) });
	drop(full_heap);

	println!("[+] All out of memory tests passed!");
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
