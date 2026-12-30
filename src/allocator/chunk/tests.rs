use core::alloc::Layout;

use super::{
	ChunkHeader,
	FreeChunk,
};

// Same alignment as 0x1000 for every request below. Keep the entire modeled
// chunk in one allocation because plan_split computes its end pointer.
#[repr(C, align(64))]
struct Storage {
	chunk: FreeChunk,
	tail: [u8; 128 - size_of::<FreeChunk>()],
}

// Expected capacities exclude the header of each chunk.
fn check_plan(
	total: usize,
	size: usize,
	align: usize,
	expected: Option<(Option<usize>, usize, Option<usize>)>,
) {
	assert!((size_of::<FreeChunk>()..=128).contains(&total));
	let header = ChunkHeader::new(total - size_of::<ChunkHeader>(), None, None);
	let storage = Storage {
		chunk: FreeChunk::new(header, None, None),
		tail: [0; 128 - size_of::<FreeChunk>()],
	};
	let layout = Layout::from_size_align(size, align).unwrap();
	let plan = storage.chunk.plan_split(layout);
	assert_eq!(
		plan.map(|p| (p.prefix, p.allocation, p.suffix)),
		expected,
		"total={total}, size={size}, align={align}"
	);
}

#[test_case]
fn minimum_chunk_can_be_freed() {
	check_plan(32, 4, 4, Some((None, 16, None)));
}

#[test_case]
fn exact_fit() {
	check_plan(64, 48, 16, Some((None, 48, None)));
}

#[test_case]
fn one_byte_too_large() {
	check_plan(64, 49, 16, None);
}

#[test_case]
fn absorbs_short_suffix() {
	check_plan(64, 24, 8, Some((None, 48, None)));
}

#[test_case]
fn skips_short_prefix() {
	check_plan(96, 12, 32, Some((Some(32), 32, None)));
}

#[test_case]
fn keeps_both_neighbors() {
	check_plan(128, 12, 32, Some((Some(32), 16, Some(32))));
}

#[test_case]
fn keeps_minimum_suffix() {
	check_plan(64, 4, 4, Some((None, 16, Some(16))));
}

#[test_case]
fn alignment_leaves_no_valid_placement() {
	check_plan(64, 12, 32, None);
}
