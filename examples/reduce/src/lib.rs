use std::{
    hint::black_box,
    sync::{Arc, LazyLock, Mutex},
    time::Duration,
};

use dry::{MockEvent, MockPath};
use ramis::{
    schedule::StepError,
    traits::{Cancellable, OracleEvent, SelectionPolicy, StepScheduler},
};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Debug, Default)]
pub struct MockCancelToken {
    token: CancellationToken,
}

impl MockCancelToken {
    #[must_use]
    #[inline]
    pub fn new() -> Self {
        Self {
            token: CancellationToken::new(),
        }
    }

    #[must_use]
    #[inline]
    pub fn token(&self) -> &CancellationToken {
        &self.token
    }
}

impl Cancellable for MockCancelToken {
    #[inline]
    fn cancel(&self) {
        self.token.cancel();
    }

    #[inline]
    fn is_cancelled(&self) -> bool {
        self.token.is_cancelled()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MockInterpretationResult {
    Dead,
    Valid { length: usize },
    Good,
}

impl OracleEvent for MockInterpretationResult {
    const ACCEPTED: Option<&Self> = Some(&Self::Good);
    const DEAD: &Self = &Self::Dead;
}

pub struct MockResultInterpretor;

impl SelectionPolicy for MockResultInterpretor {
    type OracleEvent = MockInterpretationResult;

    #[inline]
    fn compare(a: &MockInterpretationResult, b: &MockInterpretationResult) -> std::cmp::Ordering {
        match (a, b) {
            (MockInterpretationResult::Good, _) => std::cmp::Ordering::Greater,
            (_, MockInterpretationResult::Good) => std::cmp::Ordering::Less,
            (
                MockInterpretationResult::Valid { length: l1 },
                MockInterpretationResult::Valid { length: l2 },
            ) => l2.cmp(l1),
            (MockInterpretationResult::Dead, MockInterpretationResult::Dead) => {
                std::cmp::Ordering::Equal
            }
            (MockInterpretationResult::Valid { .. }, MockInterpretationResult::Dead) => {
                std::cmp::Ordering::Greater
            }
            (MockInterpretationResult::Dead, MockInterpretationResult::Valid { .. }) => {
                std::cmp::Ordering::Less
            }
        }
    }
}

#[derive(Default, Debug)]
pub struct Minimal(pub Mutex<Vec<u16>>);

pub static MINIMAL: LazyLock<Arc<Minimal>> = LazyLock::new(Arc::default);

pub const CRITICAL_TOKENS: &[u16] = &[
    4, 11, 22, 33, 78, 42, 90, 2342, 123, 22, 23444, 19829, 21333, 11, 1, 2183, 9902, 23947, 12843,
    23, 55, 1, 233,
];

#[inline]
pub fn algo(path: &MockPath, base_query: &mut Vec<u16>) {
    let mut kept_items = Vec::with_capacity(base_query.len());

    for (i, &val) in base_query.iter().enumerate() {
        let should_remove = path.p.get(i).map(|e| e.0).unwrap_or(false);
        if !should_remove {
            kept_items.push(val);
        }
    }

    *base_query = kept_items;
}

fn do_algo(path: &MockPath, mut base_query: Vec<u16>) -> MockInterpretationResult {
    if path.p.len() > base_query.len() {
        return MockInterpretationResult::Dead;
    }

    algo(path, &mut base_query);
    oracle(&base_query, path.p.last().unwrap())
}

#[inline]
pub async fn run_worker<S>(scheduler: Arc<S>, base_query: Vec<u16>)
where
    S: StepScheduler<MockPath, MockCancelToken, (), StateInterpretation = MockInterpretationResult>,
    S::ItemMeta: Send + 'static + Clone,
{
    loop {
        let query = base_query.clone();
        let token = MockCancelToken::new();

        let path = match scheduler.next(token.clone()) {
            Ok(path) => path,
            Err(StepError::Busy(_)) => {
                // other workers need to finish first. There may be more work afterwards
                tokio::time::sleep(Duration::from_millis(1)).await;
                continue;
            }
            Err(_) => return,
        };

        let (tx, rx) = tokio::sync::oneshot::channel();
        let path_ = path.state().clone();

        tokio::spawn(async move {
            let res = tokio::task::spawn_blocking(move || do_algo(&path_, query)).await;
            if let Ok(interpretation) = res {
                let _ = tx.send(interpretation);
            }
        });

        tokio::select! {
            _ = token.token().cancelled() => {
                // Cancelled by scheduler. The branch is already gone, so the result is ignored.
                // We still need to hand the step back, as the scheduler counts it as pending otherwise and never terminates.
                scheduler.put_result(path, MockInterpretationResult::Dead);
            }
            Ok(interpretation) = rx => {
                scheduler.put_result(path, interpretation);
            }
        }
    }
}

#[inline]
pub fn oracle(query: &[u16], decision: &MockEvent) -> MockInterpretationResult {
    let mut x: i32 = 0;
    for _ in 0..5_000_000 {
        x = x.wrapping_add(1);
        black_box(x);
    }

    let res = CRITICAL_TOKENS.iter().all(|token| query.contains(token));
    if res {
        let mut min = MINIMAL.0.lock().unwrap();
        if min.len() > query.len() || min.is_empty() {
            *min = query.to_vec();
        }

        if decision.0 {
            return MockInterpretationResult::Good;
        }

        return MockInterpretationResult::Valid {
            length: query.len(),
        };
    }
    MockInterpretationResult::Dead
}
