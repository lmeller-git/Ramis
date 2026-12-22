import subprocess
import sys

import pytest
from typing import override
from lib_ramis import Busy, CancelToken, GenericResult, PyState, StepError, Terminated
from lib_ramis.binary import BinaryEvent, BinaryBFS
from lib_ramis.nary import NAryEvent, create_nary_scheduler
from lib_ramis.traced import Trace, TracedBFS

# --- 1. Mock Subclasses for Testing ---


class CounterState(PyState[BinaryEvent]):
    """A custom state that tracks a counter based on Binary events."""

    def __init__(self, value: int):
        super().__init__()
        self.value: int = value

    @override
    def step(self, event: BinaryEvent) -> "CounterState":
        if event == BinaryEvent.Yes:
            return CounterState(self.value + 1)
        elif event == BinaryEvent.No:
            return CounterState(self.value - 1)


class SimpleToken(CancelToken):
    """A custom cancellation token."""

    def __init__(self):
        super().__init__()
        self._cancelled: bool = False

    @override
    def cancel(self) -> None:
        self._cancelled = True

    @override
    def is_cancelled(self) -> bool:
        return self._cancelled


# --- 2. The Tests ---


def test_generic_result_basics():
    """Test that the static methods and properties of GenericResult work."""
    res = GenericResult(10)
    assert res.raw_score() == 10
    assert not res.is_dead()

    dead_res = GenericResult(0)
    assert dead_res.raw_score() == 0
    assert dead_res.is_dead()


def test_binary_enum():
    """Test that the Binary enum exposes Yes/No variants properly."""
    assert BinaryEvent.Yes != BinaryEvent.No
    assert isinstance(BinaryEvent.Yes, BinaryEvent)


def test_custom_cancel_token():
    """Test that Rust can read the custom CancelToken subclass state."""
    token = SimpleToken()
    assert not token.is_cancelled()

    token.cancel()
    assert token.is_cancelled()


def test_bfs_scheduler_loop():
    """
    Integration test: drives the Rust BFS scheduler using custom Python subclasses.
    """
    initial_state = CounterState(0)
    token = SimpleToken()

    scheduler = BinaryBFS(initial_state)

    step1 = scheduler.next(token)

    state1 = step1.state()
    assert isinstance(state1, CounterState)

    assert state1.value in (1, -1)

    scheduler.put_result(step1, GenericResult(1))

    step2 = scheduler.next(token)

    state2: CounterState = step2.state()
    assert state2.value in (1, -1)
    assert state1.value != state2.value

    assert scheduler.root_state() is initial_state
    scheduler.put_result(step2, GenericResult(2**64 - 1))
    assert scheduler.root_state().value == state2.value

    scheduler.notify_done()


def test_bfs_cancellation():
    """Ensures the scheduler respects the custom CancelToken."""
    initial_state = CounterState(10)
    token = SimpleToken()
    scheduler = BinaryBFS(initial_state)

    token.cancel()

    _ = scheduler.next(token)

    scheduler.notify_done()
    with pytest.raises(Terminated):
        _ = scheduler.next(token)


_CONCURRENT_CANCEL_SCRIPT = """
import threading
from lib_ramis import CancelToken, GenericResult, PyState
from lib_ramis.binary import BinaryBFS

cancelling = threading.Event()

class State(PyState):
    def step(self, event):
        return self

class SlowToken(CancelToken):
    def cancel(self):
        cancelling.set()
        # releases the GIL, such that the main thread runs while we are cancelling
        threading.Event().wait(0.1)

    def is_cancelled(self):
        return False

scheduler = BinaryBFS(State())
steps = [scheduler.next(SlowToken()) for _ in range(4)]
accept = GenericResult(2**64 - 1)
worker = threading.Thread(target=scheduler.put_result, args=(steps[0], accept))
worker.start()
assert cancelling.wait(5)
scheduler.next(SlowToken())
worker.join()
"""


def test_concurrent_cancel_does_not_deadlock():
    """
    A token may release the GIL in cancel(), while another thread uses the scheduler.
    Runs in a subprocess, since a deadlock would block the GIL and thus the entire test run.
    """
    _ = subprocess.run([sys.executable, "-c", _CONCURRENT_CANCEL_SCRIPT], check=True, timeout=20)


def test_traced_bfs_scheduler_loop():
    """
    Integration test: drives the TracedBFS scheduler.
    """
    token = SimpleToken()

    scheduler = TracedBFS()

    step1 = scheduler.next(token)

    trace1 = step1.path()
    assert isinstance(trace1, Trace)

    list1 = trace1.to_list()
    assert len(list1) == 1
    assert isinstance(list1[0], bool)

    scheduler.put_result(step1, GenericResult(1))

    step2 = scheduler.next(token)

    trace2 = step2.path()
    list2 = trace2.to_list()
    assert len(list2) == 1
    assert list1[0] != list2[0]

    assert scheduler.root_path().to_list() == []
    scheduler.put_result(step2, GenericResult(2**64 - 1))
    assert scheduler.root_path().to_list() == list2

    scheduler.notify_done()


class NAryCounterState(PyState[NAryEvent]):
    """A custom state that tracks path decisions via the NAryEvent index."""

    def __init__(self, value: int):
        super().__init__()
        self.value: int = value

    @override
    def step(self, event: NAryEvent) -> NAryCounterState:
        assert hasattr(event, "index")
        return NAryCounterState(self.value + event.index)


# --- Tests ---


def test_nary_scheduler_loop():
    """
    Integration test: drives the dynamic N-ary scheduler using the factory function.
    Ensures that compile-time array structures route properly via runtime branching factors.
    """
    branching_factor = 4
    initial_state = NAryCounterState(10)
    token = SimpleToken()

    scheduler = create_nary_scheduler(branching_factor, initial_state)

    assert scheduler.branching_factor == branching_factor

    step1 = scheduler.next(token)
    assert hasattr(step1, "state")

    state = step1.state
    assert isinstance(state, NAryCounterState)
    assert state.value < 10 + branching_factor

    scheduler.put_result(step1, GenericResult(42))

    step2 = scheduler.next(token)

    state2 = step2.state
    assert state2.value < 10 + 2 * branching_factor

    assert state2.value != state.value

    scheduler.put_result(step2, GenericResult(0))

    scheduler.notify_done()

    with pytest.raises(Terminated):
        _ = scheduler.next(token)


def test_nary_scheduler_invalid_branching_factor():
    """Ensures uncompiled branching factors raise a clean Python ValueError."""
    initial_state = NAryCounterState(0)

    with pytest.raises(ValueError, match="Unsupported branching factor: 999"):
        _ = create_nary_scheduler(999, initial_state)


def test_busy_until_pending_results_are_in():
    scheduler = BinaryBFS(CounterState(0))
    # two children of the root, followed by those of the first one
    first, *others = [scheduler.next(SimpleToken()) for _ in range(4)]
    for step in others:
        scheduler.put_result(step, GenericResult(0))

    with pytest.raises(Busy) as error:
        _ = scheduler.next(SimpleToken())
    assert isinstance(error.value, StepError)

    scheduler.put_result(first, GenericResult(0))
    with pytest.raises(Terminated) as error:
        _ = scheduler.next(SimpleToken())
    assert isinstance(error.value, StepError)


class FailingState(CounterState):
    """Can only be decremented"""

    @override
    def step(self, event: BinaryEvent) -> "FailingState":
        if event == BinaryEvent.Yes:
            raise ValueError("cannot increment")
        return FailingState(self.value - 1)


def test_exception_in_step_is_raised_and_discards_branch():
    scheduler = BinaryBFS(FailingState(0))
    scheduler.put_result(scheduler.next(SimpleToken()), GenericResult(1))

    with pytest.raises(ValueError, match="cannot increment"):
        _ = scheduler.next(SimpleToken())

    # the only other branch was evaluated already, so the search continues from there
    assert scheduler.root_state().value == -1
    assert scheduler.next(SimpleToken()).state().value == -2


def test_step_must_return_a_state():
    class InvalidState(CounterState):
        @override
        def step(self, event: BinaryEvent) -> "InvalidState":
            return 42  # pyright: ignore[reportReturnType]

    with pytest.raises(TypeError):
        _ = BinaryBFS(InvalidState(0)).next(SimpleToken())


def test_exception_in_token_is_unraisable(monkeypatch: pytest.MonkeyPatch):
    errors: list[str] = []
    monkeypatch.setattr(sys, "unraisablehook", lambda args: errors.append(str(args.exc_value)))

    class BrokenToken(CancelToken):
        @override
        def cancel(self) -> None:
            raise ValueError("cancel")

        @override
        def is_cancelled(self) -> bool:
            raise ValueError("is_cancelled")

    scheduler = BinaryBFS(CounterState(0))
    step = scheduler.next(BrokenToken())

    assert not scheduler.is_cancelled(step)
    assert errors == ["is_cancelled"]

    scheduler.notify_done()
    assert errors == ["is_cancelled", "cancel"]


def test_step_cannot_be_used_after_put_result():
    scheduler = BinaryBFS(CounterState(0))
    step = scheduler.next(SimpleToken())
    scheduler.put_result(step, GenericResult(1))

    with pytest.raises(RuntimeError, match="already handed back"):
        scheduler.put_result(step, GenericResult(1))
    with pytest.raises(RuntimeError, match="already handed back"):
        _ = step.state()


def test_generic_at_runtime():
    assert PyState[BinaryEvent].__origin__ is PyState  # pyright: ignore[reportAttributeAccessIssue, reportUnknownMemberType]
    assert BinaryBFS[CounterState](CounterState(1)).root_state().value == 1
    assert CounterState.__mro__[1] is PyState
