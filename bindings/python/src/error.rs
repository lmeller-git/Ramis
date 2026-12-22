use pyo3::{
    create_exception,
    exceptions::{PyException, PyRuntimeError},
    prelude::*,
};

use crate::{PyCancelToken, PyError};

create_exception!(
    lib_ramis,
    StepError,
    PyException,
    "The scheduler cannot hand out a step."
);
create_exception!(
    lib_ramis,
    Terminated,
    StepError,
    "The search is done, there will be no more steps."
);
create_exception!(
    lib_ramis,
    Busy,
    StepError,
    "There is no step available right now, but results are still pending."
);

/// Exceptions raised in `PyState.step` are passed on as is.
pub(crate) fn into_py_err(error: ramis_schedule::StepError<PyCancelToken, PyError>) -> PyErr {
    match error {
        ramis_schedule::StepError::Terminated(_) => Terminated::new_err("the search is done"),
        ramis_schedule::StepError::Busy(_) => Busy::new_err("results are still pending"),
        ramis_schedule::StepError::Algorithmic((_, error)) => error,
        ramis_schedule::StepError::TODO(_) => StepError::new_err("unexpected scheduler error"),
    }
}

/// Error for using a step after `put_result`, which takes its content.
pub(crate) fn step_consumed() -> PyErr {
    PyRuntimeError::new_err("the step was already handed back to the scheduler")
}

pub(crate) fn register(m: &Bound<'_, PyModule>) -> PyResult<()> {
    let py = m.py();
    m.add("StepError", py.get_type::<StepError>())?;
    m.add("Terminated", py.get_type::<Terminated>())?;
    m.add("Busy", py.get_type::<Busy>())
}
