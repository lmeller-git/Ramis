//! Checks the schedulers against a sequential model of the search.
//!
//! Workers search a finite, pseudo random tree. The oracle is a pure function of the path, so for each state we know which
//! steps of the root are legal, when the search is done and which workers must have been cancelled, independently of timing.
//!
//! Runs on real threads by default and explores interleavings with `--cfg shuttle`.

#![cfg(feature = "std")]
#![allow(missing_docs)]

use std::{collections::HashSet, fmt::Debug, hash::Hash};

#[cfg(feature = "bounded")]
use ramis::schedule::BoundedBFS;
use ramis::{
    components::{AtomicCancellationToken, BinaryBranch, TernaryBranch, UnitBranch},
    schedule::{BFS, BranchDirective, StepError},
    traits::{
        Algorithm,
        Cancellable,
        OracleEvent,
        SearchDomain,
        SelectionPolicy,
        StaticEvent,
        StepScheduler,
    },
};
use ramis_core::sync::{
    Mutex,
    atomic::{AtomicUsize, Ordering},
    thread,
};

trait Event: StaticEvent + Copy + Debug + Hash + Send + Sync {}
impl<E: StaticEvent + Copy + Debug + Hash + Send + Sync> Event for E {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    Dead,
    Hold,
    Alive(u64),
    Accept,
}

impl OracleEvent for Verdict {
    const ACCEPTED: Option<&Self> = Some(&Self::Accept);
    const DEAD: &Self = &Self::Dead;
}

struct Policy;

impl SelectionPolicy for Policy {
    type OracleEvent = Verdict;

    fn compare(a: &Verdict, b: &Verdict) -> std::cmp::Ordering {
        match (a, b) {
            (Verdict::Alive(a), Verdict::Alive(b)) => a.cmp(b),
            _ => unreachable!("only candidates the root may proceed into are compared"),
        }
    }

    fn branch_directive(verdict: &Verdict) -> BranchDirective {
        match verdict {
            Verdict::Dead => BranchDirective::Prune,
            Verdict::Hold => BranchDirective::Hold,
            Verdict::Alive(_) => BranchDirective::Proceed,
            Verdict::Accept => BranchDirective::Force,
        }
    }
}

/// A pseudo random search tree
#[derive(Debug, Clone, Copy, Default)]
struct Problem {
    seed: u64,
    /// all states below this are dead
    depth: usize,
    /// may the oracle answer with `Hold`?
    holds: bool,
    /// may the algorithm fail?
    fails: bool,
}

impl Problem {
    fn hash<E: Event>(&self, path: &[E], salt: u64) -> u64 {
        // splitmix64 over the variants in path
        let mut hash = self.seed.wrapping_mul(1_000_003) ^ salt;
        for event in path {
            let variant = E::VARIANTS.as_ref().iter().position(|v| v == event);
            hash = hash.wrapping_add(0x9E37_79B9_7F4A_7C15 + variant.unwrap() as u64);
            hash = (hash ^ (hash >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            hash = (hash ^ (hash >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            hash ^= hash >> 31;
        }
        hash
    }

    /// Does the last step of path fail?
    fn is_failing<E: Event>(&self, path: &[E]) -> bool {
        self.fails && self.hash(path, 1).is_multiple_of(8)
    }

    /// The answer of the oracle. Steps that fail are treated as dead by the scheduler.
    fn verdict<E: Event>(&self, path: &[E]) -> Verdict {
        if path.len() > self.depth || self.is_failing(path) {
            return Verdict::Dead;
        }
        let hash = self.hash(path, 2);
        match hash % 16 {
            0..6 => Verdict::Dead,
            6..8 => Verdict::Accept,
            8 if self.holds => Verdict::Hold,
            // few distinct values, such that there are ties
            _ => Verdict::Alive((hash >> 8) % 3),
        }
    }

    fn children<E: Event>(&self, path: &[E]) -> Vec<Verdict> {
        let child = |event: &E| self.verdict(&[path, &[*event]].concat());
        E::VARIANTS.as_ref().iter().map(child).collect()
    }

    /// Asserts that the root was allowed to take each of the steps in path.
    fn assert_legal<E: Event>(&self, path: &[E]) {
        for len in 1..=path.len() {
            let siblings = self.children(&path[..len - 1]);
            let is_legal = match self.verdict(&path[..len]) {
                Verdict::Dead | Verdict::Hold => false,
                Verdict::Accept => true,
                // needs the results of all siblings
                Verdict::Alive(value) => siblings.iter().all(|sibling| match sibling {
                    Verdict::Dead => true,
                    Verdict::Alive(other) => *other <= value,
                    Verdict::Hold | Verdict::Accept => false,
                }),
            };
            assert!(
                is_legal,
                "root moved to {:?} with siblings {siblings:?}",
                &path[..len]
            );
        }
    }

    /// Asserts that the root cannot advance any further.
    fn assert_final<E: Event>(&self, path: &[E]) {
        let children = self.children(path);
        let is_final = !children.contains(&Verdict::Accept)
            && (children.contains(&Verdict::Hold) || children.iter().all(|c| *c == Verdict::Dead));
        assert!(
            is_final,
            "search ended at {path:?} with children {children:?}"
        );
    }
}

#[derive(Debug, Clone)]
struct State<E> {
    problem: Problem,
    path: Vec<E>,
}

struct Walk;

impl<E: Event> Algorithm<State<E>, E> for Walk {
    type Error = ();

    fn step(state: &mut State<E>, event: E) -> Result<(), ()> {
        state.path.push(event);
        if state.problem.is_failing(&state.path) {
            return Err(());
        }
        Ok(())
    }
}

struct Domain<E>(std::marker::PhantomData<E>);

impl<E: Event> SearchDomain for Domain<E> {
    type Algorithm = Walk;
    type Event = E;
    type Policy = Policy;
    type State = State<E>;
}

type Token = AtomicCancellationToken;

trait Scheduler<E>: StepScheduler<State<E>, Token, (), StateInterpretation = Verdict> + Sync {
    fn root(&self) -> Vec<E>;
}

// `Sync` cannot be derived for a generic event, since `HasLevelStorage` does not require its storage to be `Send`
impl<E: Event> Scheduler<E> for BFS<Domain<E>, Token>
where
    Self: Sync,
{
    fn root(&self) -> Vec<E> {
        self.root_state().path
    }
}

#[cfg(feature = "bounded")]
impl<E: Event> Scheduler<E> for BoundedBFS<Domain<E>, Token>
where
    Self: Sync,
{
    fn root(&self) -> Vec<E> {
        self.root_state().path
    }
}

/// Fails instead of hanging. Shuttle does this on its own by limiting the number of steps.
struct Watchdog(#[cfg(not(shuttle))] std::time::Instant);

impl Watchdog {
    fn new() -> Self {
        Self(
            #[cfg(not(shuttle))]
            std::time::Instant::now(),
        )
    }

    fn check(&self) {
        #[cfg(not(shuttle))]
        assert!(
            self.0.elapsed() < std::time::Duration::from_secs(5),
            "the search does not terminate"
        );
    }
}

/// Runs a search and checks everything we know about its outcome.
/// If `stop_after` is set, some worker calls `notify_done` after this many evaluations.
fn check<E: Event>(
    scheduler: &impl Scheduler<E>,
    problem: Problem,
    workers: usize,
    stop_after: Option<usize>,
) {
    let watchdog = Watchdog::new();
    let n_evaluated = AtomicUsize::new(0);
    // path, token and wether the step was cancelled before we were done with it
    let steps: Mutex<Vec<(Vec<E>, Token, bool)>> = Mutex::new(Vec::new());

    let work = || {
        loop {
            watchdog.check();
            let token = Token::default();
            let step = match scheduler.next(token.clone()) {
                Ok(step) => step,
                Err(StepError::Terminated(_)) => return,
                Err(StepError::Busy(_)) => {
                    thread::yield_now();
                    continue;
                }
                Err(StepError::Algorithmic(_)) => {
                    assert!(problem.fails);
                    continue;
                }
                Err(e) => panic!("unexpected error {e:?}"),
            };
            let path = step.state().path.clone();
            thread::yield_now();

            let is_cancelled = token.is_cancelled();
            assert!(
                !is_cancelled || scheduler.is_cancelled(&step),
                "scheduler does not know about a cancelled token"
            );
            assert!(
                workers > 1 || !scheduler.is_cancelled(&step),
                "step was cancelled, although nobody else is working"
            );
            // The result of a cancelled step must be ignored. If it is not, this will lead the root astray.
            let verdict = if is_cancelled {
                Verdict::Accept
            } else {
                problem.verdict(&path)
            };
            steps.lock().push((path, token, is_cancelled));
            scheduler.put_result(step, verdict);

            if Some(n_evaluated.fetch_add(1, Ordering::Relaxed) + 1) == stop_after {
                scheduler.notify_done();
            }
        }
    };

    thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(work);
        }
    });

    let root = scheduler.root();
    let was_stopped = stop_after.is_some_and(|n| n_evaluated.load(Ordering::Relaxed) >= n);

    problem.assert_legal(&root);
    if was_stopped && workers == 1 {
        assert_eq!(
            Some(n_evaluated.load(Ordering::Relaxed)),
            stop_after,
            "work was scheduled after notify_done"
        );
    }
    if !was_stopped {
        problem.assert_final(&root);
    }
    assert!(
        matches!(
            scheduler.next(Token::default()),
            Err(StepError::Terminated(_))
        ),
        "there is work left after all workers terminated"
    );

    let mut seen = HashSet::new();
    for (path, token, was_cancelled) in steps.lock().iter() {
        assert!(
            seen.insert(path.clone()),
            "{path:?} was scheduled more than once"
        );
        let is_abandoned = !path.starts_with(&root) && !root.starts_with(path);
        let is_pruned = (1..path.len()).any(|len| problem.verdict(&path[..len]) == Verdict::Dead);
        assert!(
            !is_abandoned || token.is_cancelled(),
            "worker of {path:?} was not cancelled, although the root is {root:?}"
        );
        assert!(
            !was_cancelled || is_abandoned || is_pruned || was_stopped,
            "worker of {path:?} was cancelled, although the root is {root:?}"
        );
    }
}

/// Runs `test` for many problems. With shuttle, many interleavings are explored for each of them.
fn for_problems(depth: usize, test: impl Fn(Problem) + Send + Sync + 'static) {
    let test = std::sync::Arc::new(test);
    let n_seeds = if cfg!(shuttle) { 10 } else { 100 };
    for seed in 0..n_seeds {
        for (holds, fails) in [(false, false), (true, false), (false, true), (true, true)] {
            let problem = Problem {
                seed,
                depth,
                holds,
                fails,
            };
            #[cfg(not(shuttle))]
            test(problem);
            #[cfg(shuttle)]
            {
                let test = test.clone();
                shuttle::check_random(move || test(problem), 300);
            }
        }
    }
}

const WORKERS: &[usize] = if cfg!(shuttle) {
    &[2, 3]
} else {
    &[1, 2, 4, 8]
};

fn unbounded<E: Event>(depth: usize, stop_after: Option<usize>)
where
    BFS<Domain<E>, Token>: Sync,
{
    for &workers in WORKERS {
        for_problems(depth, move |problem| {
            let root = State {
                problem,
                path: Vec::<E>::new(),
            };
            check(
                &BFS::<Domain<E>, Token>::new(root),
                problem,
                workers,
                stop_after,
            );
        });
    }
}

#[test]
fn bfs_unit() {
    unbounded::<UnitBranch>(12, None);
}

#[test]
fn bfs_binary() {
    unbounded::<BinaryBranch>(6, None);
}

#[test]
fn bfs_ternary() {
    unbounded::<TernaryBranch>(4, None);
}

#[test]
fn bfs_notify_done() {
    for stop_after in [1, 5, 15] {
        unbounded::<TernaryBranch>(4, Some(stop_after));
    }
}

#[cfg(feature = "bounded")]
fn bounded<E: Event>(depth: usize, capacity: usize, stop_after: Option<usize>)
where
    BoundedBFS<Domain<E>, Token>: Sync,
{
    for &workers in WORKERS {
        for_problems(depth, move |problem| {
            if problem.holds {
                // the entire subtree of a held root is live, so it may never fit
                return;
            }
            let root = State {
                problem,
                path: Vec::<E>::new(),
            };
            let scheduler = BoundedBFS::<Domain<E>, Token>::new(root, capacity);
            check(&scheduler, problem, workers, stop_after);
        });
    }
}

#[cfg(feature = "bounded")]
#[test]
fn bounded_bfs_minimal_capacity() {
    bounded::<BinaryBranch>(6, 4, None);
    bounded::<TernaryBranch>(4, 9, None);
}

#[cfg(feature = "bounded")]
#[test]
fn bounded_bfs() {
    bounded::<BinaryBranch>(6, 16, None);
    bounded::<TernaryBranch>(4, 32, None);
}

#[cfg(feature = "bounded")]
#[test]
fn bounded_bfs_notify_done() {
    for stop_after in [1, 5, 15] {
        bounded::<TernaryBranch>(4, 9, Some(stop_after));
    }
}
