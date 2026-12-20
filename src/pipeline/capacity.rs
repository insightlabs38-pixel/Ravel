//! A provider-neutral admission check for independent DAG workers. This
//! reserves declared units, not host memory, CPU seconds, or isolation.
use super::Task;

pub(crate) struct DispatchCapacity {
    workers: u8,
    active: u8,
    units_left: Option<u16>,
}

impl DispatchCapacity {
    pub(crate) fn new(workers: u8, units: Option<u16>) -> Self {
        Self {
            workers,
            active: 0,
            units_left: units,
        }
    }

    pub(crate) fn fits(&self, task: &Task) -> bool {
        self.active < self.workers
            && self
                .units_left
                .is_none_or(|n| n >= task.resource_weight.unwrap_or(1))
    }

    pub(crate) fn started(&mut self, task: &Task) {
        self.active += 1;
        if let Some(left) = &mut self.units_left {
            *left -= task.resource_weight.unwrap_or(1);
        }
    }

    pub(crate) fn finished(&mut self, task: &Task) {
        self.active -= 1;
        if let Some(left) = &mut self.units_left {
            *left += task.resource_weight.unwrap_or(1);
        }
    }

    pub(crate) fn idle(&self) -> bool {
        self.active == 0
    }
}
