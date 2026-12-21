use std::alloc::Layout;
use std::cell::RefCell;
use std::rc::Rc;

use super::arena::Arena;
use super::rng::Rng;
use crate::allocator::linked_list::{
	LinkedListAllocator,
	ListNode,
};

/// A free list that holds one block of `len` bytes, page-aligned, and the arena behind it
fn list(len: usize) -> (LinkedListAllocator, usize, Rc<RefCell<Arena>>) {
	let arena = Arena::new(len, 0);
	let start = arena.borrow().start;

	let mut list = LinkedListAllocator::new();
	unsafe { list.add_free_region(start, len) };
	(list, start, arena)
}

#[test]
fn a_list_node_is_two_words() {
	assert_eq!(size_of::<ListNode>(), 2 * size_of::<usize>());
}

#[test]
fn freeing_blocks_in_any_order_merges_them_back() {
	let (mut list, _, _arena) = list(64 * 1024);
	let mut rng = Rng(0x9e37_79b9_7f4a_7c15);

	let layout = Layout::from_size_align(200, 8).unwrap();
	let mut blocks: Vec<_> = (0..64).map(|_| list.take_free_region(layout).unwrap()).collect();
	for i in (1..blocks.len()).rev() {
		blocks.swap(i, rng.below(i + 1));
	}

	for block in blocks {
		let size = crate::allocator::linked_list::block_layout(layout).unwrap().size();
		unsafe { list.add_free_region(block.addr().get(), size) };
	}
	let stats = list.stats();
	assert_eq!(stats.free_blocks, 1);
	assert_eq!(stats.free_bytes, 64 * 1024);
}

#[test]
fn allocations_are_aligned_and_disjoint() {
	let (mut list, start, _arena) = list(64 * 1024);
	let mut taken = Vec::new();

	for align in [1, 2, 4, 8, 16, 32, 64, 128, 256, 512, 1024, 2048, 4096] {
		let layout = Layout::from_size_align(24, align).unwrap();
		let ptr = list.take_free_region(layout).unwrap().addr().get();
		assert!(ptr.is_multiple_of(align));
		assert!(start <= ptr && ptr + 24 <= start + 64 * 1024);
		taken.push(ptr..ptr + 24);
	}

	for (i, a) in taken.iter().enumerate() {
		for b in &taken[i + 1..] {
			assert!(a.end <= b.start || b.end <= a.start, "{a:x?} overlaps {b:x?}");
		}
	}
}

#[test]
#[should_panic(expected = "wraps around the address space")]
fn a_region_that_wraps_around_the_address_space_is_rejected() {
	let (mut list, start, _arena) = list(4096);
	let block = list.take_free_region(Layout::from_size_align(64, 8).unwrap()).unwrap();
	let _ = block;

	// without the check, the end wraps to a low address and passes the overlap check
	let vaddr = start + 1024;
	let size = usize::MAX - vaddr + 1 + 16;
	unsafe { list.add_free_region(vaddr, size) };
}

#[test]
#[should_panic(expected = "overlaps a free block")]
fn a_double_free_is_rejected() {
	let (mut list, _, _arena) = list(4096);
	let layout = Layout::from_size_align(64, 8).unwrap();
	let block = list.take_free_region(layout).unwrap().addr().get();

	unsafe {
		list.add_free_region(block, 64);
		list.add_free_region(block, 64);
	}
}

#[test]
fn overlaps_free_block_checks_every_free_block() {
	let (mut list, start, _arena) = list(4096);
	let layout = Layout::from_size_align(64, 8).unwrap();
	let blocks: Vec<_> =
		(0..4).map(|_| list.take_free_region(layout).unwrap().addr().get()).collect();
	assert_eq!(blocks, [start, start + 64, start + 128, start + 192]);

	// free the second block: the free blocks are now 64..128 and 256..4096
	unsafe { list.add_free_region(blocks[1], 64) };

	assert!(!list.overlaps_free_block(start..start + 64));
	assert!(list.overlaps_free_block(start + 63..start + 65));
	assert!(list.overlaps_free_block(start + 100..start + 101));
	assert!(!list.overlaps_free_block(start + 128..start + 256));
	assert!(list.overlaps_free_block(start + 255..start + 257));
	assert!(list.overlaps_free_block(start + 4000..start + 5000));
	assert!(!list.overlaps_free_block(start + 4096..start + 5000));
}

#[test]
fn growth_needed_counts_the_free_block_at_the_end() {
	let (list, start, _arena) = list(4096);
	let heap_end = start + 4096;
	let growth =
		|size| list.growth_needed(heap_end, Layout::from_size_align(size, 8).unwrap(), 4096);

	// the free block at the end holds the first 4096 bytes
	assert_eq!(growth(8192), Some(4096));
	assert_eq!(growth(5000), Some(4096));

	// the bytes left after the allocation would be too few for a ListNode
	assert_eq!(growth(8192 - align_of::<ListNode>()), Some(8192));
}

#[test]
fn growth_needed_ignores_a_free_block_that_does_not_end_the_heap() {
	let (mut list, start, _arena) = list(4096);
	let first = list.take_free_region(Layout::from_size_align(64, 8).unwrap()).unwrap();
	list.take_free_region(Layout::from_size_align(4096 - 64, 8).unwrap()).unwrap();
	unsafe { list.add_free_region(first.addr().get(), 64) };

	let layout = Layout::from_size_align(100, 8).unwrap();
	assert_eq!(list.growth_needed(start + 4096, layout, 4096), Some(4096));
}
