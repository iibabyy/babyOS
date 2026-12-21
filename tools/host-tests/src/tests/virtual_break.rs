use std::cell::RefCell;
use std::ptr::NonNull;
use std::rc::Rc;

use super::arena::{
	Arena,
	ArenaPages,
};
use crate::allocator::virtual_break::VirtualBreak;
use crate::paging::pmm::FRAME_SIZE;

const PAGE: isize = FRAME_SIZE as isize;

fn region(pages: usize, frames: usize) -> (VirtualBreak<ArenaPages>, Rc<RefCell<Arena>>, usize) {
	let arena = Arena::new(pages * FRAME_SIZE, frames);
	let start = arena.borrow().start;
	let brk = unsafe { VirtualBreak::new(start, pages * FRAME_SIZE, ArenaPages(arena.clone())) };
	(brk, arena, start)
}

fn addr(ptr: Option<NonNull<u8>>) -> Option<usize> {
	ptr.map(|ptr| ptr.addr().get())
}

#[test]
fn growing_and_shrinking_maps_and_unmaps_pages() {
	let (mut brk, arena, start) = region(16, 16);

	unsafe {
		assert_eq!(addr(brk.adjust(0)), Some(start));
		assert_eq!(addr(brk.adjust(1)), Some(start));
		assert_eq!(arena.borrow().mapped_pages(), 1);

		assert_eq!(addr(brk.adjust(PAGE)), Some(start + 1));
		assert_eq!(arena.borrow().mapped_pages(), 2);

		assert_eq!(addr(brk.adjust(-PAGE)), Some(start + 1 + FRAME_SIZE));
		assert_eq!(arena.borrow().mapped_pages(), 1);

		assert_eq!(addr(brk.adjust(-1)), Some(start + 1));
		assert_eq!(arena.borrow().mapped_pages(), 0);
		assert_eq!(addr(brk.adjust(0)), Some(start));
	}
}

#[test]
fn regrowing_after_a_shrink_hands_out_zeroed_bytes() {
	let (mut brk, _arena, _) = region(16, 16);

	unsafe {
		let start = brk.adjust(100).unwrap();
		start.add(50).write_bytes(0xff, 50);

		brk.adjust(-50).unwrap();
		assert_eq!(brk.adjust(50), Some(start.add(50)));

		for i in 0..100 {
			assert_eq!(
				start.add(i).read(),
				0,
				"byte {i} was handed out again without being zeroed"
			);
		}
	}
}

#[test]
fn the_break_stays_in_its_region() {
	let (mut brk, _arena, start) = region(4, 4);

	unsafe {
		assert!(brk.adjust(-1).is_none());
		assert!(brk.adjust(isize::MIN).is_none());
		assert!(brk.adjust(4 * PAGE + 1).is_none());
		assert!(brk.adjust(isize::MAX).is_none());

		assert_eq!(addr(brk.adjust(4 * PAGE)), Some(start));
		assert!(brk.adjust(1).is_none());
		assert_eq!(addr(brk.adjust(0)), Some(start + 4 * FRAME_SIZE));
	}
}

#[test]
fn a_failed_growth_leaves_the_break_unchanged() {
	let (mut brk, arena, start) = region(16, 1);

	unsafe {
		assert!(brk.adjust(2 * PAGE).is_none());
		assert_eq!(addr(brk.adjust(0)), Some(start));
		assert_eq!(arena.borrow().mapped_pages(), 0);
		assert_eq!(arena.borrow().frames_left, 1);
	}
}
