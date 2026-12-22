"""
Parallel delta debugging (ddmin) on top of the BFS scheduler.

Every level of the search tree tests one window of candidates:

- event `i > 0` means "candidate `i - 1` of the window was accepted" and continues with the reduced input.
- event `0` means "the entire window was rejected" and continues with the next window. This needs no test.

The most likely outcome is that a candidate is rejected. Since event `0` is scheduled first, idle workers already test
the next window, before looking into what would follow an accepted candidate.

Run with `uv run python python/examples/ddmin.py`.
"""

import asyncio
import random
import time
from collections.abc import Awaitable, Callable, Sequence
from enum import Enum, auto
from functools import lru_cache
from typing import TYPE_CHECKING, NamedTuple, final, override

from lib_ramis import CancelToken, GenericResult, PyState
from lib_ramis.nary import create_nary_scheduler

if TYPE_CHECKING:
    from lib_ramis.nary import NAryEvent

    DDMinStateBase = PyState[NAryEvent]
else:
    # only generic in the type stubs
    DDMinStateBase = PyState

type Oracle[T] = Callable[[list[T]], Awaitable[bool]]
type Indices = tuple[int, ...]

# branching factors >= 2 supported by create_nary_scheduler
BRANCHING_FACTORS = (2, 3, 4, 5, 6, 7, 8, 16, 32, 64, 128, 255)

REJECT = 0
SKIP = 1
ACCEPT_NOW = 2**64 - 1


class Candidate(NamedTuple):
    """Either keeps only, or removes `[start, end)` of an input that is split into `n` chunks."""

    n: int
    start: int
    end: int
    keep: bool


@lru_cache(maxsize=None)
def candidates(length: int, n: int) -> list[Candidate]:
    """
    All candidates ddmin tries for an input, beginning with `n` chunks.
    The last ones always remove each element on its own. If all are rejected, the input is thus 1-minimal.
    """
    result: list[Candidate] = []
    n = min(n, length)
    while length > 1:
        chunks = [(length * i // n, length * (i + 1) // n) for i in range(n)]
        result += [Candidate(n, start, end, True) for start, end in chunks]
        if n > 2:  # for two chunks, removing one is the same as keeping the other
            result += [Candidate(n, start, end, False) for start, end in chunks]
        if n == length:
            break
        n = min(2 * n, length)
    return result


class Kind(Enum):
    TEST = auto()
    """`kept` is a new candidate, which must be tested"""
    WINDOW = auto()
    """same input as the parent, but at the next window"""
    EXHAUSTED = auto()
    """there is no such candidate or window"""


@final
class DDMinState(DDMinStateBase):
    def __init__(
        self, kept: Indices, window: int, n: int = 2, cursor: int = 0, kind: Kind = Kind.WINDOW
    ) -> None:
        super().__init__()
        self.kept = kept
        self.window = window
        self.n = n
        self.cursor = cursor
        self.kind = kind

    @override
    def step(self, event: NAryEvent) -> DDMinState:
        available = candidates(len(self.kept), self.n)
        index = self.cursor + (self.window if event.index == 0 else event.index - 1)

        if self.kind is Kind.EXHAUSTED or index >= len(available):
            return DDMinState(self.kept, self.window, kind=Kind.EXHAUSTED)
        if event.index == 0:
            return DDMinState(self.kept, self.window, self.n, index)

        n, start, end, keep = available[index]
        if keep:
            return DDMinState(self.kept[start:end], self.window, kind=Kind.TEST)
        # stay at the current granularity, as the remaining chunks are likely to be removable as well
        kept = self.kept[:start] + self.kept[end:]
        return DDMinState(kept, self.window, max(n - 1, 2), kind=Kind.TEST)


@final
class TestToken(CancelToken):
    """Aborts the test of a step, once the scheduler does not need it anymore. Must only be used on the event loop."""

    def __init__(self) -> None:
        super().__init__()
        self.cancelled = False
        self.test: asyncio.Future[bool] | None = None

    @override
    def cancel(self) -> None:
        self.cancelled = True
        if self.test is not None:
            _ = self.test.cancel()

    @override
    def is_cancelled(self) -> bool:
        return self.cancelled


async def ddmin[T](
    items: Sequence[T], oracle: Oracle[T], *, workers: int = 15, greedy: bool = True
) -> list[T]:
    """
    Reduces `items` to a 1-minimal list still accepted by `oracle`, i.e. removing any single element gets it rejected.
    The oracle must be deterministic and accept `items`. The empty list is never tested.

    If `greedy`, any accepted candidate is taken as soon as nothing before it is pending. Otherwise the entire window is
    tested first and the smallest accepted candidate is taken.
    """
    if workers < 1:
        raise ValueError("at least one worker is needed")
    if not await oracle(list(items)):
        raise ValueError("the oracle must accept the initial input")

    # one window should keep all workers busy
    branching_factor = next((b for b in BRANCHING_FACTORS if b > workers), BRANCHING_FACTORS[-1])
    scheduler = create_nary_scheduler(
        branching_factor, DDMinState(tuple(range(len(items))), window=branching_factor - 1)
    )
    known: dict[Indices, bool] = {}

    async def is_accepted(kept: Indices, token: TestToken) -> bool:
        if kept not in known:
            token.test = asyncio.ensure_future(oracle([items[i] for i in kept]))
            try:
                # in contrast to awaiting the test itself, this does not raise if the token cancels it
                _ = await asyncio.wait([token.test])
            finally:
                _ = token.test.cancel()
            if token.test.cancelled():
                return False  # the scheduler dropped this step already and ignores the result
            known[kept] = token.test.result()
        return known[kept]

    async def worker() -> None:
        # Pending tests can only rule work out, but never add any. So if there is nothing to do now, there never will be.
        while (step := scheduler.next(token := TestToken())) is not None:
            state = step.state
            match state.kind:
                case Kind.EXHAUSTED:
                    score = REJECT
                case Kind.WINDOW:
                    # below any accepted candidate, so this is only taken once the entire window is rejected
                    score = SKIP
                case Kind.TEST:
                    if not await is_accepted(state.kept, token):
                        score = REJECT
                    elif greedy:
                        score = ACCEPT_NOW
                    else:
                        score = SKIP + 1 + len(items) - len(state.kept)
            # cancelled steps must be handed back too, otherwise the scheduler considers them pending forever
            scheduler.put_result(step, GenericResult(score))
            # let finished tests report first, they may make the next step obsolete
            await asyncio.sleep(0)

    async with asyncio.TaskGroup() as group:
        for _ in range(workers):
            _ = group.create_task(worker())

    return [items[i] for i in scheduler.root_state().kept]


async def main() -> None:
    rng = random.Random(0)
    items = list(range(500))
    needed = set(rng.sample(items, 8))

    for workers in (1, 15):
        n_tests = 0

        async def oracle(candidate: list[int]) -> bool:
            nonlocal n_tests
            n_tests += 1
            await asyncio.sleep(rng.uniform(0.002, 0.006))
            return needed <= set(candidate)

        start = time.perf_counter()
        result = await ddmin(items, oracle, workers=workers)
        elapsed = time.perf_counter() - start
        print(f"{workers:2} workers: {elapsed:.2f}s, {n_tests} tests, {len(items)} -> {result}")


if __name__ == "__main__":
    asyncio.run(main())
