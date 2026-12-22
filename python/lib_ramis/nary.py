from typing import Any, Protocol, TypeVar

from .lib_ramis import nary

create_nary_scheduler = nary.create_nary_scheduler

# The concrete classes depend on the branching factor. These only describe their common interface, see nary.pyi.
_StateT = TypeVar("_StateT")
_StateT_co = TypeVar("_StateT_co", covariant=True)


class NAryEvent(Protocol):
    @property
    def index(self) -> int: ...


class NAryStep(Protocol[_StateT_co]):
    @property
    def state(self) -> _StateT_co: ...


class NAryBFS(Protocol[_StateT]):
    @property
    def branching_factor(self) -> int: ...
    def next(self, cancel_token: Any) -> NAryStep[_StateT]: ...
    def put_result(self, step: NAryStep[_StateT], result: Any) -> None: ...
    def notify_done(self) -> None: ...
    def is_cancelled(self, item: NAryStep[_StateT]) -> bool: ...
    def root_state(self) -> _StateT: ...
