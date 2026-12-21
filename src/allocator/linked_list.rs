//! Free-list allocator for the kernel heap
//!
//! Each free block of the heap starts with a [ListNode] that stores the size of the block and a
//! pointer to the next free block. The nodes form a linked list sorted by address.
//!
//! To allocate, we walk the list and use the first block that can hold the requested size at the
//! requested alignment. The bytes left before and after the allocation stay in the list as smaller
//! free blocks.
//!
//! To free, we insert the block back at its place in the address order and merge it with the
//! previous and next free blocks when they are adjacent. Freeing every allocation gives back the
//! single block the heap started with.
//!
//! Every block, allocated or free, is at least `size_of::<ListNode>()` bytes and its size is a
//! multiple of `align_of::<ListNode>()`, so any block can hold a [ListNode] once it is freed (cf.
//! [block_layout]).

use core::alloc::Layout;
use core::ops::Range;
use core::ptr::NonNull;

/// Free list usage, as returned by [LinkedListAllocator::stats]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FreeListStats {
	/// Free bytes, summed over all free blocks
	pub free_bytes: usize,

	/// Number of free blocks
	pub free_blocks: usize,

	/// Size of the largest free block
	pub largest_free_block: usize,
}

/// Allocator that keeps the free blocks of the heap in a linked list sorted by address
pub struct LinkedListAllocator {
	head: Option<NonNull<ListNode>>,
}

unsafe impl Send for LinkedListAllocator {}

impl LinkedListAllocator {
	pub const fn new() -> Self {
		Self {
			head: None,
		}
	}

	/// Adds a memory region to the list
	///
	/// The region is inserted at its place in the address order, then merged with the previous
	/// and next free blocks if they are adjacent.
	///
	/// Panics if the region wraps around the address space, or if it overlaps a block that is
	/// already free, which happens on a double free.
	///
	/// # Safety
	///  - `vaddr..vaddr + size` must be mapped, writable memory that nothing else uses
	///  - it must stay mapped while it is in the list
	pub unsafe fn add_free_region(&mut self, vaddr: usize, size: usize) {
		// make sure the region can hold a ListNode
		assert!(vaddr.is_multiple_of(align_of::<ListNode>()));
		assert!(size >= size_of::<ListNode>());
		assert!(size.is_multiple_of(align_of::<ListNode>()));

		let Some(end_vaddr) = vaddr.checked_add(size) else {
			panic!("freed region at {vaddr:#x} of {size:#x} bytes wraps around the address space");
		};

		// find the free blocks right before and right after the region
		let mut prev: Option<NonNull<ListNode>> = None;
		let mut next = self.head;
		while let Some(next_ptr) = next {
			if next_ptr.as_ptr() as usize >= vaddr {
				break;
			}
			prev = Some(next_ptr);
			next = unsafe { next_ptr.as_ref() }.next;
		}

		assert!(
			prev.is_none_or(|prev_ptr| unsafe { prev_ptr.as_ref() }.end_vaddr() <= vaddr)
				&& next.is_none_or(|next_ptr| end_vaddr <= next_ptr.as_ptr() as usize),
			"freed region {vaddr:#x}..{end_vaddr:#x} overlaps a free block, probably a double free"
		);

		let mut node = ListNode {
			size,
			next,
		};

		// merge the next block into the region if it starts where the region ends
		if let Some(next_ptr) = next
			&& next_ptr.as_ptr() as usize == end_vaddr
		{
			let next_node = unsafe { next_ptr.read() };
			node.size += next_node.size;
			node.next = next_node.next;
		}

		// merge the region into the previous block if that block ends where the region starts
		if let Some(mut prev_ptr) = prev {
			let prev_node = unsafe { prev_ptr.as_mut() };
			if prev_node.end_vaddr() == vaddr {
				prev_node.size += node.size;
				prev_node.next = node.next;
				return;
			}
		}

		// Safety: the region is free, aligned for a ListNode and large enough to hold one
		let node_ptr = unsafe { write_node(vaddr, node) };
		self.replace_link(prev, Some(node_ptr));
	}

	/// Takes a block that fits `layout` out of the list
	///
	/// Returns None if no free block is large enough.
	///
	/// We use the first block that fits (cf. [ListNode::fit]). The bytes left before and after the
	/// allocation stay in the list as smaller free blocks.
	pub fn take_free_region(&mut self, layout: Layout) -> Option<NonNull<u8>> {
		let block = block_layout(layout)?;

		let mut prev: Option<NonNull<ListNode>> = None;
		let mut current = self.head;

		while let Some(mut current_ptr) = current {
			let node = unsafe { current_ptr.as_mut() };

			if let Some(allocation) = node.fit(block) {
				let prefix_size = allocation.start - node.start_vaddr();
				let suffix_size = node.end_vaddr() - allocation.end;

				// the free bytes after the allocation become a new block
				let after = if suffix_size > 0 {
					let suffix = ListNode {
						size: suffix_size,
						next: node.next,
					};
					// Safety: `fit` keeps the suffix large enough to hold a ListNode
					Some(unsafe { write_node(allocation.end, suffix) })
				} else {
					node.next
				};

				if prefix_size > 0 {
					// the free bytes before the allocation stay in `node`
					node.size = prefix_size;
					node.next = after;
				} else {
					// the allocation starts at `node` itself, so we unlink it
					self.replace_link(prev, after);
				}

				return NonNull::new(allocation.start as *mut u8);
			}

			prev = Some(current_ptr);
			current = node.next;
		}

		// No space left
		None
	}

	/// Returns how many bytes the heap must grow by, at `heap_end`, so that an allocation of
	/// `layout` fits
	///
	/// The free block that ends at `heap_end`, if there is one, merges with the new bytes, so we
	/// only count what it lacks. The result is a multiple of `page_size`.
	///
	/// Returns None if the size overflows.
	pub fn growth_needed(
		&self,
		heap_end: usize,
		layout: Layout,
		page_size: usize,
	) -> Option<usize> {
		let block = block_layout(layout)?;

		// the allocation starts in the free block at the end of the heap, or at the end itself
		let block_start = self
			.last_block()
			.filter(|node| node.end_vaddr() == heap_end)
			.map_or(heap_end, ListNode::start_vaddr);
		let start = allocation_start(block_start, block.align())?;
		let end = start.checked_add(block.size())?;

		let mut new_end = checked_align_up(end, page_size)?.max(heap_end);

		// the bytes left after the allocation must be able to hold a ListNode (cf. ListNode::fit)
		let suffix_size = new_end - end;
		if suffix_size != 0 && suffix_size < size_of::<ListNode>() {
			new_end = new_end.checked_add(page_size)?;
		}

		Some(new_end - heap_end)
	}

	/// Returns the free block with the highest address
	fn last_block(&self) -> Option<&ListNode> {
		let mut last = None;
		let mut current = self.head;
		while let Some(current_ptr) = current {
			let node = unsafe { current_ptr.as_ref() };
			last = Some(node);
			current = node.next;
		}

		last
	}

	/// Returns true if `region` overlaps a free block
	pub fn overlaps_free_block(&self, region: Range<usize>) -> bool {
		let mut current = self.head;
		while let Some(current_ptr) = current {
			let node = unsafe { current_ptr.as_ref() };

			// the list is sorted by address, so the next blocks start after the region too
			if node.start_vaddr() >= region.end {
				return false;
			}
			if node.end_vaddr() > region.start {
				return true;
			}

			current = node.next;
		}

		false
	}

	/// Walks the free list and sums up its blocks
	pub fn stats(&self) -> FreeListStats {
		let mut stats = FreeListStats {
			free_bytes: 0,
			free_blocks: 0,
			largest_free_block: 0,
		};

		let mut current = self.head;
		while let Some(current_ptr) = current {
			let node = unsafe { current_ptr.as_ref() };
			stats.free_bytes += node.size;
			stats.free_blocks += 1;
			stats.largest_free_block = stats.largest_free_block.max(node.size);
			current = node.next;
		}

		stats
	}

	/// Points `prev.next` to `replacement`, or the head of the list if `prev` is None
	fn replace_link(
		&mut self,
		prev: Option<NonNull<ListNode>>,
		replacement: Option<NonNull<ListNode>>,
	) {
		if let Some(mut prev_ptr) = prev {
			unsafe { prev_ptr.as_mut() }.next = replacement;
		} else {
			self.head = replacement;
		}
	}
}

/// Returns the layout of the block we use for `layout`
///
/// The block is at least `size_of::<ListNode>()` bytes, and its size and alignment are multiples
/// of `align_of::<ListNode>()`, so it can hold a [ListNode] once freed.
///
/// The heap calls it when allocating and when freeing, so a freed block always has the size it
/// was allocated with.
///
/// Returns None if the size overflows.
pub fn block_layout(layout: Layout) -> Option<Layout> {
	let align = layout.align().max(align_of::<ListNode>());
	let min_size = layout.size().max(size_of::<ListNode>());
	let size = checked_align_up(min_size, align_of::<ListNode>())?;
	Layout::from_size_align(size, align).ok()
}

/// Header of a free block, stored in the first bytes of the block itself
#[derive(Debug, Clone, Copy)]
pub struct ListNode {
	/// Size of the whole free block, header included
	pub size: usize,

	/// Next free block, at a higher address
	pub next: Option<NonNull<ListNode>>,
}

// None is the null pointer, so a ListNode is two words and all of its bytes are initialized
const _: () = assert!(size_of::<ListNode>() == 2 * size_of::<usize>());

impl ListNode {
	pub fn start_vaddr(&self) -> usize {
		self as *const Self as usize
	}

	/// Returns the address right after the block
	///
	/// [LinkedListAllocator::add_free_region] rejects a region that wraps around the address
	/// space, so this doesn't overflow.
	pub fn end_vaddr(&self) -> usize {
		self.start_vaddr() + self.size
	}

	/// Returns where an allocation of `layout` fits in this block
	///
	/// Returns None if the allocation doesn't fit, or if it would leave fewer than
	/// `size_of::<ListNode>()` bytes before or after it. Those bytes could not hold a [ListNode],
	/// so they would be lost.
	fn fit(&self, layout: Layout) -> Option<Range<usize>> {
		let block = self.start_vaddr()..self.end_vaddr();

		let start = allocation_start(block.start, layout.align())?;
		let end = start.checked_add(layout.size())?;
		if end > block.end {
			return None;
		}

		let suffix_size = block.end - end;
		if suffix_size != 0 && suffix_size < size_of::<ListNode>() {
			return None;
		}

		Some(start..end)
	}
}

/// Returns where an allocation aligned to `align` starts in a free block that starts at
/// `block_start`
///
/// The allocation starts at the block itself if it is aligned. Otherwise, it leaves at least
/// `size_of::<ListNode>()` bytes before it, so those bytes can stay in the list as a free block.
///
/// Returns None if the address overflows.
fn allocation_start(block_start: usize, align: usize) -> Option<usize> {
	let start = checked_align_up(block_start, align)?;
	if start == block_start || start - block_start >= size_of::<ListNode>() {
		return Some(start);
	}

	checked_align_up(block_start.checked_add(size_of::<ListNode>())?, align)
}

/// Writes `node` at `vaddr` and returns a pointer to it
///
/// # Safety
///  - `vaddr` must be aligned for a [ListNode] and point to at least `size_of::<ListNode>()` bytes
///    of free heap memory
unsafe fn write_node(vaddr: usize, node: ListNode) -> NonNull<ListNode> {
	let node_ptr = vaddr as *mut ListNode;
	unsafe {
		node_ptr.write(node);
		NonNull::new_unchecked(node_ptr)
	}
}

/// Align `addr` downwards to `align`
///
/// `align` must be a power of 2
pub const fn align_down(addr: usize, align: usize) -> usize {
	addr & !(align - 1)
}

/// Align `addr` upwards to `align`
///
/// `align` must be a power of 2. Returns None if the result overflows.
pub const fn checked_align_up(addr: usize, align: usize) -> Option<usize> {
	match addr.checked_add(align - 1) {
		Some(addr) => Some(align_down(addr, align)),
		None => None,
	}
}
