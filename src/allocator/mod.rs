mod linked_list;

use core::alloc::{
	GlobalAlloc,
	Layout,
};
use core::ops::Range;
use core::ptr::{
	self,
	NonNull,
};

use crate::allocator::linked_list::{
	LinkedListAllocator,
	ListNode,
	block_layout,
};
use crate::paging::page_directory::PageDirectory;
use crate::paging::pmm::{
	FRAME_SIZE,
	kfree,
	kmalloc,
};
use crate::shared::IrqMutex;

/// The global allocator, used by `alloc` types (`Box`, `Vec`, etc...) and by [vmalloc]
#[global_allocator]
pub static VIRTUAL_ALLOCATOR: LockedHeap = LockedHeap::empty();

/// We choose this address to be:
///  - far from the kernel code (0x00100000, cf. [crate::paging::kernel_start])
///  - far from the VGA buffer (0xB8000, cf. [crate::vga::VGA_BUFFER_ADDRESS])
///  - far below the recursive page tables (0xFFC00000, cf.
///    [crate::paging::page_directory::PAGE_TABLES_ADDRESS])
///
/// By doing this, we can grow upward without colliding with used memory spaces
const HEAP_START_ADDRESS: usize = 0xd000_0000;

/// Number of bytes mapped for the heap at boot
const INITIAL_HEAP_SIZE: usize = 128 * 1024;

/// The heap grows on demand up to this size
const MAX_HEAP_SIZE: usize = 64 * 1024 * 1024;

/// Start of the region handed out by [vbrk]
///
/// It starts 64 MiB after the highest address the heap can reach, so the two regions never
/// overlap.
const VBRK_START_ADDRESS: usize = 0xd800_0000;

/// The [vbrk] region grows up to this size
const MAX_VBRK_SIZE: usize = 128 * 1024 * 1024;

const _: () = assert!(HEAP_START_ADDRESS.is_multiple_of(FRAME_SIZE));
const _: () = assert!(HEAP_START_ADDRESS + MAX_HEAP_SIZE <= VBRK_START_ADDRESS);
const _: () = assert!(VBRK_START_ADDRESS.is_multiple_of(FRAME_SIZE));

/// Value stored in [VmallocHeader::magic] while a [vmalloc] allocation is live ("VMAL" in ASCII)
const VMALLOC_MAGIC: u32 = 0x564d_414c;

static VIRTUAL_BREAK: IrqMutex<VirtualBreak> = IrqMutex::new(VirtualBreak::new());

/// Heap usage, as returned by [heap_stats]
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
	/// Bytes in use: allocations, plus [vmalloc] headers and alignment padding
	pub const fn used_bytes(self) -> usize {
		self.mapped_bytes.saturating_sub(self.free_bytes)
	}
}

/// The heap state behind [LockedHeap]
pub struct KernelHeap {
	allocator: LinkedListAllocator,

	/// End of the mapped part of the heap, which spans `HEAP_START_ADDRESS..mapped_end`
	mapped_end: usize,
}

impl KernelHeap {
	const fn new() -> Self {
		Self {
			allocator: LinkedListAllocator::new(),
			mapped_end: HEAP_START_ADDRESS,
		}
	}

	/// Maps at least `min_bytes` more bytes at the end of the heap and adds them to the free list
	///
	/// Returns false if the heap would exceed [MAX_HEAP_SIZE] or if physical memory runs out. The
	/// heap is unchanged in that case.
	fn grow_by(&mut self, min_bytes: usize) -> bool {
		let Some(added_bytes) = min_bytes.max(1).checked_next_multiple_of(FRAME_SIZE) else {
			return false;
		};
		let Some(new_end) = self.mapped_end.checked_add(added_bytes) else {
			return false;
		};
		if new_end > HEAP_START_ADDRESS + MAX_HEAP_SIZE {
			return false;
		}

		// Safety: the pages after `mapped_end` belong to the heap and are not mapped yet
		if !unsafe { map_new_pages(self.mapped_end..new_end) } {
			return false;
		}

		// Safety: the pages were just mapped, and nothing uses them
		unsafe { self.allocator.add_free_region(self.mapped_end, added_bytes) };
		self.mapped_end = new_end;
		true
	}
}

/// [KernelHeap] behind an [IrqMutex], so we can use it as the global allocator
#[repr(transparent)]
pub struct LockedHeap(pub IrqMutex<KernelHeap>);

impl LockedHeap {
	/// Creates an empty heap; [init_virtual_allocator] maps its first pages
	pub const fn empty() -> Self {
		Self(IrqMutex::new(KernelHeap::new()))
	}
}

unsafe impl GlobalAlloc for LockedHeap {
	unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
		let mut heap = self.0.lock();

		if let Some(ptr) = heap.allocator.take_free_region(layout) {
			return ptr.as_ptr();
		}

		// No free block is large enough, so we grow the heap by enough bytes for the block, the
		// padding needed to align it, and a ListNode for the free bytes left after it
		let needed =
			layout.size().saturating_add(layout.align()).saturating_add(size_of::<ListNode>());
		if heap.grow_by(needed) {
			return heap
				.allocator
				.take_free_region(layout)
				.map_or(ptr::null_mut(), NonNull::as_ptr);
		}

		ptr::null_mut()
	}

	unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
		let Some(block) = block_layout(layout) else {
			return;
		};

		let mut heap = self.0.lock();
		// Safety: the caller gives back a block that alloc() took out of the heap
		unsafe { heap.allocator.add_free_region(ptr as usize, block.size()) };
	}
}

/// Maps the first [INITIAL_HEAP_SIZE] bytes of the heap
pub fn init_virtual_allocator() {
	let mut heap = VIRTUAL_ALLOCATOR.0.lock();
	assert!(heap.grow_by(INITIAL_HEAP_SIZE), "Out of memory");
}

/// Returns the current [HeapStats]
pub fn heap_stats() -> HeapStats {
	let heap = VIRTUAL_ALLOCATOR.0.lock();
	let free = heap.allocator.stats();

	HeapStats {
		mapped_bytes: heap.mapped_end - HEAP_START_ADDRESS,
		free_bytes: free.free_bytes,
		free_blocks: free.free_blocks,
		largest_free_block: free.largest_free_block,
	}
}

/// Header that [vmalloc] writes in front of each allocation
#[repr(C, align(8))]
struct VmallocHeader {
	/// [VMALLOC_MAGIC] while the allocation is live
	magic: u32,

	/// Size requested by the caller of [vmalloc]
	size: usize,
}

/// Allocates `size` bytes of virtual memory from the kernel heap
///
/// Returns None if `size` is 0 or if the heap can't grow anymore.
///
/// The memory is aligned to 8 bytes. Free it with [vfree].
pub fn vmalloc(size: usize) -> Option<NonNull<u8>> {
	if size == 0 {
		return None;
	}

	let block = NonNull::new(unsafe { VIRTUAL_ALLOCATOR.alloc(vmalloc_layout(size)?) })?;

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

/// Returns the size that was requested from [vmalloc] for `ptr`
///
/// Returns None if `ptr` was already freed and its memory hasn't been reused since, because
/// [vfree] clears the magic value of the header.
///
/// # Safety
///  - `ptr` must have been returned by [vmalloc]
pub unsafe fn vsize(ptr: NonNull<u8>) -> Option<usize> {
	let header = vmalloc_header(ptr)?;
	Some(unsafe { header.read() }.size)
}

/// Frees a [vmalloc] allocation
///
/// Returns false if `ptr` was already freed and its memory hasn't been reused since.
///
/// # Safety
///  - `ptr` must have been returned by [vmalloc]
///  - nothing may use the allocation after this call
#[must_use]
pub unsafe fn vfree(ptr: NonNull<u8>) -> bool {
	let Some(header) = vmalloc_header(ptr) else {
		return false;
	};
	let Some(layout) = vmalloc_layout(unsafe { header.read() }.size) else {
		return false;
	};

	unsafe {
		// clear the magic value, so a second vfree() of `ptr` fails
		(*header.as_ptr()).magic = 0;
		VIRTUAL_ALLOCATOR.dealloc(header.as_ptr().cast(), layout);
	}
	true
}

/// Layout of a [vmalloc] block: the header followed by `size` bytes
fn vmalloc_layout(size: usize) -> Option<Layout> {
	let total_size = size.checked_add(size_of::<VmallocHeader>())?;
	Layout::from_size_align(total_size, align_of::<VmallocHeader>()).ok()
}

/// Returns the header in front of `ptr` if it belongs to a live [vmalloc] allocation
///
/// We check that the header lies in the mapped heap and holds [VMALLOC_MAGIC]. [vfree] clears the
/// magic value, so this catches a double free. The check can be fooled, because any heap memory
/// that holds the magic value passes it.
fn vmalloc_header(ptr: NonNull<u8>) -> Option<NonNull<VmallocHeader>> {
	let addr = ptr.as_ptr() as usize;
	let header_addr = addr.checked_sub(size_of::<VmallocHeader>())?;
	let mapped_end = VIRTUAL_ALLOCATOR.0.lock().mapped_end;

	if header_addr < HEAP_START_ADDRESS
		|| addr >= mapped_end
		|| !header_addr.is_multiple_of(align_of::<VmallocHeader>())
	{
		return None;
	}

	let header = NonNull::new(header_addr as *mut VmallocHeader)?;
	let magic = unsafe { header.read() }.magic;
	(magic == VMALLOC_MAGIC).then_some(header)
}

/// End of the region handed out by [vbrk]
///
/// The pages from [VBRK_START_ADDRESS] to the break, rounded up to a page, are mapped.
struct VirtualBreak {
	current: usize,
}

impl VirtualBreak {
	const fn new() -> Self {
		Self {
			current: VBRK_START_ADDRESS,
		}
	}

	fn adjust(&mut self, increment: isize) -> Option<NonNull<u8>> {
		let old_brk = self.current;
		let new_brk = old_brk.checked_add_signed(increment)?;
		if !(VBRK_START_ADDRESS..=VBRK_START_ADDRESS + MAX_VBRK_SIZE).contains(&new_brk) {
			return None;
		}

		let old_end = old_brk.next_multiple_of(FRAME_SIZE);
		let new_end = new_brk.next_multiple_of(FRAME_SIZE);

		if new_end > old_end {
			// Safety: the pages after the old break are not mapped
			if !unsafe { map_new_pages(old_end..new_end) } {
				return None;
			}
		} else {
			// Safety: the caller gives back the memory after the new break
			unsafe { unmap_pages(new_end..old_end) };
		}

		self.current = new_brk;
		NonNull::new(old_brk as *mut u8)
	}
}

/// Moves the virtual break by `increment` bytes and returns its previous value
///
/// Like `sbrk`, it hands out one contiguous region of virtual memory, which goes from
/// [VBRK_START_ADDRESS] to the break. Growing the region maps zeroed frames, and shrinking it
/// unmaps them. `vbrk(0)` returns the current break without changing anything.
///
/// Returns None if the break would leave the region, which holds at most [MAX_VBRK_SIZE] bytes, or
/// if physical memory runs out.
pub fn vbrk(increment: isize) -> Option<NonNull<u8>> {
	VIRTUAL_BREAK.lock().adjust(increment)
}

/// Maps a zeroed physical frame at each page of `pages`
///
/// Returns false if physical memory runs out. In that case, we unmap the pages mapped by this call
/// and free their frames, and [PageDirectory::unmap_page] frees the page tables they leave empty,
/// so nothing changes.
///
/// # Safety
///  - Paging must be turned on
///  - `pages` must be page-aligned, and none of its pages may be mapped
unsafe fn map_new_pages(pages: Range<usize>) -> bool {
	for vaddr in pages.clone().step_by(FRAME_SIZE) {
		if !unsafe { map_new_page(vaddr) } {
			// Safety: this call mapped the pages before `vaddr`, and nothing uses them yet
			unsafe { unmap_pages(pages.start..vaddr) };
			return false;
		}
	}

	true
}

/// Maps a zeroed physical frame at `vaddr`
///
/// Returns false if there is no free frame for the page, or for the page table it needs. Nothing
/// changes in that case.
///
/// # Safety
///  - Paging must be turned on
///  - `vaddr` must be page-aligned and not mapped
unsafe fn map_new_page(vaddr: usize) -> bool {
	let Some(frame) = kmalloc() else {
		return false;
	};

	if !unsafe { PageDirectory::map_page(vaddr as u32, frame, false, true) } {
		kfree(frame);
		return false;
	}

	unsafe { ptr::write_bytes(vaddr as *mut u8, 0, FRAME_SIZE) };
	true
}

/// Unmaps each page of `pages` and frees its physical frame
///
/// # Safety
///  - Paging must be turned on
///  - every page of `pages` must be mapped, and nothing may use them anymore
unsafe fn unmap_pages(pages: Range<usize>) {
	for vaddr in pages.step_by(FRAME_SIZE) {
		if let Some(frame) = unsafe { PageDirectory::unmap_page(vaddr as u32) } {
			kfree(frame);
		}
	}
}
