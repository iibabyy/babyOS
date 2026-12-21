//! The region handed out by [vbrk]
//!
//! [vbrk]: crate::allocator::vbrk

use core::ptr::{
	self,
	NonNull,
};

use crate::allocator::heap::PageMapper;
use crate::paging::pmm::FRAME_SIZE;

/// A region of virtual memory that goes from `start` to a break, like the one of `sbrk`
///
/// The pages from `start` to the break, rounded up to a page, are mapped.
pub struct VirtualBreak<M> {
	/// First address of the region
	start: usize,

	/// The break: the region spans `start..current`
	current: usize,

	/// The break never goes past `start + max_size`
	max_size: usize,

	mapper: M,
}

impl<M: PageMapper> VirtualBreak<M> {
	/// Creates an empty region at `start`
	///
	/// Panics if `start` or `max_size` is not page-aligned, or if the region would wrap around the
	/// address space.
	///
	/// # Safety
	///  - nothing else may map or use `start..start + max_size`
	pub const unsafe fn new(start: usize, max_size: usize, mapper: M) -> Self {
		assert!(start.is_multiple_of(FRAME_SIZE) && max_size.is_multiple_of(FRAME_SIZE));
		assert!(start.checked_add(max_size).is_some());

		Self {
			start,
			current: start,
			max_size,
			mapper,
		}
	}

	/// Moves the break by `increment` bytes and returns its previous value
	/// (cf. [crate::allocator::vbrk])
	///
	/// # Safety
	///  - if `increment` is negative, nothing may use the memory between the new break and the old
	///    one anymore
	pub unsafe fn adjust(&mut self, increment: isize) -> Option<NonNull<u8>> {
		let old_brk = self.current;
		let new_brk = old_brk.checked_add_signed(increment)?;
		if !(self.start..=self.start + self.max_size).contains(&new_brk) {
			return None;
		}

		let old_end = old_brk.next_multiple_of(FRAME_SIZE);
		let new_end = new_brk.next_multiple_of(FRAME_SIZE);

		if new_end > old_end {
			// Safety: the pages after the old break are not mapped
			if !unsafe { self.mapper.map_new_pages(old_end..new_end) } {
				return None;
			}
		} else {
			// Safety: the caller gives back the memory after the new break
			unsafe { self.mapper.unmap_pages(new_end..old_end) };
		}

		// A shrink keeps the page of the new break mapped, with the old bytes after the break. We
		// zero them when we hand them out again; the new pages are already zeroed.
		if new_brk > old_brk {
			let reused_end = new_brk.min(old_end);
			// Safety: these bytes are in a mapped page, after the old break, so nothing uses them
			unsafe { ptr::write_bytes(old_brk as *mut u8, 0, reused_end - old_brk) };
		}

		self.current = new_brk;
		NonNull::new(old_brk as *mut u8)
	}
}
