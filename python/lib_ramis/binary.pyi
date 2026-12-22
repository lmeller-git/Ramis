import enum
from typing import Generic, TypeVar
from lib_ramis import CancelToken, PyState, GenericResult

_BinaryStateT = TypeVar("_BinaryStateT", bound=PyState[BinaryEvent])

class BinaryEvent(enum.Enum):
    No = 0
    Yes = 1

class BinaryBFSStep(Generic[_BinaryStateT]):
    def state(self) -> _BinaryStateT: ...

class BinaryBFS(Generic[_BinaryStateT]):
    def __init__(self, state: _BinaryStateT) -> None: ...
    def next(self, cancel_token: CancelToken) -> BinaryBFSStep[_BinaryStateT]:
        """
        Returns the next step to evaluate.
        Raises `Terminated` if there are none left, `Busy` if there may be some later and any exception raised in `PyState.step`.
        """
    def put_result(self, step: BinaryBFSStep[_BinaryStateT], result: GenericResult) -> None: ...
    def notify_done(self) -> None: ...
    def is_cancelled(self, item: BinaryBFSStep[_BinaryStateT]) -> bool: ...
    def root_state(self) -> _BinaryStateT: ...
