from abc import ABC, abstractmethod
from typing import Generic, Self, TypeVar

from . import binary as binary
from . import traced as traced
from . import nary as nary

_EventT = TypeVar("_EventT")

class StepError(Exception):
    """The scheduler cannot hand out a step."""

class Terminated(StepError):
    """The search is done, there will be no more steps."""

class Busy(StepError):
    """There is no step available right now, but results are still pending."""

class CancelToken(ABC):
    def __init__(self) -> None: ...
    @abstractmethod
    def cancel(self) -> None:
        """
        Called by the scheduler once the result of the step is not needed anymore.
        Exceptions are passed to `sys.unraisablehook`.
        """
    @abstractmethod
    def is_cancelled(self) -> bool: ...

class PyState(ABC, Generic[_EventT]):
    def __init__(self) -> None: ...
    @abstractmethod
    def step(self, event: _EventT) -> Self:
        """
        Must be deterministic, since it is called again if the search commits to this branch.
        Exceptions are raised in the call to `next` that needed this state. The branch is discarded in this case.
        """

class GenericResult:
    def __init__(self, r: int) -> None: ...
    def is_dead(self) -> bool: ...
    def is_accepted(self) -> bool: ...
    def raw_score(self) -> int: ...

class GenericResultInterpretor:
    def __init__(self) -> None: ...
