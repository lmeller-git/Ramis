//! Raw task queues used in schedulers

use alloc::collections::VecDeque;

use ramis_core::{SyncQueue, sync::Mutex};

#[derive(Debug)]
/// A `VecDeque` behind a Mutex
pub struct LockedVecDeque<T>(Mutex<VecDeque<T>>);

impl<T> LockedVecDeque<T> {
    /// Constructs a new `LockedVecDeque`
    #[allow(dead_code)]
    #[must_use]
    #[inline]
    pub fn new() -> Self {
        Self(Mutex::new(VecDeque::new()))
    }

    /// Constructs a new `VecDeque` with cpacity cap
    #[allow(dead_code)]
    #[must_use]
    #[inline]
    pub fn with_capacity(cap: usize) -> Self {
        Self(Mutex::new(VecDeque::with_capacity(cap)))
    }
}

impl<T> Default for LockedVecDeque<T> {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

impl<T> AsRef<Mutex<VecDeque<T>>> for LockedVecDeque<T> {
    #[inline]
    fn as_ref(&self) -> &Mutex<VecDeque<T>> {
        &self.0
    }
}

impl<T> SyncQueue<T> for LockedVecDeque<T> {
    #[inline]
    fn push(&self, item: T) -> Result<(), T> {
        self.as_ref().lock().push_back(item);
        Ok(())
    }

    #[inline]
    fn pop(&self) -> Option<T> {
        self.as_ref().lock().pop_front()
    }

    #[inline]
    fn force_push(&self, item: T) {
        _ = self.push(item);
    }

    #[inline]
    fn clear(&self) {
        self.as_ref().lock().clear();
    }

    #[inline]
    fn len(&self) -> usize {
        self.as_ref().lock().len()
    }

    #[inline]
    fn capacity(&self) -> usize {
        // this queue grows on demand
        usize::MAX
    }

    #[inline]
    fn is_empty(&self) -> bool {
        self.as_ref().lock().is_empty()
    }

    #[inline]
    fn is_full(&self) -> bool {
        false
    }
}

#[cfg(feature = "bounded")]
pub mod bounded {
    //! Bounded queues for tasks
    use nblf_queue::{MPMCQueue, PooledQueue, core::slots::Tagged64};

    use super::SyncQueue;
    /// A bounded lock free queue
    pub struct NBLFQ<T>(PooledQueue<T, Tagged64>);

    impl<T> NBLFQ<T> {
        /// Constructs a new NBLFQ, bounded by size
        #[allow(dead_code)]
        #[must_use]
        #[inline]
        pub fn new(size: usize) -> Self {
            Self(PooledQueue::with_slot::<Tagged64>(size))
        }
    }

    impl<T> AsRef<PooledQueue<T, Tagged64>> for NBLFQ<T> {
        #[inline]
        fn as_ref(&self) -> &PooledQueue<T, Tagged64> {
            &self.0
        }
    }

    impl<T> SyncQueue<T> for NBLFQ<T> {
        #[inline]
        fn push(&self, item: T) -> Result<(), T> {
            self.as_ref().push(item)
        }

        #[inline]
        fn pop(&self) -> Option<T> {
            self.as_ref().pop()
        }

        #[inline]
        fn force_push(&self, item: T) {
            _ = self.as_ref().force_push(item);
        }

        #[inline]
        fn clear(&self) {
            while self.pop().is_some() {}
        }

        #[inline]
        fn len(&self) -> usize {
            self.as_ref().len()
        }

        #[inline]
        fn capacity(&self) -> usize {
            self.as_ref().capacity()
        }

        #[inline]
        fn is_empty(&self) -> bool {
            self.as_ref().is_empty()
        }

        #[inline]
        fn is_full(&self) -> bool {
            self.as_ref().is_full()
        }
    }
}

// shuttles mutexes only work inside of a shuttle execution
#[cfg(not(any(shuttle, loom)))]
#[cfg(test)]
mod tests {
    use alloc::vec::Vec;

    use super::*;

    fn drain(queue: &impl SyncQueue<usize>) -> Vec<usize> {
        core::iter::from_fn(|| queue.pop()).collect()
    }

    /// Everything all queues have in common. `queue` must be empty and take at least 3 items.
    fn check_queue(queue: &impl SyncQueue<usize>) {
        assert!(queue.is_empty());
        assert!(!queue.is_full());
        assert_eq!(queue.len(), 0);
        assert_eq!(queue.pop(), None);

        for i in 0..3 {
            assert_eq!(queue.len(), i);
            assert_eq!(queue.push(i), Ok(()));
            assert!(!queue.is_empty());
        }
        assert_eq!(queue.pop(), Some(0));
        queue.force_push(3);
        assert_eq!(queue.len(), 3);
        assert_eq!(drain(queue), [1, 2, 3]);

        _ = queue.push(4);
        queue.clear();
        assert!(queue.is_empty());
        assert_eq!(queue.pop(), None);
    }

    #[test]
    fn locked_vec_deque() {
        check_queue(&LockedVecDeque::new());

        let queue = LockedVecDeque::with_capacity(10);
        assert!(queue.as_ref().lock().capacity() >= 10);
        check_queue(&queue);

        // grows on demand
        for i in 0..100 {
            assert!(!queue.is_full());
            assert_eq!(queue.push(i), Ok(()));
        }
        assert_eq!(queue.capacity(), usize::MAX);
        assert_eq!(queue.len(), 100);
    }

    #[cfg(feature = "bounded")]
    #[test]
    fn nblfq() {
        // the schedulers rely on the capacity being exact
        for capacity in [3, 4, 9, 100] {
            let queue = bounded::NBLFQ::new(capacity);
            assert_eq!(queue.capacity(), capacity);
            check_queue(&queue);

            for i in 0..capacity {
                assert!(!queue.is_full());
                assert_eq!(queue.push(i), Ok(()));
            }
            assert!(queue.is_full());
            assert_eq!(queue.push(capacity), Err(capacity));
            assert_eq!(queue.len(), capacity);

            // replaces the oldest item
            queue.force_push(capacity);
            assert_eq!(drain(&queue), (1..=capacity).collect::<Vec<_>>());
        }
    }
}
