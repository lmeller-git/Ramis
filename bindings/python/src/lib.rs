#![allow(
    clippy::clone_on_copy,
    clippy::missing_inline_in_public_items,
    reason = "triggered by pyo3 generated code; inlining across crates is irrelevant for a cdylib"
)]

use pyo3::{
    prelude::*,
    types::{PyDict, PyTuple},
};
use ramis_core::{Algorithm, Cancellable, OracleEvent, SelectionPolicy, sync::Arc};

use crate::{
    binary::{BinaryBFS, BinaryBFSStep, BinaryEvent},
    nary::create_nary_scheduler,
    traced::{Trace, TracedBFS, TracedStep},
};

mod binary;
mod error;
mod macros;
mod nary;
mod traced;

#[pyclass(subclass, from_py_object)]
#[derive(Clone, Debug, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct CancelToken;

#[pymethods]
impl CancelToken {
    #[new]
    #[pyo3(signature = (*_args, **_kwargs))]
    fn new(_args: &Bound<'_, PyTuple>, _kwargs: Option<&Bound<'_, PyDict>>) -> Self {
        CancelToken
    }
}

#[derive(Clone)]
pub struct PyCancelToken(Arc<Py<CancelToken>>);

impl Cancellable for PyCancelToken {
    fn cancel(&self) {
        // this may run while a node is dropped, so there is nobody to raise the exception to
        Python::attach(|py| {
            if let Err(e) = self.0.call_method0(py, "cancel") {
                e.write_unraisable(py, Some(self.0.bind(py)));
            }
        });
    }

    fn is_cancelled(&self) -> bool {
        Python::attach(|py| {
            self.0
                .call_method0(py, "is_cancelled")
                .and_then(|res| res.is_truthy(py))
                .unwrap_or_else(|e| {
                    e.write_unraisable(py, Some(self.0.bind(py)));
                    false
                })
        })
    }
}

/// Whatever was raised in `PyState.step`
pub(crate) type PyError = PyErr;

#[pyclass(subclass, from_py_object, generic)]
#[derive(Clone, Debug, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct PyState;

#[pymethods]
impl PyState {
    #[new]
    #[pyo3(signature = (*_args, **_kwargs))]
    fn new(_args: &Bound<'_, PyTuple>, _kwargs: Option<&Bound<'_, PyDict>>) -> Self {
        PyState
    }
}

#[derive(Debug)]
pub struct PyStateWrapper(Py<PyState>);

impl Clone for PyStateWrapper {
    fn clone(&self) -> Self {
        Python::attach(|py| Self(self.0.clone_ref(py)))
    }
}

#[derive(Clone, Debug, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct PyAlgorithm;

impl<Event> Algorithm<PyStateWrapper, Event> for PyAlgorithm
where
    Event: for<'py> IntoPyObject<'py>,
{
    type Error = PyError;

    fn step(state: &mut PyStateWrapper, event: Event) -> Result<(), Self::Error> {
        Python::attach(|py| {
            let next = state.0.call_method1(py, "step", (event,))?;
            state.0 = next.extract(py)?;
            Ok(())
        })
    }
}

#[pyclass(from_py_object)]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct GenericResult(u64);

impl OracleEvent for GenericResult {
    const ACCEPTED: Option<&Self> = Some(&Self(u64::MAX));
    const DEAD: &Self = &Self(0);
}

#[pymethods]
impl GenericResult {
    #[new]
    #[pyo3(signature = (r))]
    #[must_use]
    pub fn new(r: u64) -> Self {
        Self(r)
    }

    #[must_use]
    pub fn is_dead(&self) -> bool {
        self == Self::DEAD
    }

    #[must_use]
    pub fn is_accepted(&self) -> bool {
        Self::ACCEPTED.is_some_and(|acc| acc == self)
    }

    #[must_use]
    pub fn raw_score(&self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Default)]
#[pyclass(from_py_object)]
pub struct GenericResultInterpretor;

#[pymethods]
impl GenericResultInterpretor {
    #[new]
    #[must_use]
    pub fn new() -> Self {
        Self
    }
}

impl SelectionPolicy for GenericResultInterpretor {
    type OracleEvent = GenericResult;

    fn compare(a: &Self::OracleEvent, b: &Self::OracleEvent) -> std::cmp::Ordering {
        a.cmp(b)
    }
}

#[pymodule]
fn lib_ramis(py: Python<'_>, m: &Bound<'_, PyModule>) -> PyResult<()> {
    error::register(m)?;
    m.add_class::<PyState>()?;
    m.add_class::<CancelToken>()?;
    m.add_class::<GenericResult>()?;
    m.add_class::<GenericResultInterpretor>()?;

    let traced = PyModule::new(py, "traced")?;
    traced.add_class::<Trace>()?;
    traced.add_class::<TracedBFS>()?;
    traced.add_class::<TracedStep>()?;

    m.add_submodule(&traced)?;

    let binary = PyModule::new(py, "binary")?;

    binary.add_class::<BinaryBFS>()?;
    binary.add_class::<BinaryEvent>()?;
    binary.add_class::<BinaryBFSStep>()?;

    m.add_submodule(&binary)?;

    let nary = &PyModule::new(py, "nary")?;

    nary.add_function(wrap_pyfunction!(create_nary_scheduler, nary)?)?;

    m.add_submodule(nary)?;

    Ok(())
}
