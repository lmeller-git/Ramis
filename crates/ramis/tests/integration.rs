#![allow(unused_imports)]

#[cfg(all(test, feature = "std"))]
mod tests {
    use core::marker::PhantomData;

    use ramis::schedule::BFS;
    use ramis_core::{SearchDomain, StaticEvent};
    use ramis_mock::{
        AtomicCancellationToken,
        event::{TernaryBranch, UnitBranch},
        oracle::HeuristicPolicy,
        path::{TraceRecorder, VecTrace},
        test_impls::{
            assert_bounded_termination_with_feedback,
            assert_infinite_without_feedback,
            assert_notify_done_terminates_immediately,
            assert_token_cancellation_propagation,
            mpmc_concurrent,
            mpmc_concurrent_pruned,
        },
    };

    struct SimplDomain<E> {
        _p: PhantomData<E>,
    }

    impl<E: Clone + StaticEvent> SearchDomain for SimplDomain<E> {
        type Algorithm = TraceRecorder;
        type Event = E;
        type Policy = HeuristicPolicy;
        type State = VecTrace<E>;
    }

    #[cfg(not(shuttle))]
    mod seq {
        use super::*;
        #[test]
        fn test_infinite_stream_bfs() {
            assert_infinite_without_feedback::<
                BFS<SimplDomain<UnitBranch>, AtomicCancellationToken>,
                UnitBranch,
            >();
        }

        #[test]
        fn test_termination_bfs() {
            assert_bounded_termination_with_feedback::<
                BFS<SimplDomain<UnitBranch>, AtomicCancellationToken>,
                UnitBranch,
            >(1);
            assert_bounded_termination_with_feedback::<
                BFS<SimplDomain<TernaryBranch>, AtomicCancellationToken>,
                TernaryBranch,
            >(3);
        }

        #[test]
        fn test_cancel_bfs() {
            assert_token_cancellation_propagation::<
                BFS<SimplDomain<UnitBranch>, AtomicCancellationToken>,
                UnitBranch,
            >();
        }

        #[test]
        fn test_kill_bfs() {
            assert_notify_done_terminates_immediately::<
                BFS<SimplDomain<UnitBranch>, AtomicCancellationToken>,
                UnitBranch,
            >();
        }

        #[test]
        fn test_get_put_sequential_bfs() {
            mpmc_concurrent::<
                BFS<SimplDomain<TernaryBranch>, AtomicCancellationToken>,
                TernaryBranch,
            >(1);
        }

        #[test]
        fn test_get_put_concurrent_bfs() {
            mpmc_concurrent::<
                BFS<SimplDomain<TernaryBranch>, AtomicCancellationToken>,
                TernaryBranch,
            >(16);
        }

        #[test]
        fn test_get_put_prune_sequential_bfs() {
            mpmc_concurrent_pruned::<
                BFS<SimplDomain<TernaryBranch>, AtomicCancellationToken>,
                TernaryBranch,
            >(1);
        }

        #[test]
        fn test_get_put_prune_concurrent_bfs() {
            mpmc_concurrent_pruned::<
                BFS<SimplDomain<TernaryBranch>, AtomicCancellationToken>,
                TernaryBranch,
            >(16);
        }
    }

    #[cfg(not(shuttle))]
    mod regression {
        use std::{
            cell::RefCell,
            sync::{
                Arc,
                atomic::{AtomicUsize, Ordering},
                mpsc::{Receiver, Sender, channel},
            },
            thread,
            time::Duration,
        };

        use ramis::{
            schedule::StepError,
            traits::{Algorithm, Cancellable, StepScheduler},
        };
        use ramis_core::ScheduledStep;
        use ramis_mock::oracle::GenericOracleEvent;

        use super::*;

        thread_local! {
            /// If set, the next step on this thread signals the sender and then waits for the receiver.
            static PAUSE: RefCell<Option<(Sender<()>, Receiver<()>)>> = const { RefCell::new(None) };
        }

        struct PausingAlgorithm;

        impl Algorithm<VecTrace<UnitBranch>, UnitBranch> for PausingAlgorithm {
            type Error = ();

            fn step(state: &mut VecTrace<UnitBranch>, event: UnitBranch) -> Result<(), ()> {
                if let Some((reached, resume)) = PAUSE.take() {
                    reached.send(()).unwrap();
                    resume.recv().unwrap();
                }
                TraceRecorder::step(state, event)
            }
        }

        struct PausingDomain;

        impl SearchDomain for PausingDomain {
            type Algorithm = PausingAlgorithm;
            type Event = UnitBranch;
            type Policy = HeuristicPolicy;
            type State = VecTrace<UnitBranch>;
        }

        /// A result for a child of the new root, which is put while the root is still advancing, must not be lost.
        #[test]
        fn result_during_advance() {
            let scheduler = BFS::<PausingDomain, AtomicCancellationToken>::default();
            let first = scheduler.next(AtomicCancellationToken::default()).unwrap();
            let second = scheduler.next(AtomicCancellationToken::default()).unwrap();
            let second_handle = second.clone();

            let (reached_tx, reached_rx) = channel();
            let (resume_tx, resume_rx) = channel();

            thread::scope(|scope| {
                let scheduler = &scheduler;
                scope.spawn(move || {
                    PAUSE.set(Some((reached_tx, resume_rx)));
                    scheduler.put_result(first, GenericOracleEvent::Alive(0));
                });

                reached_rx.recv().unwrap();
                scheduler.put_result(second, GenericOracleEvent::Alive(0));
                resume_tx.send(()).unwrap();
            });

            // the node is dropped once the root advanced into it
            assert!(
                second_handle.meta().upgrade().is_none(),
                "the root did not advance into an evaluated child"
            );
        }

        /// Advancing the root cancels exactly the steps that are not in its subtree.
        #[test]
        fn cancel_only_dropped() {
            let scheduler = BFS::<SimplDomain<TernaryBranch>, AtomicCancellationToken>::default();
            let next = || {
                let token = AtomicCancellationToken::default();
                (scheduler.next(token.clone()).unwrap(), token)
            };

            let (left, _) = next();
            let (middle, middle_token) = next();
            let (right, right_token) = next();
            let (left_child, left_child_token) = next();

            scheduler.put_result(left, GenericOracleEvent::Accept);

            assert!(scheduler.is_cancelled(&middle));
            assert!(middle_token.is_cancelled());
            assert!(scheduler.is_cancelled(&right));
            assert!(right_token.is_cancelled());

            assert!(!left_child_token.is_cancelled());
            assert!(
                !scheduler.is_cancelled(&left_child),
                "a step in the subtree of the new root was cancelled"
            );
        }

        type Hook = Arc<dyn Fn() + Send + Sync>;

        /// Runs arbitrary code on cancellation
        #[derive(Clone)]
        struct HookToken(Hook);

        impl Cancellable for HookToken {
            fn cancel(&self) {
                (self.0)();
            }

            fn is_cancelled(&self) -> bool {
                false
            }
        }

        type HookedBFS = BFS<SimplDomain<TernaryBranch>, HookToken>;
        type HookedStep = ScheduledStep<
            VecTrace<TernaryBranch>,
            <HookedBFS as StepScheduler<VecTrace<TernaryBranch>, HookToken, ()>>::ItemMeta,
        >;

        /// Fails if `cancel()` is called while the scheduler holds one of its locks during `action`.
        fn assert_cancels_without_lock(action: fn(&HookedBFS, Vec<HookedStep>)) {
            let (done_tx, done_rx) = channel();
            thread::spawn(move || {
                let scheduler = Arc::new(HookedBFS::default());
                let n_cancelled = Arc::new(AtomicUsize::new(0));

                let hook: Hook = {
                    let scheduler = Arc::downgrade(&scheduler);
                    let n_cancelled = n_cancelled.clone();
                    Arc::new(move || {
                        n_cancelled.fetch_add(1, Ordering::Relaxed);
                        // needs all locks of the scheduler
                        if let Some(scheduler) = scheduler.upgrade() {
                            _ = scheduler.next(HookToken(Arc::new(|| {})));
                        }
                    })
                };

                let steps = (0..6)
                    .map(|_| scheduler.next(HookToken(hook.clone())).ok().unwrap())
                    .collect();
                action(&scheduler, steps);
                done_tx.send(n_cancelled.load(Ordering::Relaxed)).unwrap();
            });

            let n_cancelled = done_rx
                .recv_timeout(Duration::from_secs(10))
                .expect("cancel() was called while the scheduler was locked");
            assert!(n_cancelled > 0, "nothing was cancelled");
        }

        #[test]
        fn cancel_unlocked_on_advance() {
            assert_cancels_without_lock(|scheduler, mut steps| {
                scheduler.put_result(steps.swap_remove(0), GenericOracleEvent::Accept);
            });
        }

        #[test]
        fn cancel_unlocked_on_prune() {
            assert_cancels_without_lock(|scheduler, mut steps| {
                scheduler.put_result(steps.swap_remove(0), GenericOracleEvent::Dead);
            });
        }

        #[test]
        fn cancel_unlocked_on_notify_done() {
            assert_cancels_without_lock(|scheduler, _| scheduler.notify_done());
        }

        struct RightFails;

        impl Algorithm<VecTrace<TernaryBranch>, TernaryBranch> for RightFails {
            type Error = ();

            fn step(state: &mut VecTrace<TernaryBranch>, event: TernaryBranch) -> Result<(), ()> {
                if event == TernaryBranch::Right {
                    return Err(());
                }
                TraceRecorder::step(state, event)
            }
        }

        struct FailingDomain;

        impl SearchDomain for FailingDomain {
            type Algorithm = RightFails;
            type Event = TernaryBranch;
            type Policy = HeuristicPolicy;
            type State = VecTrace<TernaryBranch>;
        }

        /// If the last missing sibling fails to step, the root must advance into one of the others.
        #[test]
        fn failed_step_advances_root() {
            let scheduler = BFS::<FailingDomain, AtomicCancellationToken>::default();
            let next = || scheduler.next(AtomicCancellationToken::default());

            let left = next().unwrap();
            let accepted = left.state().clone();
            scheduler.put_result(left, GenericOracleEvent::Alive(0));
            scheduler.put_result(next().unwrap(), GenericOracleEvent::Dead);
            assert!(matches!(next(), Err(StepError::Algorithmic(_))));

            assert_eq!(scheduler.root_state(), accepted);
        }

        /// The root state is the last accepted state, no matter what was explored below it.
        #[test]
        fn root_state_is_result() {
            let scheduler = BFS::<SimplDomain<TernaryBranch>, AtomicCancellationToken>::default();
            let next = || scheduler.next(AtomicCancellationToken::default());
            assert_eq!(scheduler.root_state(), VecTrace::default());

            _ = next().unwrap();
            let middle = next().unwrap();
            let accepted = middle.state().clone();
            assert_eq!(scheduler.root_state(), VecTrace::default());

            scheduler.put_result(middle, GenericOracleEvent::Accept);
            assert_eq!(scheduler.root_state(), accepted);

            while let Ok(step) = next() {
                scheduler.put_result(step, GenericOracleEvent::Dead);
            }
            assert_eq!(scheduler.root_state(), accepted);

            scheduler.notify_done();
            assert_eq!(scheduler.root_state(), accepted);
        }

        /// Cancelling the token of one step must not affect the steps below it.
        #[test]
        fn cancel_only_self() {
            let scheduler = BFS::<SimplDomain<UnitBranch>, AtomicCancellationToken>::default();
            let token = AtomicCancellationToken::default();
            let parent = scheduler.next(token.clone()).unwrap();
            let child = scheduler.next(AtomicCancellationToken::default()).unwrap();

            token.cancel();

            assert!(scheduler.is_cancelled(&parent));
            assert!(!scheduler.is_cancelled(&child));
        }

        /// A full frontier must neither block the scheduler nor lose any work.
        #[cfg(feature = "bounded")]
        #[test]
        fn full_frontier_noblock() {
            use ramis::schedule::BoundedBFS;

            let scheduler = BoundedBFS::<SimplDomain<TernaryBranch>, AtomicCancellationToken>::new(
                VecTrace::default(),
                // the minimum for a branching factor of 3
                9,
            );

            for _ in 0..100 {
                let mut steps = vec![];
                loop {
                    match scheduler.next(AtomicCancellationToken::default()) {
                        Ok(step) => steps.push(step),
                        Err(StepError::Busy(_)) => break,
                        Err(e) => panic!("unexpected error: {e:?}"),
                    }
                }
                assert!(!steps.is_empty(), "no progress after results were put back");
                for step in steps {
                    scheduler.put_result(step, GenericOracleEvent::Alive(0));
                }
            }

            // everything is dead now, so the scheduler must terminate
            loop {
                match scheduler.next(AtomicCancellationToken::default()) {
                    Ok(step) => scheduler.put_result(step, GenericOracleEvent::Dead),
                    Err(StepError::Terminated(_)) => break,
                    Err(e) => panic!("unexpected error: {e:?}"),
                }
            }
        }
    }

    #[cfg(shuttle)]
    mod shuttle_ {
        use super::*;

        #[test]
        fn get_put_shuttle_bfs() {
            shuttle::check_random(
                || {
                    mpmc_concurrent::<
                        BFS<SimplDomain<TernaryBranch>, AtomicCancellationToken>,
                        TernaryBranch,
                    >(8);
                },
                1000,
            )
        }

        #[test]
        fn get_put_pruned_shuttle_bfs() {
            shuttle::check_random(
                || {
                    mpmc_concurrent_pruned::<
                        BFS<SimplDomain<TernaryBranch>, AtomicCancellationToken>,
                        TernaryBranch,
                    >(8);
                },
                1000,
            )
        }
    }
}
