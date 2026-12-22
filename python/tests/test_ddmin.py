import asyncio
import random

import pytest
from examples.ddmin import candidates, ddmin


def sequential_ddmin(items: list[int], accepts) -> list[int]:  # pyright: ignore[reportMissingParameterType]
    """Textbook ddmin, one candidate after the other."""
    n = 2
    while True:
        for c in candidates(len(items), n):
            reduced = items[c.start : c.end] if c.keep else items[: c.start] + items[c.end :]
            if accepts(reduced):
                items, n = reduced, 2 if c.keep else max(c.n - 1, 2)
                break
        else:
            return items


def run(items: list[int], accepts, **kwargs) -> list[int]:  # pyright: ignore[reportMissingParameterType]
    rng = random.Random(0)

    async def oracle(candidate: list[int]) -> bool:
        assert candidate, "the empty list must not be tested"
        # finish out of order
        for _ in range(rng.randrange(8)):
            await asyncio.sleep(0)
        return accepts(candidate)

    async def with_timeout() -> list[int]:
        return await asyncio.wait_for(ddmin(items, oracle, **kwargs), timeout=20)

    return asyncio.run(with_timeout())


def assert_one_minimal(result: list[int], accepts) -> None:  # pyright: ignore[reportMissingParameterType]
    assert accepts(result)
    if len(result) > 1:
        for i in range(len(result)):
            assert not accepts(result[:i] + result[i + 1 :])


@pytest.mark.parametrize("greedy", [True, False])
@pytest.mark.parametrize("workers", [1, 4, 15, 40])
@pytest.mark.parametrize("seed", range(5))
def test_finds_needed_items(seed: int, workers: int, greedy: bool):
    rng = random.Random(seed)
    items = list(range(rng.randint(10, 80)))
    needed = set(rng.sample(items, rng.randint(1, 8)))

    result = run(items, lambda c: needed <= set(c), workers=workers, greedy=greedy)
    assert result == sorted(needed)


@pytest.mark.parametrize("greedy", [True, False])
@pytest.mark.parametrize("workers", [1, 4, 15])
@pytest.mark.parametrize("seed", range(10))
def test_non_monotone_oracle_is_one_minimal(seed: int, workers: int, greedy: bool):
    """Subsets of a rejected candidate may be accepted, so many different results are correct."""
    items = list(range(30))

    def accepts(candidate: list[int]) -> bool:
        return candidate == items or (sum(candidate) * 7 + len(candidate) + seed) % 5 == 0

    assert_one_minimal(run(items, accepts, workers=workers, greedy=greedy), accepts)


@pytest.mark.parametrize("seed", range(10))
def test_single_worker_matches_sequential_ddmin(seed: int):
    items = list(range(40))

    def accepts(candidate: list[int]) -> bool:
        return candidate == items or (sum(candidate) * 7 + len(candidate) + seed) % 5 == 0

    assert run(items, accepts, workers=1) == sequential_ddmin(items, accepts)


@pytest.mark.parametrize("length", range(6))
def test_nothing_removable(length: int):
    items = list(range(length))

    async def oracle(candidate: list[int]) -> bool:
        return candidate == items

    assert asyncio.run(ddmin(items, oracle)) == items


@pytest.mark.parametrize("length", range(1, 6))
def test_everything_but_one_removable(length: int):
    assert len(run(list(range(length)), lambda _: True)) == 1


def test_rejected_input_is_an_error():
    with pytest.raises(ValueError, match="must accept"):
        _ = run([1, 2], lambda _: False)


def test_oracle_error_is_raised():
    def accepts(candidate: list[int]) -> bool:
        if len(candidate) < 5:
            raise RuntimeError("broken oracle")
        return True

    with pytest.raises(ExceptionGroup) as error:
        _ = run(list(range(20)), accepts)
    assert error.group_contains(RuntimeError, match="broken oracle")
