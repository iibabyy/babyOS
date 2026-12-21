use std::alloc::Layout;
use std::cell::RefCell;
use std::ptr::NonNull;
use std::rc::Rc;

use super::arena::{
	Arena,
	ArenaPages,
};
use super::rng::Rng;
use crate::allocator::heap::KernelHeap;
use crate::paging::pmm::FRAME_SIZE;

const KIB: usize = 1024;

/// "VMAL", the magic value of a live vmalloc header
const VMALLOC_MAGIC: u32 = 0x564d_414c;

/// Same layout as the kernel's VmallocHeader
#[repr(C, align(8))]
struct ForgedHeader {
	magic: u32,
	size: usize,
}

/// A heap over an arena of `max_size` bytes, with `initial` bytes mapped like at boot
fn heap(initial: usize, max_size: usize) -> (KernelHeap<ArenaPages>, Rc<RefCell<Arena>>) {
	let arena = Arena::new(max_size, max_size / FRAME_SIZE);
	let start = arena.borrow().start;

	let mut heap = unsafe { KernelHeap::new(start, max_size, ArenaPages(arena.clone())) };
	assert!(heap.grow_by(initial));
	(heap, arena)
}

#[test]
fn vmalloc_vsize_and_vfree() {
	let (mut heap, _arena) = heap(16 * KIB, 64 * KIB);
	let initial = heap.stats();

	let a = heap.vmalloc(100).unwrap();
	let b = heap.vmalloc(3000).unwrap();
	assert!(a.addr().get().is_multiple_of(8) && b.addr().get().is_multiple_of(8));
	assert!(heap.vmalloc(0).is_none());

	unsafe {
		assert_eq!(heap.vsize(a), Some(100));
		assert_eq!(heap.vsize(b), Some(3000));
		a.write_bytes(0xa5, 100);
		b.write_bytes(0x5a, 3000);
		assert_eq!(heap.vsize(a), Some(100));

		assert!(heap.vfree(a));
		assert!(heap.vfree(b));
	}
	assert_eq!(heap.stats(), initial);
}

#[test]
fn vfree_and_vsize_reject_a_freed_allocation() {
	let (mut heap, _arena) = heap(16 * KIB, 64 * KIB);

	// once freed, the block starts the last free block, so a ListNode overwrites the header
	let ptr = heap.vmalloc(128).unwrap();
	unsafe {
		assert!(heap.vfree(ptr));
		assert!(!heap.vfree(ptr), "a double free must be rejected");
		assert_eq!(heap.vsize(ptr), None);
	}
	assert_eq!(heap.stats().free_blocks, 1);
}

#[test]
fn vfree_rejects_an_allocation_merged_into_a_free_block() {
	let (mut heap, _arena) = heap(16 * KIB, 64 * KIB);

	let a = heap.vmalloc(64).unwrap();
	let b = heap.vmalloc(64).unwrap();
	let _c = heap.vmalloc(64).unwrap();
	unsafe {
		assert!(heap.vfree(a));
		// `b` merges into the free block of `a`, so its header is inside a free block
		assert!(heap.vfree(b));
		assert!(!heap.vfree(b));
		assert_eq!(heap.vsize(b), None);
	}
}

/// Writes a header that holds the magic value and `size` at the start of `data`, as if
/// `data + size_of::<ForgedHeader>()` came from vmalloc, and returns that pointer
unsafe fn forge_header(data: NonNull<u8>, size: usize) -> NonNull<u8> {
	unsafe {
		data.cast::<ForgedHeader>().write(ForgedHeader {
			magic: VMALLOC_MAGIC,
			size,
		});
		data.add(size_of::<ForgedHeader>())
	}
}

#[test]
fn vfree_rejects_a_header_with_a_size_past_the_heap() {
	let (mut heap, _arena) = heap(16 * KIB, 64 * KIB);
	let data = heap.vmalloc(64).unwrap();
	let before = heap.stats();

	unsafe {
		let forged = forge_header(data, 0x7000_0000);
		assert_eq!(heap.vsize(forged), None);
		assert!(!heap.vfree(forged));
	}
	assert_eq!(heap.stats(), before);
}

#[test]
fn vfree_rejects_a_header_whose_block_overlaps_a_free_block() {
	let (mut heap, _arena) = heap(16 * KIB, 64 * KIB);
	let data = heap.vmalloc(256).unwrap();
	let before = heap.stats();

	// the block of `data` is followed by free memory, and this size reaches into it
	unsafe {
		let forged = forge_header(data, 1024);
		assert_eq!(heap.vsize(forged), None);
		assert!(!heap.vfree(forged));
	}
	assert_eq!(heap.stats(), before);
}

#[test]
fn vfree_rejects_a_header_whose_block_ends_past_the_mapped_heap() {
	// the heap is full, so no free block follows `data`, and only the end of the mapped heap is
	// left to reject this size
	let (mut heap, _arena) = heap(4 * KIB, 64 * KIB);
	let data = heap.vmalloc(4 * KIB - size_of::<ForgedHeader>()).unwrap();
	let before = heap.stats();
	assert_eq!(before.free_bytes, 0);

	unsafe {
		let forged = forge_header(data.sub(size_of::<ForgedHeader>()), 8 * KIB);
		assert_eq!(forged, data);
		assert_eq!(heap.vsize(forged), None);
		assert!(!heap.vfree(forged));
	}
	assert_eq!(heap.stats(), before);
}

#[test]
fn vfree_rejects_a_header_of_size_zero() {
	let (mut heap, _arena) = heap(16 * KIB, 64 * KIB);
	let data = heap.vmalloc(64).unwrap();
	let before = heap.stats();

	unsafe {
		let forged = forge_header(data, 0);
		assert_eq!(heap.vsize(forged), None);
		assert!(!heap.vfree(forged));
	}
	assert_eq!(heap.stats(), before);
}

#[test]
fn growing_counts_the_free_block_at_the_end() {
	// 256 KiB from a 128 KiB heap, all free, needs 260 KiB mapped in total, not 388 KiB
	let (mut heap, _arena) = heap(128 * KIB, 512 * KIB);

	let ptr = heap.vmalloc(256 * KIB).unwrap();
	assert_eq!(heap.stats().mapped_bytes, 260 * KIB);
	unsafe { assert!(heap.vfree(ptr)) };
}

#[test]
fn a_free_block_at_the_end_counts_toward_the_size_limit() {
	// freeing 32 MiB and then asking for 33 MiB under the 64 MiB limit, scaled down
	let (mut heap, _arena) = heap(4 * KIB, 64 * KIB);

	let half = heap.vmalloc(32 * KIB).unwrap();
	unsafe { assert!(heap.vfree(half)) };

	assert!(heap.vmalloc(48 * KIB).is_some());
	assert!(heap.stats().mapped_bytes <= 64 * KIB);
}

#[test]
fn the_heap_never_grows_past_its_size_limit() {
	// the arena has room past the limit, so only the limit can stop the heap
	let arena = Arena::new(64 * KIB, 64 * KIB / FRAME_SIZE);
	let start = arena.borrow().start;
	let mut heap = unsafe { KernelHeap::new(start, 16 * KIB, ArenaPages(arena.clone())) };
	assert!(heap.grow_by(4 * KIB));

	assert!(!heap.grow_by(16 * KIB));
	assert!(heap.vmalloc(16 * KIB).is_none());
	assert_eq!(heap.stats().mapped_bytes, 4 * KIB);

	assert!(heap.grow_by(12 * KIB));
	assert!(!heap.grow_by(FRAME_SIZE));
	assert_eq!(arena.borrow().mapped_pages(), 16 * KIB / FRAME_SIZE);
}

#[test]
fn growing_leaves_room_for_a_list_node_before_the_allocation() {
	// On i686, a ListNode is 8 bytes and 4-aligned. The first allocation leaves a free block of 12
	// bytes at the end of the heap, 4 bytes before an 8-aligned address. Those 4 bytes couldn't
	// hold a ListNode, so an 8-aligned allocation starts 12 bytes into the block. With this size,
	// it then ends 8 bytes past the next page, so the heap has to grow by two pages
	let (mut heap, _arena) = heap(FRAME_SIZE, 64 * KIB);
	heap.alloc(Layout::from_size_align(FRAME_SIZE - 12, 4).unwrap()).unwrap();
	#[cfg(target_pointer_width = "32")]
	assert_eq!(heap.stats().free_bytes, 12);

	let layout = Layout::from_size_align(FRAME_SIZE + 8, 8).unwrap();
	assert!(heap.alloc(layout).is_some(), "the heap grew too little for {layout:?}");
}

#[test]
fn an_allocation_always_fits_after_the_heap_grows_once() {
	// sizes around a page boundary leave 0 to 7 bytes after the allocation, which can't hold a
	// ListNode, so the growth has to account for them
	for align in [8, 64, FRAME_SIZE] {
		for size in (FRAME_SIZE - 32..FRAME_SIZE + 32).step_by(4) {
			for offset in [0, 24] {
				let (mut heap, _arena) = heap(FRAME_SIZE, 64 * KIB);
				if offset > 0 {
					heap.alloc(Layout::from_size_align(offset, 8).unwrap()).unwrap();
				}
				let mapped_before = heap.stats().mapped_bytes;

				let layout = Layout::from_size_align(size, align).unwrap();
				let ptr = heap.alloc(layout).unwrap_or_else(|| panic!("{layout:?} doesn't fit"));
				assert!(ptr.addr().get().is_multiple_of(align));

				let grown = heap.stats().mapped_bytes - mapped_before;
				assert!(grown <= size + align + FRAME_SIZE, "{layout:?} grew the heap by {grown}");
			}
		}
	}
}

#[test]
fn a_failed_growth_leaves_the_heap_unchanged() {
	let (mut heap, arena) = heap(16 * KIB, 64 * KIB);
	let before = heap.stats();
	arena.borrow_mut().frames_left = 2;

	assert!(heap.vmalloc(32 * KIB).is_none());
	assert_eq!(heap.stats(), before);
	assert_eq!(arena.borrow().frames_left, 2);
	assert_eq!(arena.borrow().mapped_pages(), 4);
}

#[test]
fn random_allocations_keep_their_bytes_and_merge_back() {
	let (mut heap, _arena) = heap(4 * KIB, 256 * KIB);
	let mut rng = Rng(0x2545_f491_4f6c_dd1d);
	let mut live: Vec<(NonNull<u8>, Layout, u8)> = Vec::new();

	for step in 0..400u32 {
		if live.is_empty() || rng.below(3) != 0 {
			let size = 1 + rng.below(2000);
			let align = [1, 4, 8, 16, 64, 256, FRAME_SIZE][rng.below(7)];
			let layout = Layout::from_size_align(size, align).unwrap();
			let Some(ptr) = heap.alloc(layout) else {
				continue;
			};
			assert!(ptr.addr().get().is_multiple_of(align));

			let tag = step as u8;
			unsafe { ptr.write_bytes(tag, size) };
			live.push((ptr, layout, tag));
		} else {
			let (ptr, layout, tag) = live.swap_remove(rng.below(live.len()));
			for i in 0..layout.size() {
				assert_eq!(unsafe { ptr.add(i).read() }, tag, "byte {i} of an allocation changed");
			}
			unsafe { heap.dealloc(ptr, layout) };
		}

		let stats = heap.stats();
		assert!(stats.free_bytes <= stats.mapped_bytes);
	}

	for (ptr, layout, _) in live {
		unsafe { heap.dealloc(ptr, layout) };
	}
	let stats = heap.stats();
	assert_eq!(stats.free_blocks, 1);
	assert_eq!(stats.free_bytes, stats.mapped_bytes);
}
