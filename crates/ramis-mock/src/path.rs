//! Contains types useful for tracking traces through the searched tree

use alloc::vec::Vec;
use core::marker::PhantomData;

use ramis_core::{Algorithm, EventReplay, SearchDomain, StaticEvent};

use crate::oracle::HeuristicPolicy;

/// Builds a `VecTrace` through the searched tree
pub struct TraceRecorder;

impl<E: StaticEvent + Clone> Algorithm<VecTrace<E>, E> for TraceRecorder {
    type Error = ();

    #[inline]
    fn step(state: &mut VecTrace<E>, event: E) -> Result<(), Self::Error> {
        state.push(event);
        Ok(())
    }
}

/// Recoeds a trace of Events throuh the search tree
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VecTrace<E> {
    /// the trace of events
    pub trace: Vec<E>,
}

impl<E> VecTrace<E> {
    /// Constructs a new `VecTrace`
    #[must_use]
    #[inline]
    pub fn new() -> Self {
        Self::default()
    }
}

impl<E> Default for VecTrace<E> {
    #[inline]
    fn default() -> Self {
        Self { trace: Vec::new() }
    }
}

impl<E: StaticEvent + Clone> EventReplay for VecTrace<E> {
    type EventType = E;

    #[inline]
    fn push(&mut self, event: Self::EventType) {
        self.trace.push(event);
    }

    #[inline]
    fn is_prefix_of(&self, other: &Self) -> bool {
        other.trace.starts_with(&self.trace)
    }

    #[inline]
    fn extend_with_slice(&mut self, slice: &[Self::EventType]) {
        self.trace.extend(slice.iter().cloned());
    }
}

/// Describes an algorithm that simply records a Trace of Events `E` through the search space, guided by `OracleEvents` `T`.
pub struct TracedSearcher<E, T>(PhantomData<(E, T)>);

impl<E: StaticEvent + Clone, T: Ord> SearchDomain for TracedSearcher<E, T> {
    type Algorithm = TraceRecorder;
    type Event = E;
    type Policy = HeuristicPolicy<T>;
    type State = VecTrace<E>;
}
