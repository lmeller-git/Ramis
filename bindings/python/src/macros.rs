#[macro_export]
macro_rules! generate_bfs_bindings {
    ($bfs_name:ident, $step_name:ident, $domain:ty, $state:ty) => {
        // ScheduledStep wrapper
        #[allow(clippy::type_complexity)]
        #[pyclass(from_py_object)]
        #[derive(Clone, Debug)]
        pub(crate) struct $step_name(
            pub(crate)  Option<
                ScheduledStep<
                    $state,
                    <$bfs_name as StepScheduler<$state, PyCancelToken, $crate::PyError>>::ItemMeta,
                >,
            >,
        );

        // Scheduler
        #[pyclass]
        pub(crate) struct $bfs_name {
            pub(crate) raw: BFS<$domain, PyCancelToken>,
        }

        // PyO3 bindings for StepScheduler methods
        #[pymethods]
        impl $bfs_name {
            #[pyo3(signature = (cancel_token))]
            pub(crate) fn next(
                &self,
                cancel_token: Py<CancelToken>,
            ) -> PyResult<Option<$step_name>> {
                Ok(
                    <Self as StepScheduler<$state, PyCancelToken, $crate::PyError>>::next(
                        self,
                        PyCancelToken(cancel_token.into()),
                    )
                    .ok()
                    .map(|step| $step_name(Some(step))),
                )
            }

            #[pyo3(signature = (step, result))]
            pub(crate) fn put_result(
                &self,
                mut step: PyRefMut<'_, $step_name>,
                result: GenericResult,
            ) {
                <Self as StepScheduler<$state, PyCancelToken, $crate::PyError>>::put_result(
                    self,
                    step.0.take().unwrap(),
                    result,
                );
            }

            pub(crate) fn notify_done(&self) {
                <Self as StepScheduler<$state, PyCancelToken, $crate::PyError>>::notify_done(self);
            }

            #[pyo3(signature = (item))]
            pub(crate) fn is_cancelled(&self, item: PyRef<'_, $step_name>) -> bool {
                item.0.as_ref().is_some_and(|item| {
                    <Self as StepScheduler<$state, PyCancelToken, $crate::PyError>>::is_cancelled(
                        self, item,
                    )
                })
            }
        }

        // StepScheduler impl
        impl StepScheduler<$state, PyCancelToken, $crate::PyError> for $bfs_name {
            type ItemMeta = <BFS<$domain, PyCancelToken> as StepScheduler<
                $state,
                PyCancelToken,
                $crate::PyError,
            >>::ItemMeta;
            type StateInterpretation = GenericResult;

            fn next(
                &self,
                token: PyCancelToken,
            ) -> Result<
                ScheduledStep<$state, Self::ItemMeta>,
                ramis_schedule::StepError<PyCancelToken, $crate::PyError>,
            > {
                self.raw.next(token)
            }

            fn put_result(
                &self,
                state: ScheduledStep<$state, Self::ItemMeta>,
                event: Self::StateInterpretation,
            ) {
                self.raw.put_result(state, event);
            }

            fn notify_done(&self) {
                self.raw.notify_done();
            }

            fn is_cancelled(&self, item: &ScheduledStep<$state, Self::ItemMeta>) -> bool {
                self.raw.is_cancelled(item)
            }
        }
    };
}
