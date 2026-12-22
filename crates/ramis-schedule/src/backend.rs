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
