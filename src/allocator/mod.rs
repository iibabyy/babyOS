mod heap;
mod linked_list;
mod virtual_break;

use core::alloc::{
	GlobalAlloc,
	Layout,
};
use core::ops::Range;
use core::ptr::{
	self,
	NonNull,
};

pub use crate::allocator::heap::HeapStats;
use crate::allocator::heap::{
	KernelHeap,
	PageMapper,
};
use crate::allocator::virtual_break::VirtualBreak;
use crate::paging::page_directory::{
	PAGE_TABLES_ADDRESS,
	PageDirectory,
};
use crate::paging::pmm::{
	FRAME_SIZE,
	kfree,
	kmalloc,
};
use crate::shared::IrqMutex;

/// The global allocator, used by `alloc` types (`Box`, `Vec`, etc...) and by [vmalloc]
#[global_allocator]
pub static VIRTUAL_ALLOCATOR: LockedHeap = LockedHeap(IrqMutex::new(
	// Safety: the heap region overlaps nothing else (cf. the asserts below)
	unsafe { KernelHeap::new(HEAP_START_ADDRESS, MAX_HEAP_SIZE, KernelPages) },
));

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
const _: () = assert!(VBRK_START_ADDRESS + MAX_VBRK_SIZE <= PAGE_TABLES_ADDRESS);

static VIRTUAL_BREAK: IrqMutex<VirtualBreak<KernelPages>> = IrqMutex::new(
	// Safety: the vbrk region overlaps nothing else (cf. the asserts above)
	unsafe { VirtualBreak::new(VBRK_START_ADDRESS, MAX_VBRK_SIZE, KernelPages) },
);

/// [KernelHeap] behind an [IrqMutex], so we can use it as the global allocator
#[repr(transparent)]
pub struct LockedHeap(IrqMutex<KernelHeap<KernelPages>>);

unsafe impl GlobalAlloc for LockedHeap {
	unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
		self.0.lock().alloc(layout).map_or(ptr::null_mut(), NonNull::as_ptr)
	}

	unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
		let Some(ptr) = NonNull::new(ptr) else {
			return;
		};

		// Safety: the caller gives back a block that alloc() returned for `layout`
		unsafe { self.0.lock().dealloc(ptr, layout) };
	}
}

/// Maps the first [INITIAL_HEAP_SIZE] bytes of the heap
pub fn init_virtual_allocator() {
	assert!(VIRTUAL_ALLOCATOR.0.lock().grow_by(INITIAL_HEAP_SIZE), "Out of memory");
}

/// Returns the current [HeapStats]
pub fn heap_stats() -> HeapStats {
	VIRTUAL_ALLOCATOR.0.lock().stats()
}

/// Allocates `size` bytes of virtual memory from the kernel heap
///
/// Returns None if `size` is 0 or if the heap can't grow anymore.
///
/// The memory is aligned to 8 bytes. Free it with [vfree].
pub fn vmalloc(size: usize) -> Option<NonNull<u8>> {
	VIRTUAL_ALLOCATOR.0.lock().vmalloc(size)
}

/// Returns the size that was requested from [vmalloc] for `ptr`
///
/// Returns None if `ptr` was already freed and its memory hasn't been handed out again since.
///
/// # Safety
///  - `ptr` must have been returned by [vmalloc]
///  - if `ptr` was freed, its memory must not have been handed out again since
pub unsafe fn vsize(ptr: NonNull<u8>) -> Option<usize> {
	unsafe { VIRTUAL_ALLOCATOR.0.lock().vsize(ptr) }
}

/// Frees a [vmalloc] allocation
///
/// Returns false if `ptr` was already freed and its memory hasn't been handed out again since. It
/// also returns false if the header in front of `ptr` holds a size that doesn't fit in the heap.
///
/// # Safety
///  - `ptr` must have been returned by [vmalloc]
///  - if `ptr` was freed, its memory must not have been handed out again since
///  - nothing may use the allocation after this call
#[must_use]
pub unsafe fn vfree(ptr: NonNull<u8>) -> bool {
	unsafe { VIRTUAL_ALLOCATOR.0.lock().vfree(ptr) }
}

/// Moves the virtual break by `increment` bytes and returns its previous value
///
/// Like `sbrk`, it hands out one contiguous region of virtual memory, which goes from
/// [VBRK_START_ADDRESS] to the break. Growing the region hands out zeroed bytes, and shrinking it
/// unmaps the pages it doesn't cover anymore. `vbrk(0)` returns the current break without changing
/// anything.
///
/// Returns None if the break would leave the region, which holds at most [MAX_VBRK_SIZE] bytes, or
/// if physical memory runs out.
///
/// # Safety
///  - if `increment` is negative, nothing may use the memory between the new break and the old one
///    anymore
pub unsafe fn vbrk(increment: isize) -> Option<NonNull<u8>> {
	unsafe { VIRTUAL_BREAK.lock().adjust(increment) }
}

/// Maps the pages of the heap and of the [vbrk] region in the [PageDirectory], with frames from
/// the physical allocator
///
/// Note: paging must be turned on before the heap or the [vbrk] region grows (cf. [crate::init])
struct KernelPages;

impl PageMapper for KernelPages {
	unsafe fn map_new_pages(&mut self, pages: Range<usize>) -> bool {
		for vaddr in pages.clone().step_by(FRAME_SIZE) {
			if !unsafe { map_new_page(vaddr) } {
				// Safety: this call mapped the pages before `vaddr`, and nothing uses them yet
				unsafe { self.unmap_pages(pages.start..vaddr) };
				return false;
			}
		}

		true
	}

	unsafe fn unmap_pages(&mut self, pages: Range<usize>) {
		for vaddr in pages.step_by(FRAME_SIZE) {
			if let Some(frame) = unsafe { PageDirectory::unmap_page(vaddr as u32) } {
				kfree(frame);
			}
		}
	}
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
