//! test stubs fro integration tests

use core::hint::black_box;

use ramis_core::StaticEvent;
use ramis_schedule::StepScheduler;

use super::{AtomicCancellationToken, Cancellable};
use crate::{oracle::GenericOracleEvent, path::VecTrace};

// =========================================================================
// 1. BASIC SEMANTICS TESTS
// =========================================================================

/// Invariant: A scheduler must generate an infinite stream of search paths
/// if no pruning feedback is supplied to it via `put_result`.
#[inline]
pub fn assert_infinite_without_feedback<S, E>()
where
    E: StaticEvent + Clone,
    S: Default
        + StepScheduler<
            VecTrace<E>,
            AtomicCancellationToken,
            (),
            StateInterpretation = GenericOracleEvent,
        >,
{
    let scheduler = S::default();
    const DEPTH_THRESHOLD: usize = 500;

    // Pull an arbitrary high number of paths. Without feedback pruning,
    // the frontier must continuously expand and never dry up.
    for i in 0..DEPTH_THRESHOLD {
        let token = AtomicCancellationToken::default();
        let res = scheduler.next(token);
        assert!(
            res.is_ok(),
            "Frontier dried up at step {i} without receiving any dead feedback!"
        );
    }
}

/// Invariant: If we actively provide pruning feedback (e.g., declaring paths dead),
/// and the maximum tree depth or variable options are naturally bounded,
/// the scheduler MUST eventually exhaust the state space and stop returning items.
#[inline]
pub fn assert_bounded_termination_with_feedback<S, E>(max_steps: usize)
where
    E: StaticEvent + Clone,
    S: Default
        + StepScheduler<
            VecTrace<E>,
            AtomicCancellationToken,
            (),
            StateInterpretation = GenericOracleEvent,
        >,
{
    let scheduler = S::default();
    let token = AtomicCancellationToken::default();
    let mut loop_count = 0;

    // Loop until next returns an error signifying the frontier is completely exhausted
    while let Ok(step) = scheduler.next(token.clone()) {
        loop_count += 1;

        // Explicitly prune EVERY single path as Dead to drain the tree
        scheduler.put_result(step, GenericOracleEvent::Dead);

        // in this particular case exactly E::VARIANTS.len() paths will be created. TODO
        assert!(
            loop_count <= max_steps,
            "Scheduler failed to terminate! State space should be exhausted by now."
        );
    }
}

/// Invariant: Clean interruption behavior. Triggering cancellation on a token
/// causes internal step evaluations to flag that path as cancelled.
#[inline]
pub fn assert_token_cancellation_propagation<S, E>()
where
    E: StaticEvent + Clone,
    S: Default
        + StepScheduler<
            VecTrace<E>,
            AtomicCancellationToken,
            (),
            StateInterpretation = GenericOracleEvent,
        >,
{
    let scheduler = S::default();
    let token = AtomicCancellationToken::default();

    let step = scheduler.next(token.clone()).expect("Should fetch root");

    // Trigger cancellation on the token clone
    token.cancel();

    // The scheduler's internal representation of this item must recognize it is cancelled
    assert!(
        scheduler.is_cancelled(&step),
        "Scheduler failed to register that the token was cancelled!"
    );
}

/// Invariant: `notify_done()` signals an immediate, unrecoverable shutdown.
#[inline]
pub fn assert_notify_done_terminates_immediately<S, E>()
where
    E: StaticEvent + Clone,
    S: Default
        + StepScheduler<
            VecTrace<E>,
            AtomicCancellationToken,
            (),
            StateInterpretation = GenericOracleEvent,
        >,
{
    let scheduler = S::default();
    let token = AtomicCancellationToken::default();

    let _step = scheduler.next(token.clone()).expect("Should fetch root");

    // Abrupt termination call
    scheduler.notify_done();

    // All subsequent attempts to extract tasks must fail instantly
    assert!(
        scheduler.next(token).is_err(),
        "Scheduler allowed tasks to be drawn after notify_done() was issued!"
    );
}

/// N workers concurrently get and put state from the scheduler
#[inline]
pub fn mpmc_concurrent<S, E>(workers: usize)
where
    E: StaticEvent + Clone,
    S: Default
        + StepScheduler<
            VecTrace<E>,
            AtomicCancellationToken,
            (),
            StateInterpretation = GenericOracleEvent,
        > + Sync,
{
    let scheduler = S::default();
    #[cfg(any(shuttle, loom))]
    const COUNT: usize = 2000;
    #[cfg(not(any(shuttle, loom)))]
    const COUNT: usize = 20_000;

    let current_count = ramis_core::sync::atomic::AtomicUsize::new(COUNT);

    ramis_core::sync::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let token = AtomicCancellationToken::default();
                    let Ok(item) = scheduler.next(token) else {
                        break;
                    };
                    let old = current_count
                        .fetch_update(
                            core::sync::atomic::Ordering::Release,
                            core::sync::atomic::Ordering::Acquire,
                            |num| Some(num.saturating_sub(1)),
                        )
                        .unwrap();

                    black_box(&item);

                    scheduler.put_result(item, GenericOracleEvent::Alive(42));

                    if old <= 1 {
                        break;
                    }
                    ramis_core::sync::hint::spin_loop();
                }
            });
        }
    });

    assert!(current_count.load(ramis_core::sync::atomic::Ordering::Acquire) == 0);
}

/// N workers concurrently get and put state from the scheduler. Some branches are annotated as Dead.
#[inline]
pub fn mpmc_concurrent_pruned<S, E>(workers: usize)
where
    E: StaticEvent + Clone,
    S: Default
        + StepScheduler<
            VecTrace<E>,
            AtomicCancellationToken,
            (),
            StateInterpretation = GenericOracleEvent,
        > + Sync,
{
    let scheduler = S::default();
    #[cfg(any(shuttle, loom))]
    const COUNT: usize = 2000;
    #[cfg(not(any(shuttle, loom)))]
    const COUNT: usize = 20_000;

    let current_count = ramis_core::sync::atomic::AtomicUsize::new(COUNT);
    let kill_this_counter = ramis_core::sync::atomic::AtomicUsize::new(0);

    ramis_core::sync::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let token = AtomicCancellationToken::default();
                    let Ok(item) = scheduler.next(token) else {
                        break;
                    };
                    let old = current_count
                        .fetch_update(
                            core::sync::atomic::Ordering::Release,
                            core::sync::atomic::Ordering::Acquire,
                            |num| Some(num.saturating_sub(1)),
                        )
                        .unwrap();

                    black_box(&item);

                    let kill_this =
                        kill_this_counter.fetch_add(1, core::sync::atomic::Ordering::AcqRel);

                    let res = if kill_this.is_multiple_of(10) {
                        GenericOracleEvent::Dead
                    } else {
                        GenericOracleEvent::Alive(42)
                    };

                    scheduler.put_result(item, res);

                    if old <= 1 {
                        break;
                    }
                    ramis_core::sync::hint::spin_loop();
                }
            });
        }
    });

    assert!(current_count.load(ramis_core::sync::atomic::Ordering::Acquire) == 0);
}
