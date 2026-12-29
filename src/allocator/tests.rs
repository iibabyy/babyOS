use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::alloc::{
	GlobalAlloc,
	Layout,
};

use super::LockedHeap;

#[test_case]
fn heap_isolation() {
	let live = Box::new([0xaau8; 16]);
	let temporary = Box::new([0u8; 13]);
	drop(temporary);

	let replacement = Box::new([0xbbu8; 13]);
	for (index, &byte) in live.iter().enumerate() {
		assert_eq!(byte, 0xaa, "Live allocation corrupted at byte {index}");
	}
	drop(replacement);
}

#[test_case]
fn heap_allocation() {
	let heap_value = Box::new(42);
	assert_eq!(*heap_value, 42);
}

#[test_case]
fn vec_growth() {
	let mut vec = Vec::new();
	for i in 0..500 {
		vec.push(i);
	}
	assert_eq!(vec.len(), 500);
	assert_eq!(vec[499], 499);
}

#[test_case]
fn string_growth() {
	let mut s = String::from("Kernel ");
	s.push_str("Global Allocator");
	assert_eq!(s, "Kernel Global Allocator");
}

#[test_case]
fn reference_counting() {
	let rc = Rc::new(100);
	let rc_clone = Rc::clone(&rc);
	assert_eq!(Rc::strong_count(&rc), 2);
	drop(rc_clone);
	assert_eq!(Rc::strong_count(&rc), 1);
}

#[test_case]
fn heap_reuses_small_allocation() {
	let mut storage = core::mem::MaybeUninit::<super::linked_list::ListNode>::uninit();
	let heap = LockedHeap::empty();
	let layout = Layout::new::<i32>();

	// Safety: storage backs exactly one free node and outlives the heap.
	// Each successful allocation is freed with its original layout.
	unsafe {
		heap.0.lock().init(storage.as_mut_ptr() as usize, size_of_val(&storage));
		for attempt in 1..=2 {
			let ptr = heap.alloc(layout);
			assert!(!ptr.is_null(), "Allocation {attempt} failed on an empty heap");
			heap.dealloc(ptr, layout);
		}
	}
}

#[test_case]
fn memory_churn() {
	for i in 0..20_000 {
		let x = Box::new(i);
		assert_eq!(*x, i);
	}
}

#[test_case]
fn heap_recovers_full_capacity() {
	let mut storage = [0u32; 4];
	let heap = LockedHeap::empty();
	let small = Layout::new::<[u8; 13]>();
	let full = Layout::new::<[u8; 16]>();

	// Safety: the aligned storage belongs to this heap for the whole test.
	// Each successful allocation is freed with its original layout.
	unsafe {
		heap.0.lock().init(storage.as_mut_ptr() as usize, size_of_val(&storage));

		let ptr = heap.alloc(full);
		assert!(!ptr.is_null(), "The fresh heap should fit 16 bytes");
		heap.dealloc(ptr, full);

		let ptr = heap.alloc(small);
		assert!(!ptr.is_null());
		heap.dealloc(ptr, small);

		let ptr = heap.alloc(full);
		assert!(!ptr.is_null(), "The empty heap could not allocate all 16 bytes");
		heap.dealloc(ptr, full);
	}
}

#[test_case]
fn heap_recovers_capacity_after_aligned_allocation() {
	#[repr(align(16))]
	struct Storage([u8; 16]);

	let mut storage = Storage([0; 16]);
	let heap = LockedHeap::empty();
	let aligned = Layout::from_size_align(12, 16).unwrap();
	let full = Layout::new::<[u8; 16]>();

	// Safety: storage backs only this heap. Each allocation is freed with its original layout.
	unsafe {
		heap.0.lock().init(storage.0.as_mut_ptr() as usize, storage.0.len());

		let ptr = heap.alloc(aligned);
		assert!(!ptr.is_null());
		assert!((ptr as usize).is_multiple_of(aligned.align()));
		heap.dealloc(ptr, aligned);

		let ptr = heap.alloc(full);
		assert!(!ptr.is_null(), "Could not reuse all 16 bytes after freeing 12 aligned bytes");
		heap.dealloc(ptr, full);
	}
}
