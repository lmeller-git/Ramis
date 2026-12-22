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
            sync::mpsc::{Receiver, Sender, channel},
            thread,
        };

        use ramis::{
            schedule::StepError,
            traits::{Algorithm, Cancellable, StepScheduler},
        };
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
