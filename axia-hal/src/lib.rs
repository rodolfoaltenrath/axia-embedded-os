//! Platform contracts; no hardware addresses or concrete drivers.
#![no_std]
pub mod button;
pub mod clock;
pub mod touch;
pub mod video;
use axia_render::{Framebuffer, Rect};
use axia_telemetry::Sample;

/// Device-independent commands delivered in arrival order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    Next,
    Previous,
    Home,
    Engine,
    Trip,
    ToggleTheme,
    ToggleContrast,
}

/// A bounded FIFO for platform input or other `Copy` events.
///
/// No allocations or unsafe code are used. `push` returns the original item
/// if the queue is full, so the producer decides how to handle backpressure.
/// This type provides no synchronization: an interrupt-driven producer and
/// a consumer must protect every operation with a platform-specific critical section.
pub struct Queue<T: Copy, const N: usize> {
    slots: [Option<T>; N],
    head: usize,
    len: usize,
}
impl<T: Copy, const N: usize> Queue<T, N> {
    pub const fn new() -> Self {
        Self {
            slots: [None; N],
            head: 0,
            len: 0,
        }
    }
    pub const fn len(&self) -> usize {
        self.len
    }
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }
    pub const fn capacity(&self) -> usize {
        N
    }
    pub fn push(&mut self, item: T) -> Result<(), T> {
        if self.len == N {
            return Err(item);
        }
        // Compute (head + len) % N without overflowing usize.
        let index = if self.head >= N - self.len {
            self.head - (N - self.len)
        } else {
            self.head + self.len
        };
        self.slots[index] = Some(item);
        self.len += 1;
        Ok(())
    }
    pub fn pop(&mut self) -> Option<T> {
        if self.len == 0 {
            return None;
        }
        let result = self.slots[self.head].take();
        self.head = if self.head + 1 == N { 0 } else { self.head + 1 };
        self.len -= 1;
        result
    }
}
impl<T: Copy, const N: usize> Default for Queue<T, N> {
    fn default() -> Self {
        Self::new()
    }
}

/// A loss was detected; `discarded` counts queued items discarded during
/// recovery, not bytes or events lost before they entered the queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputLoss {
    pub discarded: usize,
}

/// Bounded FIFO for streams that must be resynchronized after known loss.
///
/// A full queue latches loss and rejects subsequent input until `pop` reports
/// it and discards every previously queued item. The producer may also call
/// `mark_lost` for a peripheral error or another externally detected loss.
/// This is a policy for a single ordered stream, not a synchronized queue or
/// a guarantee that unreported loss can be detected. Protect every operation
/// with the platform's critical section when sharing with interrupts.
pub struct LossAwareQueue<T: Copy, const N: usize> {
    queue: Queue<T, N>,
    lost: bool,
}
impl<T: Copy, const N: usize> LossAwareQueue<T, N> {
    pub const fn new() -> Self {
        Self {
            queue: Queue::new(),
            lost: false,
        }
    }

    /// A loss notification itself is pending work, even with an empty queue.
    pub const fn has_pending(&self) -> bool {
        self.lost || !self.queue.is_empty()
    }

    pub const fn has_loss(&self) -> bool {
        self.lost
    }

    pub const fn len(&self) -> usize {
        self.queue.len()
    }

    pub const fn capacity(&self) -> usize {
        self.queue.capacity()
    }

    /// Reports queued items only; use `has_pending` to include a loss event.
    pub const fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    /// Returns the unaccepted item, including while loss is pending.
    pub fn push(&mut self, item: T) -> Result<(), T> {
        if self.lost {
            return Err(item);
        }
        match self.queue.push(item) {
            Ok(()) => Ok(()),
            Err(item) => {
                self.lost = true;
                Err(item)
            }
        }
    }

    pub fn mark_lost(&mut self) {
        self.lost = true;
    }

    /// Loss takes priority over queued data; discard the queue before
    /// returning it. Subsequent calls can deliver newly accepted items.
    pub fn pop(&mut self) -> Result<Option<T>, InputLoss> {
        if self.lost {
            let discarded = self.queue.len();
            while self.queue.pop().is_some() {}
            self.lost = false;
            return Err(InputLoss { discarded });
        }
        Ok(self.queue.pop())
    }
}
impl<T: Copy, const N: usize> Default for LossAwareQueue<T, N> {
    fn default() -> Self {
        Self::new()
    }
}
/// A platform owns a persistent framebuffer and its input/telemetry queues.
/// Polls must be nonblocking. `framebuffer` must expose the same retained contents
/// between iterations, including after a failed presentation. Present must be
/// retryable: an error means the current framebuffer still needs presentation.
/// If its contents or identity change, coordinate the change with the kernel's
/// explicit framebuffer invalidation before the next iteration.
pub trait Platform {
    type PresentError;
    fn poll_input(&mut self) -> Option<Input>;
    fn take_telemetry(&mut self) -> Option<Sample>;
    /// Monotonic milliseconds in the same clock domain as Sample. None means unavailable.
    fn monotonic_ms(&mut self) -> Option<u64>;
    fn framebuffer(&mut self) -> Framebuffer<'_>;
    fn present(&mut self) -> Result<(), Self::PresentError>;
    /// Present a changed framebuffer region. The default submits the full
    /// frame. Implementations may clip the region and update only those pixels.
    /// On error, any part of the region may already have been presented, so a
    /// retry must safely replace the entire region with the retained pixels.
    fn present_damage(&mut self, _damage: Rect) -> Result<(), Self::PresentError> {
        self.present()
    }
}

/// A platform that can wait for input, telemetry or a monotonic deadline.
///
/// `wait_for_work` must atomically coordinate its final pending-work check with
/// entering sleep, so events arriving during that transition cannot be lost.
/// For `Some(deadline)`, it must arrange a wakeup no later than that deadline
/// in the `Platform::monotonic_ms` clock domain, or return an error if it cannot.
/// Actual execution after wakeup may be delayed by the platform or host; this
/// contract does not itself guarantee a hard real-time response.
/// `None` permits waiting indefinitely for input or telemetry. Spurious wakeups
/// are permitted. A platform must not rely on this method for synchronization
/// between producers and queues: that remains platform-specific.
pub trait WaitPlatform: Platform {
    type WaitError;
    fn wait_for_work(&mut self, deadline_ms: Option<u64>) -> Result<(), Self::WaitError>;
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fifo_wraparound_and_backpressure_preserve_items() {
        let mut queue = Queue::<Input, 3>::new();
        assert_eq!(queue.capacity(), 3);
        assert!(queue.is_empty());
        assert_eq!(queue.push(Input::Next), Ok(()));
        assert_eq!(queue.push(Input::Previous), Ok(()));
        assert_eq!(queue.push(Input::Home), Ok(()));
        assert_eq!(queue.push(Input::Trip), Err(Input::Trip));
        assert_eq!(queue.len(), 3);
        assert_eq!(queue.pop(), Some(Input::Next));
        assert_eq!(queue.push(Input::Trip), Ok(()));
        assert_eq!(queue.pop(), Some(Input::Previous));
        assert_eq!(queue.pop(), Some(Input::Home));
        assert_eq!(queue.pop(), Some(Input::Trip));
        assert_eq!(queue.pop(), None);
        assert!(queue.is_empty());
    }
    #[test]
    fn zero_capacity_is_safe() {
        let mut queue = Queue::<Input, 0>::new();
        assert_eq!(queue.push(Input::Home), Err(Input::Home));
        assert_eq!(queue.pop(), None);
        assert_eq!(queue.capacity(), 0);
    }

    #[test]
    fn loss_aware_queue_discards_pre_loss_data_before_accepting_more() {
        let mut queue = LossAwareQueue::<u8, 3>::new();
        assert_eq!(queue.capacity(), 3);
        assert!(!queue.has_pending());
        assert_eq!(queue.push(1), Ok(()));
        assert_eq!(queue.push(2), Ok(()));
        assert_eq!(queue.pop(), Ok(Some(1)));
        assert_eq!(queue.push(3), Ok(()));
        assert_eq!(queue.push(4), Ok(()));
        assert_eq!(queue.push(5), Err(5));
        assert!(queue.has_loss());
        assert_eq!(queue.push(6), Err(6));
        assert_eq!(queue.len(), 3);
        assert_eq!(queue.pop(), Err(InputLoss { discarded: 3 }));
        assert!(!queue.has_pending());
        assert_eq!(queue.pop(), Ok(None));
        assert_eq!(queue.push(7), Ok(()));
        assert_eq!(queue.pop(), Ok(Some(7)));
    }

    #[test]
    fn external_loss_and_zero_capacity_remain_visible_without_data() {
        let mut queue = LossAwareQueue::<u8, 2>::new();
        queue.mark_lost();
        queue.mark_lost();
        assert!(queue.is_empty());
        assert!(queue.has_pending());
        assert_eq!(queue.push(3), Err(3));
        assert_eq!(queue.pop(), Err(InputLoss { discarded: 0 }));
        assert_eq!(queue.push(4), Ok(()));
        queue.mark_lost();
        assert_eq!(queue.pop(), Err(InputLoss { discarded: 1 }));
        assert_eq!(queue.pop(), Ok(None));

        let mut empty = LossAwareQueue::<u8, 0>::new();
        assert_eq!(empty.push(8), Err(8));
        assert!(empty.has_pending());
        assert_eq!(empty.pop(), Err(InputLoss { discarded: 0 }));
        assert!(!empty.has_pending());
    }
    #[test]
    fn repeated_wraparound_preserves_fifo_order() {
        let mut queue = Queue::<u32, 7>::new();
        for cycle in 0..1000 {
            for offset in 0..7 {
                assert_eq!(queue.push(cycle * 7 + offset), Ok(()));
            }
            for offset in 0..7 {
                assert_eq!(queue.pop(), Some(cycle * 7 + offset));
            }
        }
        assert!(queue.is_empty());
    }
}
