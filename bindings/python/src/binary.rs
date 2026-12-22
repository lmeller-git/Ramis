use pyo3::prelude::*;
use ramis::schedule::BFS;
use ramis_core::{ScheduledStep, SearchDomain, generate_static_event};
use ramis_schedule::StepScheduler;

use crate::{
    CancelToken,
    GenericResult,
    GenericResultInterpretor,
    PyAlgorithm,
    PyCancelToken,
    PyState,
    PyStateWrapper,
    generate_bfs_bindings,
};

generate_static_event!(
    #[pyclass(from_py_object)]
    #[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
    pub enum BinaryEvent {
        No,
        Yes,
    }
);

pub(crate) struct BinaryTreeSearch;

impl SearchDomain for BinaryTreeSearch {
    type Algorithm = PyAlgorithm;
    type Event = BinaryEvent;
    type Policy = GenericResultInterpretor;
    type State = PyStateWrapper;
}

generate_bfs_bindings!(
    BinaryBFS,
    BinaryBFSStep,
    BinaryTreeSearch,
    PyStateWrapper,
    generic
);

#[pymethods]
impl BinaryBFSStep {
    pub(crate) fn state(&self) -> PyResult<&Py<PyState>> {
        let step = self.0.as_ref().ok_or_else(crate::error::step_consumed)?;
        Ok(&step.state().0)
    }
}

#[pymethods]
impl BinaryBFS {
    #[new]
    #[pyo3(signature = (state))]
    pub(crate) fn new(state: Py<PyState>) -> Self {
        Self {
            raw: BFS::new(PyStateWrapper(state)),
        }
    }

    pub(crate) fn root_state(&self, py: Python<'_>) -> Py<PyState> {
        py.detach(|| self.raw.root_state().0)
    }
}
