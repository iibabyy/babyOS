use core::alloc::Layout;
use core::cmp::max;
use core::ptr::NonNull;

use crate::shared::align_up;

const _: () = assert!(size_of::<FreeChunk>() > size_of::<ChunkHeader>());

/// Header of a chunk in memory, stored in a linked list.
#[repr(align(16))]
#[derive(Debug, Default)]
#[cfg_attr(debug_assertions, derive(Eq, PartialEq))]
pub struct ChunkHeader {
	/// The previous chunk in the list
	prev: Option<NonNull<Self>>,

	/// The next chunk in the list
	next: Option<NonNull<Self>>,

	/// The chunk's data capacity in bytes (excluding the header)
	capacity: usize,

	/// Whether the chunk is used
	used: bool,
}

impl ChunkHeader {
	pub fn new(capacity: usize, prev: Option<NonNull<Self>>, next: Option<NonNull<Self>>) -> Self {
		Self {
			prev,
			next,
			capacity,
			used: false,
		}
	}

	/// The size of the chunk **including** the header
	pub fn total_size(&self) -> usize {
		self.capacity + size_of::<Self>()
	}

	/// Returns a pointer on the chunk's data, which is also the end of the [ChunkHeader]
	pub fn data_ptr(&self) -> *mut u8 {
		unsafe { (self as *const Self as *mut u8).add(size_of::<Self>()) }
	}

	/// Returns a pointer on the very end of the chunk.
	///
	/// Returns `None` on overflow.
	pub fn end_ptr(&self) -> Option<*mut u8> {
		self.data_ptr().addr().checked_add(self.capacity).map(|addr| addr as *mut u8)
	}
}

/// A free chunk of memory, stored in a linked list.
///
/// Note that the [FreeChunk] linked list is different from the [ChunkHeader] one.
/// This linked list is stored in the chunk's bodies; so fields ordering matter, as its next/prev
/// pointers need to be after the header.
#[repr(C, align(16))]
#[derive(Debug, Default)]
#[cfg_attr(debug_assertions, derive(Eq, PartialEq))]
pub struct FreeChunk {
	/// The chunk's header
	header: ChunkHeader,

	/// The previous free chunk in the list
	prev: Option<NonNull<Self>>,

	/// The next free chunk in the list
	next: Option<NonNull<Self>>,
}

impl FreeChunk {
	pub fn new(
		header: ChunkHeader,
		prev: Option<NonNull<Self>>,
		next: Option<NonNull<Self>>,
	) -> Self {
		Self {
			header,
			prev,
			next,
		}
	}

	fn plan_split(&self, layout: Layout) -> Option<SplitChunkCapacities> {
		let align = max(layout.align(), align_of::<ChunkHeader>());
		let min_allocation_capacity = max(layout.size(), min_chunk_capacity());

		// every chunk's start address must at least be aligned on `align_of<ChunkHeader>()`,
		// so every allocation's end address must have the same alignment.
		let aligned_allocation_capacity =
			min_allocation_capacity.checked_next_multiple_of(align_of::<ChunkHeader>())?;

		let is_already_aligned = self.header.data_ptr().addr().is_multiple_of(layout.align());

		let prefix = match is_already_aligned {
			true => None,
			false => {
				let min_prefix_end =
					self.header.data_ptr().addr().checked_add(min_chunk_capacity())?;
				let min_allocation_data_start =
					min_prefix_end.checked_add(size_of::<ChunkHeader>())?;
				let allocation_data_start =
					min_allocation_data_start.checked_next_multiple_of(align)?;
				let allocation_header_start =
					allocation_data_start.checked_sub(size_of::<ChunkHeader>())?;
				let prefix_capacity =
					allocation_header_start.checked_sub(self.header.data_ptr().addr())?;
				Some(prefix_capacity)
			}
		};

		let allocation_data_start = match prefix {
			None => self.header.data_ptr().addr(),
			Some(capacity) => self
				.header
				.data_ptr()
				.addr()
				.checked_add(capacity)?
				.checked_add(size_of::<ChunkHeader>())?,
		};

		let min_allocation_end = allocation_data_start.checked_add(aligned_allocation_capacity)?;

		let available_space = self.header.end_ptr()?.addr().checked_sub(min_allocation_end)?;

		// check if there is enough available space for another chunk
		let suffix = match available_space < min_chunk_total_size() {
			true => None,
			false => {
				let suffix_capacity = available_space.checked_sub(size_of::<ChunkHeader>())?;
				Some(suffix_capacity)
			}
		};

		let mut allocation = aligned_allocation_capacity;

		// if there is no suffix, we merge the available space into the allocation
		if suffix.is_none() {
			allocation = allocation.checked_add(available_space)?;
		}

		Some(SplitChunkCapacities {
			prefix,
			allocation,
			suffix,
		})
	}

	fn as_ptr(&self) -> NonNull<Self> {
		NonNull::from_ref(self)
	}
}

/// Stores the capacities of the split chunks
pub struct SplitChunkCapacities {
	prefix: Option<usize>,
	allocation: usize,
	suffix: Option<usize>,
}

/// Returns the minimum capacity of a chunk
///
/// It's basically the size of the pointers stored in the chunk's body by [FreeChunk]
pub const fn min_chunk_capacity() -> usize {
	min_chunk_total_size() - size_of::<ChunkHeader>()
}

/// Returns the minimum total size of a chunk
///
/// It's basically the size of a [FreeChunk]
pub const fn min_chunk_total_size() -> usize {
	size_of::<FreeChunk>()
}

#[cfg(test)]
mod tests;
