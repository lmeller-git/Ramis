#![allow(clippy::type_complexity)]

use core::{hash::Hash, iter::once, marker::PhantomData, mem, ops::ControlFlow};

use ramis_core::{
    Algorithm,
    BackOff,
    BranchDirective,
    Cancellable,
    EventReplay,
    HasLevelStorage,
    OracleEvent,
    ScheduledStep,
    SelectionPolicy,
    StaticEvent,
    SyncQueue,
    sync::{
        Arc,
        Mutex,
        MutexGuard,
        Weak,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
};
use smallvec::SmallVec;

use crate::{StepError, StepScheduler};

/// A trace of events relative to some state at generation N
#[derive(Hash, Clone, Default, Debug, PartialEq, Eq)]
pub struct RelativePath<E> {
    generation: u64,
    path: SmallVec<[E; 4]>,
}

impl<E> RelativePath<E> {
    /// constructs an empty relative path to generation N
    #[must_use]
    #[inline]
    pub fn new(generation: u64) -> Self {
        Self {
            generation,
            path: SmallVec::new(),
        }
    }

    /// constructs a non-empty relkative path to generation N
    #[inline]
    pub fn new_from(generation: u64, path: impl Iterator<Item = E>) -> Self {
        Self {
            generation,
            path: path.collect(),
        }
    }
}

impl<E: StaticEvent + Clone + Eq> EventReplay for RelativePath<E> {
    type EventType = E;

    #[inline]
    fn push(&mut self, event: Self::EventType) {
        self.path.push(event);
    }

    #[inline]
    fn is_prefix_of(&self, other: &Self) -> bool {
        other.path.starts_with(&self.path)
    }

    #[inline]
    fn extend_with_slice(&mut self, slice: &[Self::EventType]) {
        self.path.extend(slice.iter().cloned());
    }
}

/// A node in the schedulers tree representation of the algorithm
pub struct TreeNode<E, C, S>
where
    C: Cancellable,
    E: HasLevelStorage,
{
    subtree: Tree<E, C, S>,
    parent: Option<Weak<Self>>,
    /// token of the worker evaluating this node. None until a worker picked it up
    token: Mutex<Option<C>>,
    generation: u64,
    result: Mutex<Option<S>>,
    _phantom: PhantomData<E>,
}

impl<E, C, S> TreeNode<E, C, S>
where
    C: Cancellable,
    E: HasLevelStorage,
{
    /// constructs a new Node in generation N, which is not yet evaluated by any worker
    #[inline]
    pub fn new(generation: u64, parent: Option<Weak<Self>>) -> Self {
        Self {
            subtree: Tree {
                children: Mutex::new(E::storage_from_fn(|_| None)),
            },
            token: Mutex::new(None),
            generation,
            result: Mutex::new(None),
            parent,
            _phantom: PhantomData,
        }
    }

    /// Walks the entire subtree starting at self, until f stops yielding children
    #[inline]
    pub fn walk_subtree<F, R>(zelf: Arc<Self>, f: &mut F) -> R
    where
        F: FnMut(Arc<Self>) -> ControlFlow<R, Arc<Self>>,
    {
        let mut root_node = zelf;
        loop {
            match f(root_node) {
                ControlFlow::Continue(node) => root_node = node,
                ControlFlow::Break(res) => return res,
            }
        }
    }

    /// can this node advance into one of it sbranches?
    #[inline]
    pub fn may_advcance<F>(&self, f: F) -> bool
    where
        F: Fn(&S) -> BranchDirective,
    {
        self.subtree.may_advcance(f)
    }
}

impl<E, C, S> Drop for TreeNode<E, C, S>
where
    C: Cancellable,
    E: HasLevelStorage,
{
    #[inline]
    fn drop(&mut self) {
        if let Some(token) = self.token.lock().as_ref() {
            token.cancel();
        }
    }
}

/// the tree representation of the algorithm in the scheduler.
/// This is the root of the tree.
pub struct Tree<E, C, S>
where
    C: Cancellable,
    E: HasLevelStorage,
{
    children: Mutex<E::LevelStorage<Option<Arc<TreeNode<E, C, S>>>>>,
}

impl<E, C, S> Tree<E, C, S>
where
    C: Cancellable,
    E: HasLevelStorage,
{
    /// Detaches all children and returns them.
    /// Dropping a node calls `cancel()` on the token of its worker, which is user code. The result must thus not be dropped while a scheduler lock is held.
    #[must_use]
    fn take_children(&self) -> E::LevelStorage<Option<Arc<TreeNode<E, C, S>>>> {
        mem::replace(&mut *self.children.lock(), E::storage_from_fn(|_| None))
    }

    /// can the root advance into on of its children?
    #[inline]
    pub fn may_advcance<F>(&self, f: F) -> bool
    where
        F: Fn(&S) -> BranchDirective,
    {
        let mut may_advance = BranchDirective::Proceed;
        let mut n_pruned = 0;

        let children = self.children.lock();

        for c in children.as_ref() {
            match c {
                None => may_advance = may_advance.and_across(&BranchDirective::Unspecified),
                Some(c) if c.result.lock().is_none() => {
                    may_advance = may_advance.and_across(&BranchDirective::Unspecified);
                }
                Some(c) => {
                    let r = c.result.lock();
                    if let Some(r) = r.as_ref() {
                        let directive = f(r);

                        if directive == BranchDirective::Prune {
                            n_pruned += 1;
                        }
                        may_advance = may_advance.and_across(&directive);
                    } else {
                        unreachable!()
                    }
                }
            }
        }

        may_advance.is_ready() || n_pruned == children.as_ref().len() - 1
    }
}

#[allow(type_alias_bounds)]
/// A scheduled item in a BFS scheduler. This corresponds to a state-transform of the root as defined by the algorithm.
pub type ScheduledTask<E: HasLevelStorage, C: Cancellable, S> =
    (RelativePath<E>, Weak<TreeNode<E, C, S>>);

// TODO improve locking scheme in layout and usage

// TODO maybe make BFScheduler generic over Searchdomain instead. Its getting out of hand here

// Note that the SyncQueue here may be relaxed, since we only advance once the true next layer has been sufficiently explored.

/// A breath first search scheduler for an algorithm T, E, S, P, A.
/// Guarantees to find a 1-minimal solution.
/// Maximizes worker utilization by preemptively scheduling predivtive paths in a breadth first manner.
pub struct BFScheduler<T, E, C, S, P, A, Q, B>
where
    C: Cancellable,
    E: HasLevelStorage,
    Q: SyncQueue<ScheduledTask<E, C, S>>,
{
    current_root: Mutex<T>,
    root_generation: AtomicU64,
    pending: AtomicUsize,

    tasks: Mutex<Tree<E, C, S>>,
    frontier: Q,
    _result: PhantomData<(S, P, A, B)>,
}

impl<T, E, C, S, P, A, Q, B> Default for BFScheduler<T, E, C, S, P, A, Q, B>
where
    C: Cancellable,
    T: Default,
    E: HasLevelStorage,
    Q: SyncQueue<ScheduledTask<E, C, S>> + Default,
{
    #[inline]
    fn default() -> Self {
        Self::new(T::default())
    }
}

impl<T, E, C, S, P, A, Q, B> BFScheduler<T, E, C, S, P, A, Q, B>
where
    C: Cancellable,
    E: HasLevelStorage,
    Q: SyncQueue<ScheduledTask<E, C, S>> + Default,
{
    /// Constructs a new `BFScheduler` with the given initial State.
    #[inline]
    pub fn new(state: T) -> Self {
        Self::new_with_queue(state, Q::default())
    }
}

impl<T, E, C, S, P, A, Q, B> BFScheduler<T, E, C, S, P, A, Q, B>
where
    C: Cancellable,
    E: HasLevelStorage,
    Q: SyncQueue<ScheduledTask<E, C, S>>,
{
    /// Constructs a new `BFScheduler` with the given initial State and queue.
    #[inline]
    pub fn new_with_queue(state: T, queue: Q) -> Self {
        Self {
            current_root: Mutex::new(state),
            root_generation: AtomicU64::new(0),
            pending: AtomicUsize::new(0),
            tasks: Mutex::new(Tree {
                children: Mutex::new(E::storage_from_fn(|_| None)),
            }),
            frontier: queue,
            _result: PhantomData,
        }
    }
}

impl<T, E, C, S, P, A, Q, B> BFScheduler<T, E, C, S, P, A, Q, B>
where
    C: Cancellable,
    T: Clone,
    E: HasLevelStorage,
    Q: SyncQueue<ScheduledTask<E, C, S>>,
{
    /// Returns the state all currently scheduled work is based on, i.e. the last one that was commited to.
    /// Once `next` returns `StepError::Terminated` and all calls to `put_result` have returned, this is the result of the search.
    /// It stays available after `notify_done`.
    #[inline]
    pub fn root_state(&self) -> T {
        self.current_root.lock().clone()
    }
}

impl<T, E, C, S, P, A, Q, B> BFScheduler<T, E, C, S, P, A, Q, B>
where
    C: Cancellable,
    T: Clone,
    E: StaticEvent + Clone,
    P: SelectionPolicy<OracleEvent = S>,
    A: Algorithm<T, E>,
    Q: SyncQueue<ScheduledTask<E, C, S>>,
{
    /// Moves the root as far down the tree as the current results allow, dropping everything that is not in its subtree.
    /// Returns true if this call advanced the root.
    fn try_advance_root(&self) -> bool {
        let (acc, lowest_node, current_generation, mut new_root) = {
            let tasks = self.tasks.lock();

            if !tasks.may_advcance(P::branch_directive) {
                return false;
            }

            // walk the tree until we find no new suitable root
            let Some((variant, mut lowest_node)) = Self::find_best(tasks.children.lock().as_ref())
            else {
                return false;
            };

            let mut path = alloc::vec![variant];

            TreeNode::walk_subtree(lowest_node.clone(), &mut |node| {
                if !node.may_advcance(P::branch_directive) {
                    return ControlFlow::Break(());
                }
                if let Some((variant, next_node)) =
                    Self::find_best(node.subtree.children.lock().as_ref())
                {
                    path.push(variant);
                    lowest_node = next_node.clone();
                    ControlFlow::Continue(next_node)
                } else {
                    ControlFlow::Break(())
                }
            });

            // The root state has to match current_generation, thus it must be cloned while tasks is locked.
            (
                path,
                lowest_node,
                self.root_generation.load(Ordering::Acquire),
                self.current_root.lock().clone(),
            )
        };

        // we clone first, drop guard, step and finally lock again in order to allow concurrent workers to continue running
        // root needs to be locked by next and put_result().
        // If we keep it locked during a potentially long step(), we could serialize the scheduler
        // HOWEVER this means that
        // a) a lot of work is potentially wasted in concurretn workers (as we will advance thge root soon, dropping many paths)
        // b) more clones than necessary are performed here. If State is very heavy, this could be very bad
        //
        // TODO we should maybe allow the user to make this choice, or do some benchmarking
        for ev in acc {
            A::step(&mut new_root, ev).expect("Algorihtm erred in put_result. This should not happen, as the exact same state was previously evaluated in next.");
        }

        let mut tasks = self.tasks.lock();
        let mut root_guard = self.current_root.lock();

        if self
            .root_generation
            .compare_exchange(
                current_generation,
                lowest_node.generation,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            // someone else updated the root (and will recheck it), or the scheduler was killed
            return false;
        }

        // we won any possible race to the root update and can safely update the root
        let new_tasks = {
            let lowest_children = lowest_node.subtree.children.lock();
            Tree {
                children: Mutex::new(<E as HasLevelStorage>::storage_from_fn(|idx| {
                    lowest_children.as_ref()[idx].clone()
                })),
            }
        };
        let old = (
            mem::replace(&mut *root_guard, new_root),
            mem::replace(&mut *tasks, new_tasks),
        );

        // dropping the old tree cancels workers, which must not happen under lock
        drop(root_guard);
        drop(tasks);
        drop(old);

        true
    }

    /// Checks wether the frontier can take `additional` items, dropping stale items if necessary.
    /// `tasks` must be locked by the caller.
    fn reserve_frontier(
        &self,
        additional: usize,
        _tasks_lock: &MutexGuard<'_, Tree<E, C, S>>,
    ) -> bool {
        let has_room =
            || self.frontier.len().saturating_add(additional) <= self.frontier.capacity();

        if has_room() {
            return true;
        }

        // one full rotation of the queue, such that order is preserved
        for _ in 0..self.frontier.len() {
            let Some(mut item) = self.frontier.pop() else {
                break;
            };
            if item.1.strong_count() == 0 {
                self.pending.fetch_sub(1, Ordering::Release);
                continue;
            }
            // we just freed a slot and nobody else can push, so this can only fail spuriously
            while let Err(rejected) = self.frontier.push(item) {
                item = rejected;
            }
        }

        has_room()
    }

    /// Finds the child the root should advance into, if any.
    fn find_best(
        children: &[Option<Arc<TreeNode<E, C, S>>>],
    ) -> Option<(E, Arc<TreeNode<E, C, S>>)> {
        let mut best: Option<(E, Arc<TreeNode<E, C, S>>)> = None;
        for (variant, child) in E::VARIANTS.as_ref().iter().zip(children.iter()) {
            let Some(child) = child else {
                continue;
            };
            let res_lock = child.result.lock();
            let Some(res) = res_lock.as_ref() else {
                continue;
            };

            match P::branch_directive(res) {
                BranchDirective::Prune | BranchDirective::Hold | BranchDirective::Unspecified => {
                    continue;
                }
                BranchDirective::Force => return Some((variant.clone(), child.clone())),
                BranchDirective::Proceed => {}
            }

            if best.as_ref().is_none_or(|(_, best)| {
                P::compare(best.result.lock().as_ref().unwrap(), res) == core::cmp::Ordering::Less
            }) {
                best = Some((variant.clone(), child.clone()));
            }
        }
        best
    }
}

impl<T, E, C, S, P, A, Q, B> StepScheduler<T, C, A::Error> for BFScheduler<T, E, C, S, P, A, Q, B>
where
    C: Cancellable + Clone,
    T: Clone,
    E: StaticEvent + Clone + Eq,
    P: SelectionPolicy<OracleEvent = S>,
    A: Algorithm<T, E>,
    S: OracleEvent + Clone,
    Q: SyncQueue<(RelativePath<E>, Weak<TreeNode<E, C, S>>)>,
    B: BackOff,
{
    type ItemMeta = Weak<TreeNode<E, C, S>>;
    type StateInterpretation = S;

    // TODO: add depth limit checking. Probably via ZST also.
    #[inline]
    fn next(&self, token: C) -> Result<ScheduledStep<T, Self::ItemMeta>, StepError<C, A::Error>> {
        // TODO we could recheck generation in the loop and restart if it does not match anymore
        let mut backoff = B::INIT;
        let (mut state, path_to_apply, weak) = 'get: {
            // A node we upgrade may be dropped by put_result concurrently, in which case we own the last reference.
            // It must not be dropped (and thus cancelled) under lock, so we keep it alive until `tasks` is released.
            let mut upgraded = SmallVec::<[_; 4]>::new();
            let tasks = self.tasks.lock();

            let root_guard = self.current_root.lock();
            let current_gen = self.root_generation.load(Ordering::Acquire);
            if current_gen == u64::MAX {
                return Err(StepError::Terminated(token));
            }
            let root = root_guard.clone();
            drop(root_guard);

            // Only put_result can make room in a full frontier, which needs `tasks`. Thus we must not wait for room here.
            // We need one slot for each missing child of the root and for each child of the node we pop, which itself frees one.
            let mut root_children = tasks.children.lock();
            let n_missing = root_children
                .as_ref()
                .iter()
                .filter(|c| c.is_none())
                .count();
            if !self.reserve_frontier(
                n_missing + E::VARIANTS.as_ref().len().saturating_sub(1),
                &tasks,
            ) {
                drop(root_children);
                drop(tasks);
                backoff.backoff();
                return Err(StepError::Busy(token));
            }

            for (variant, child) in E::VARIANTS
                .as_ref()
                .iter()
                .cloned()
                .zip(root_children.as_mut().iter_mut())
            {
                if child.is_none() {
                    self.pending.fetch_add(1, Ordering::Release);

                    let node = Arc::new(TreeNode::new(current_gen + 1, None));
                    let weak = Arc::downgrade(&node);
                    *child = Some(node);

                    let rel_path = RelativePath::new_from(current_gen, once(variant.clone()));

                    while let Err((_rel_path, _weak)) =
                        self.frontier.push((rel_path.clone(), weak.clone()))
                    {
                        backoff.backoff();
                    }
                }
            }

            drop(root_children);

            'outer: while let Some((mut rel_path, parent_node)) = self.frontier.pop() {
                let Some(parent_node_strong) = parent_node.upgrade() else {
                    self.pending.fetch_sub(1, Ordering::Release);
                    continue;
                };
                upgraded.push(parent_node_strong.clone());

                if parent_node_strong
                    .result
                    .lock()
                    .as_ref()
                    .is_some_and(|r| matches!(P::branch_directive(r), BranchDirective::Prune))
                    || parent_node_strong.generation < current_gen + 1
                {
                    self.pending.fetch_sub(1, Ordering::Release);
                    continue;
                }

                // TODO: may want to reload root and gen here
                // let current_gen = self.root_generation.load(Ordering::Acquire);
                if rel_path.generation < current_gen {
                    // walk parents until root to ensure we are on the correct lineage
                    let mut curr = parent_node_strong.clone();
                    while curr.generation > current_gen + 1 {
                        let Some(parent) = curr.parent.as_ref().and_then(|p| p.upgrade()) else {
                            break;
                        };
                        upgraded.push(parent.clone());
                        curr = parent;
                    }

                    // no parent can ever be commited, just abort this lineage
                    if curr.generation != current_gen + 1 {
                        self.pending.fetch_sub(1, Ordering::Release);
                        continue 'outer;
                    }

                    let root_children = tasks.children.lock();
                    let is_valid = root_children
                        .as_ref()
                        .iter()
                        .any(|c| c.as_ref().is_some_and(|n| Arc::ptr_eq(n, &curr)));
                    drop(root_children);

                    // our root is NOT in the global root. We are on a lineage that is deattached from root
                    if !is_valid {
                        self.pending.fetch_sub(1, Ordering::Release);
                        continue 'outer;
                    }

                    rel_path
                        .path
                        .drain(..(current_gen - rel_path.generation) as usize);
                    rel_path.generation = current_gen;
                }

                let mut children = parent_node_strong.subtree.children.lock();

                let children_iter = E::VARIANTS
                    .as_ref()
                    .iter()
                    .cloned()
                    .zip(children.as_mut().iter_mut())
                    .map(|(variant, child)| {
                        assert!(child.is_none());

                        let node = Arc::new(TreeNode::new(
                            parent_node_strong.generation + 1,
                            Some(parent_node.clone()),
                        ));

                        let weak = Arc::downgrade(&node);
                        *child = Some(node);
                        (variant, weak)
                    });

                self.pending
                    .fetch_add(E::VARIANTS.as_ref().iter().count(), Ordering::Release);

                for (variant, item) in children_iter {
                    backoff.reset();
                    let mut child_path =
                        RelativePath::new_from(rel_path.generation, rel_path.path.iter().cloned());
                    child_path.push(variant);

                    while let Err((_child_path, _item)) =
                        self.frontier.push((child_path.clone(), item.clone()))
                    {
                        backoff.backoff();
                    }
                }

                break 'get (root.clone(), rel_path.path, parent_node);
            }

            if self.pending.load(Ordering::Acquire) == 0 {
                return Err(StepError::Terminated(token));
            } else {
                return Err(StepError::Busy(token));
            }
        };

        for ev in path_to_apply {
            if let Err(e) = A::step(&mut state, ev) {
                // since we put the node into the tree already, we should try to mark it as dead
                // we can also immediately reap all of its children, as we did just put this node back into the queue
                // This does NOT ensure that no other thread runs a child/puts one back into the queue.
                // All remaining children will be reaped on the next root advance.
                if let Some(strong) = weak.upgrade() {
                    let mut r_lock = strong.result.lock();
                    debug_assert!(r_lock.is_none(), "someone else evaluated our node??");
                    *r_lock = Some(<S as OracleEvent>::DEAD.clone());
                    drop(r_lock);
                    drop(strong.subtree.take_children());
                }
                self.pending.fetch_sub(1, Ordering::Release);
                // this may have been the last result the root was waiting for
                while self.try_advance_root() {}
                return Err(StepError::Algorithmic((token, e)));
            }
        }

        // The token is attached last, since it is handed back to the caller on failure.
        match weak.upgrade() {
            Some(node) => *node.token.lock() = Some(token),
            // the node was dropped in the meantime
            None => token.cancel(),
        }

        Ok(ScheduledStep::new(state, weak))
    }

    #[inline]
    fn put_result(&self, path: ScheduledStep<T, Self::ItemMeta>, event: Self::StateInterpretation) {
        _ = self
            .pending
            .fetch_update(Ordering::Release, Ordering::Acquire, |c| {
                Some(c.saturating_sub(1))
            });

        let Some(node) = path.meta().upgrade() else {
            // already cancelled
            return;
        };

        // must outlive the lock on `tasks`, see `take_children`
        let mut pruned = None;

        let may_advance = {
            let _tasks = self.tasks.lock();

            let current_generation = self.root_generation.load(Ordering::Acquire);

            let item_gen = node.generation;

            *node.result.lock() = Some(event);

            if node
                .result
                .lock()
                .as_ref()
                .is_some_and(|r| matches!(P::branch_directive(r), BranchDirective::Prune))
            {
                // reap all children
                // Note that it is possible for a child to be correct. Since we do not search for global optimum, this does not matter. Any path to q-minimality is fine.

                // retain all branches that are
                // a) not a subtree of us

                // then drop all of our children.
                // This will invalidate Weak references in frontier and tasks and ensure no further exploration (because tasks is locked right now, no radce exists).
                // This is simply here because we may not be the last of our siblings to be done. in this case we can already remove our subtree
                pruned = Some(node.subtree.take_children());
            }

            // Only results of the roots children (generation root_gen + 1) can make the root advance.
            item_gen == current_generation.wrapping_add(1)
        };

        drop(pruned);

        if !may_advance {
            return;
        }

        // The root is stepped without holding `tasks`, so results for the children of the new root may be put before it is commited.
        // Those are not yet in generation root_gen + 1, and thus do not trigger an advancement themselves.
        // We need to recheck after each commit, otherwise the root would be stuck, while the frontier grows indefinitely.
        while self.try_advance_root() {}
    }

    #[inline]
    fn notify_done(&self) {
        let tasks_guard = self.tasks.lock();
        let serialize_next = self.current_root.lock();

        self.root_generation.store(u64::MAX, Ordering::Release);
        self.frontier.clear();
        self.pending.store(0, Ordering::Release);
        let children = tasks_guard.take_children();

        drop(serialize_next);
        drop(tasks_guard);
        drop(children);
    }

    #[inline]
    fn is_cancelled(&self, item: &ScheduledStep<T, Self::ItemMeta>) -> bool {
        item.meta().upgrade().is_none_or(|item| {
            // clone first, such that no user code runs while the lock is held
            let token = item.token.lock().clone();
            token.is_some_and(|token| token.is_cancelled())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    ramis_core::generate_static_event!(
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        enum Event {
            A,
            B,
        }
    );

    #[test]
    fn relative_path_replay() {
        let mut path = RelativePath::new(3);
        path.push(Event::A);
        let prefix = path.clone();
        path.extend_with_slice(&[Event::B, Event::A]);

        assert_eq!(
            path,
            RelativePath::new_from(3, [Event::A, Event::B, Event::A].into_iter())
        );
        assert!(prefix.is_prefix_of(&path));
        assert!(path.is_prefix_of(&path));
        assert!(!path.is_prefix_of(&prefix));
        assert!(!RelativePath::new_from(3, once(Event::B)).is_prefix_of(&path));
    }
}
