use std::alloc::{
	Layout,
	alloc,
	dealloc,
};
use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use crate::allocator::heap::PageMapper;
use crate::paging::pmm::FRAME_SIZE;

/// Byte that fills the pages that are not mapped
pub const POISON: u8 = 0x5a;

/// Host memory that stands for a region of virtual memory, with a page mapper over it
///
/// A page holds [POISON] while it is not mapped. Mapping it fills it with zeros, like a fresh
/// frame, and unmapping it fills it with [POISON] again. Mapping fails once `frames_left` reaches
/// 0, like physical memory running out.
pub struct Arena {
	base: *mut u8,
	pub start: usize,
	pub len: usize,
	mapped: Vec<bool>,
	pub frames_left: usize,
}

impl Arena {
	pub fn new(len: usize, frames: usize) -> Rc<RefCell<Self>> {
		let layout = Layout::from_size_align(len, FRAME_SIZE).unwrap();
		let ptr = unsafe { alloc(layout) };
		assert!(!ptr.is_null());
		unsafe { ptr.write_bytes(POISON, len) };

		Rc::new(RefCell::new(Self {
			base: ptr,
			start: ptr.expose_provenance(),
			len,
			mapped: vec![false; len / FRAME_SIZE],
			frames_left: frames,
		}))
	}

	pub fn mapped_pages(&self) -> usize {
		self.mapped.iter().filter(|mapped| **mapped).count()
	}

	fn pages(&self, range: Range<usize>) -> Range<usize> {
		assert!(range.start.is_multiple_of(FRAME_SIZE) && range.end.is_multiple_of(FRAME_SIZE));
		assert!(self.start <= range.start && range.end <= self.start + self.len, "{range:#x?}");
		(range.start - self.start) / FRAME_SIZE..(range.end - self.start) / FRAME_SIZE
	}

	fn fill(&self, range: Range<usize>, byte: u8) {
		let ptr = std::ptr::with_exposed_provenance_mut::<u8>(range.start);
		unsafe { ptr.write_bytes(byte, range.end - range.start) };
	}
}

impl Drop for Arena {
	fn drop(&mut self) {
		let layout = Layout::from_size_align(self.len, FRAME_SIZE).unwrap();
		unsafe { dealloc(self.base, layout) };
	}
}

/// The [PageMapper] of an [Arena]
pub struct ArenaPages(pub Rc<RefCell<Arena>>);

impl PageMapper for ArenaPages {
	unsafe fn map_new_pages(&mut self, range: Range<usize>) -> bool {
		let mut arena = self.0.borrow_mut();
		let pages = arena.pages(range.clone());
		if pages.len() > arena.frames_left {
			return false;
		}

		for page in pages.clone() {
			assert!(!arena.mapped[page], "page {page} is already mapped");
			arena.mapped[page] = true;
		}
		arena.frames_left -= pages.len();
		arena.fill(range, 0);
		true
	}

	unsafe fn unmap_pages(&mut self, range: Range<usize>) {
		let mut arena = self.0.borrow_mut();
		let pages = arena.pages(range.clone());

		for page in pages.clone() {
			assert!(arena.mapped[page], "page {page} is not mapped");
			arena.mapped[page] = false;
		}
		arena.frames_left += pages.len();
		arena.fill(range, POISON);
	}
}
