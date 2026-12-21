//! The kernel heap, behind the `alloc` types (`Box`, `Vec`, etc...) and [vmalloc]
//!
//! [vmalloc]: crate::allocator::vmalloc

use core::alloc::Layout;
use core::ops::Range;
use core::ptr::NonNull;

use crate::allocator::linked_list::{
	LinkedListAllocator,
	ListNode,
	block_layout,
};
use crate::paging::pmm::FRAME_SIZE;

/// Maps and unmaps the pages of the heap and of the vbrk region
///
/// The kernel maps physical frames in the page directory (cf. [crate::allocator::KernelPages]).
/// Taking the mapper as a parameter lets us test the heap on memory that is already mapped.
pub trait PageMapper {
	/// Maps a zeroed page at each page of `pages`
	///
	/// Returns false if physical memory runs out. Nothing changes in that case.
	///
	/// # Safety
	///  - `pages` must be page-aligned, and none of its pages may be mapped
	unsafe fn map_new_pages(&mut self, pages: Range<usize>) -> bool;

	/// Unmaps each page of `pages`
	///
	/// # Safety
	///  - every page of `pages` must be mapped, and nothing may use them anymore
	unsafe fn unmap_pages(&mut self, pages: Range<usize>);
}

/// Value stored in [VmallocHeader::magic] while a vmalloc allocation is live ("VMAL" in ASCII)
const VMALLOC_MAGIC: u32 = 0x564d_414c;

/// Heap usage, as returned by [KernelHeap::stats]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeapStats {
	/// Bytes of the heap that are currently mapped
	pub mapped_bytes: usize,

	/// Free bytes, summed over all free blocks
	pub free_bytes: usize,

	/// Number of free blocks
	pub free_blocks: usize,

	/// Size of the largest free block
	pub largest_free_block: usize,
}

impl HeapStats {
	/// Bytes in use: allocations, plus vmalloc headers and alignment padding
	pub const fn used_bytes(self) -> usize {
		self.mapped_bytes.saturating_sub(self.free_bytes)
	}
}

/// Header that [KernelHeap::vmalloc] writes in front of each allocation
#[repr(C, align(8))]
struct VmallocHeader {
	/// [VMALLOC_MAGIC] while the allocation is live
	magic: u32,

	/// Size requested by the caller of vmalloc
	size: usize,
}

/// A heap that starts at `start` and grows at its end, a page at a time, up to `start + max_size`
///
/// Its free blocks are in a [LinkedListAllocator]. It never shrinks.
pub struct KernelHeap<M> {
	allocator: LinkedListAllocator,

	/// First address of the heap
	start: usize,

	/// End of the mapped part of the heap, which spans `start..mapped_end`
	mapped_end: usize,

	/// The heap never grows past `start + max_size`
	max_size: usize,

	mapper: M,
}

impl<M: PageMapper> KernelHeap<M> {
	/// Creates an empty heap at `start`. Nothing is mapped until it grows.
	///
	/// Panics if `start` or `max_size` is not page-aligned, or if the heap would wrap around the
	/// address space.
	///
	/// # Safety
	///  - nothing else may map or use `start..start + max_size`
	pub const unsafe fn new(start: usize, max_size: usize, mapper: M) -> Self {
		assert!(start.is_multiple_of(FRAME_SIZE) && max_size.is_multiple_of(FRAME_SIZE));
		assert!(start.checked_add(max_size).is_some());

		Self {
			allocator: LinkedListAllocator::new(),
			start,
			mapped_end: start,
			max_size,
			mapper,
		}
	}

	/// Maps at least `min_bytes` more bytes at the end of the heap and adds them to the free list
	///
	/// Returns false if the heap would grow past `start + max_size`, or if physical memory runs
	/// out. The heap is unchanged in that case.
	pub fn grow_by(&mut self, min_bytes: usize) -> bool {
		let Some(added_bytes) = min_bytes.max(1).checked_next_multiple_of(FRAME_SIZE) else {
			return false;
		};
		let Some(new_end) = self.mapped_end.checked_add(added_bytes) else {
			return false;
		};
		if new_end > self.start + self.max_size {
			return false;
		}

		// Safety: the pages after `mapped_end` belong to the heap and are not mapped yet
		if !unsafe { self.mapper.map_new_pages(self.mapped_end..new_end) } {
			return false;
		}

		// Safety: the pages were just mapped, and nothing uses them
		unsafe { self.allocator.add_free_region(self.mapped_end, added_bytes) };
		self.mapped_end = new_end;
		true
	}

	/// Takes a block for `layout` out of the heap, and grows the heap if no free block is large
	/// enough
	///
	/// Returns None if the heap can't grow enough.
	pub fn alloc(&mut self, layout: Layout) -> Option<NonNull<u8>> {
		if let Some(ptr) = self.allocator.take_free_region(layout) {
			return Some(ptr);
		}

		// No free block is large enough, so we grow the heap by enough bytes for the block, the
		// padding needed to align it, and a ListNode for the free bytes left after it
		let needed =
			layout.size().saturating_add(layout.align()).saturating_add(size_of::<ListNode>());
		if !self.grow_by(needed) {
			return None;
		}

		self.allocator.take_free_region(layout)
	}

	/// Gives a block back to the heap
	///
	/// # Safety
	///  - `ptr` must have been returned by [KernelHeap::alloc] for `layout`
	///  - nothing may use the block after this call
	pub unsafe fn dealloc(&mut self, ptr: NonNull<u8>, layout: Layout) {
		let Some(block) = block_layout(layout) else {
			return;
		};

		// Safety: the block is in the mapped heap, and the caller gives it back
		unsafe { self.allocator.add_free_region(ptr.as_ptr() as usize, block.size()) };
	}

	/// Returns the current [HeapStats]
	pub fn stats(&self) -> HeapStats {
		let free = self.allocator.stats();

		HeapStats {
			mapped_bytes: self.mapped_end - self.start,
			free_bytes: free.free_bytes,
			free_blocks: free.free_blocks,
			largest_free_block: free.largest_free_block,
		}
	}

	/// Allocates `size` bytes behind a [VmallocHeader] (cf. [crate::allocator::vmalloc])
	pub fn vmalloc(&mut self, size: usize) -> Option<NonNull<u8>> {
		if size == 0 {
			return None;
		}

		let block = self.alloc(vmalloc_layout(size)?)?;

		let header = VmallocHeader {
			magic: VMALLOC_MAGIC,
			size,
		};

		// Safety: the block is aligned for a VmallocHeader and larger than one
		unsafe {
			block.cast::<VmallocHeader>().write(header);
			Some(block.add(size_of::<VmallocHeader>()))
		}
	}

	/// Returns the size that was requested from vmalloc for `ptr` (cf. [crate::allocator::vsize])
	///
	/// # Safety
	///  - `ptr` must have been returned by [KernelHeap::vmalloc]
	pub unsafe fn vsize(&self, ptr: NonNull<u8>) -> Option<usize> {
		let header = self.vmalloc_header(ptr)?;
		Some(unsafe { header.read() }.size)
	}

	/// Frees a vmalloc allocation (cf. [crate::allocator::vfree])
	///
	/// # Safety
	///  - `ptr` must have been returned by [KernelHeap::vmalloc]
	///  - nothing may use the allocation after this call
	#[must_use]
	pub unsafe fn vfree(&mut self, ptr: NonNull<u8>) -> bool {
		let Some(header) = self.vmalloc_header(ptr) else {
			return false;
		};
		let Some(layout) = vmalloc_layout(unsafe { header.read() }.size) else {
			return false;
		};

		unsafe {
			// clear the magic value, so a second vfree() of `ptr` fails
			(*header.as_ptr()).magic = 0;
			self.dealloc(header.cast(), layout);
		}
		true
	}

	/// Returns the header in front of `ptr` if it belongs to a live vmalloc allocation
	///
	/// We check that the header lies in the mapped heap and holds [VMALLOC_MAGIC]. vfree clears
	/// the magic value, so this catches a double free. The check can be fooled, because any heap
	/// memory that holds the magic value passes it.
	fn vmalloc_header(&self, ptr: NonNull<u8>) -> Option<NonNull<VmallocHeader>> {
		let addr = ptr.as_ptr() as usize;
		let header_addr = addr.checked_sub(size_of::<VmallocHeader>())?;

		if header_addr < self.start
			|| addr >= self.mapped_end
			|| !header_addr.is_multiple_of(align_of::<VmallocHeader>())
		{
			return None;
		}

		let header = NonNull::new(header_addr as *mut VmallocHeader)?;
		let magic = unsafe { header.read() }.magic;
		(magic == VMALLOC_MAGIC).then_some(header)
	}
}

/// Layout of a vmalloc block: the header followed by `size` bytes
fn vmalloc_layout(size: usize) -> Option<Layout> {
	let total_size = size.checked_add(size_of::<VmallocHeader>())?;
	Layout::from_size_align(total_size, align_of::<VmallocHeader>()).ok()
}
