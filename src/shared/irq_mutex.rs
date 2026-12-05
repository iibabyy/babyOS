use core::mem::ManuallyDrop;

use spin::{
	Mutex,
	MutexGuard,
};

use crate::idt::interrupts::{
	are_interrupts_enabled,
	disable_hardware_interrupts,
	enable_hardware_interrupts,
};

pub struct IrqMutex<T> {
	inner: spin::Mutex<T>,
}

impl<T> IrqMutex<T> {
	pub const fn new(value: T) -> Self {
		Self {
			inner: Mutex::new(value),
		}
	}

	pub fn lock(&self) -> IrqMutexGuard<'_, T> {
		let interrupts_were_enabled = are_interrupts_enabled();
		if interrupts_were_enabled {
			disable_hardware_interrupts();
		}

		let guard = self.inner.lock();

		IrqMutexGuard {
			guard: ManuallyDrop::new(guard),
			interrupts_were_enabled,
		}
	}
}

pub struct IrqMutexGuard<'a, T> {
	guard: ManuallyDrop<MutexGuard<'a, T>>,
	interrupts_were_enabled: bool,
}

impl<'a, T> Drop for IrqMutexGuard<'a, T> {
	fn drop(&mut self) {
		// SAFETY: self.guard has not already been dropped
		unsafe {
			ManuallyDrop::drop(&mut self.guard);
		}

		if self.interrupts_were_enabled {
			enable_hardware_interrupts();
		}
	}
}

impl<'a, T> core::ops::Deref for IrqMutexGuard<'a, T> {
	type Target = T;

	fn deref(&self) -> &Self::Target {
		&self.guard
	}
}

impl<'a, T> core::ops::DerefMut for IrqMutexGuard<'a, T> {
	fn deref_mut(&mut self) -> &mut Self::Target {
		&mut self.guard
	}
}
