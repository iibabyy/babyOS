/// xorshift64, so the random tests are the same on every run and need no dependency
pub struct Rng(pub u64);

impl Rng {
	pub fn next(&mut self) -> u64 {
		self.0 ^= self.0 << 13;
		self.0 ^= self.0 >> 7;
		self.0 ^= self.0 << 17;
		self.0
	}

	/// Returns a number in `0..n`
	pub fn below(&mut self, n: usize) -> usize {
		(self.next() % n as u64) as usize
	}
}
