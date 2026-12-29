use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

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
fn memory_churn() {
	for i in 0..20_000 {
		let x = Box::new(i);
		assert_eq!(*x, i);
	}
}
