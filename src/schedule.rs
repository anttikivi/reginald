//! Decides when each resource in an [`ExecutionPlan`] can run.

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};

use crate::resolve::{ExecutionPlan, Resource, Runnable};

/// Hands out the runnable resources of a plan in dependency order.
///
/// The scheduler does not run anything itself. The caller starts tasks until
/// [`start_next`](Self::start_next) returns `None`, waits for one of them to
/// finish, passes it to [`complete`](Self::complete), and repeats that until no
/// task is running.
///
/// The order depends only on the plan, the limit, and the order in which the
/// tasks are completed. With a limit of one, it is always the same.
#[derive(Debug)]
pub struct Scheduler<'a> {
    /// The plugins that are working on a task. A plugin handles one request at
    /// a time.
    busy: BTreeSet<&'a str>,
    /// Maximum number of busy plugins, or zero for no limit.
    jobs: usize,
    /// The resources that can be started when their plugin is free, by plugin.
    ready: BTreeMap<&'a str, BTreeMap<&'a str, &'a Runnable<'a>>>,
    /// The resources with dependencies that have not been completed.
    waiting: BTreeMap<&'a str, Waiting<'a>>,
}

impl<'a> Scheduler<'a> {
    /// Creates a scheduler for the runnable resources in `plan`. `jobs` is the
    /// maximum number of tasks running at the same time, or zero for no limit.
    #[must_use]
    pub fn new(plan: &'a ExecutionPlan<'a>, jobs: usize) -> Self {
        let mut scheduler = Self {
            busy: BTreeSet::new(),
            jobs,
            ready: BTreeMap::new(),
            waiting: BTreeMap::new(),
        };
        for (name, resource) in plan.resources() {
            let Resource::Runnable(resource) = resource else {
                continue;
            };
            // A plan has only runnable resources as dependencies, so all of them
            // will be completed.
            let dependencies = resource.dependencies().len();
            if dependencies == 0 {
                scheduler.add_ready(name, resource);
            } else {
                let waiting = Waiting {
                    dependencies,
                    resource,
                };
                scheduler.waiting.insert(name, waiting);
            }
        }
        scheduler
    }

    /// Starts the alphabetically first resource that is ready and whose plugin is
    /// free.
    ///
    /// Returns `None` if nothing can be started before a running task is
    /// completed. If no task is running either, every resource has been
    /// completed.
    pub fn start_next(&mut self) -> Option<Task<'a>> {
        if self.jobs != 0 && self.busy.len() >= self.jobs {
            return None;
        }

        let (name, plugin) = self
            .ready
            .iter()
            .filter(|(plugin, _)| !self.busy.contains(*plugin))
            .filter_map(|(plugin, resources)| Some((*resources.keys().next()?, *plugin)))
            .min()?;
        let resource = self.ready.get_mut(plugin)?.remove(name)?;
        self.busy.insert(plugin);
        Some(Task { name, resource })
    }

    /// Frees the plugin of `task` and makes the resources that waited only for
    /// `task` ready.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "a task must not be usable after it is completed"
    )]
    pub fn complete(&mut self, task: Task<'a>) {
        let resource = task.resource;
        self.busy.remove(resource.plugin().name());
        for &dependent in resource.dependents() {
            let Some(waiting) = self.waiting.get_mut(dependent) else {
                continue;
            };
            waiting.dependencies -= 1;
            if waiting.dependencies == 0 {
                let dependent_resource = waiting.resource;
                self.waiting.remove(dependent);
                self.add_ready(dependent, dependent_resource);
            }
        }
    }

    /// Whether every resource has been completed.
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.busy.is_empty()
            && self.waiting.is_empty()
            && self.ready.values().all(BTreeMap::is_empty)
    }

    fn add_ready(&mut self, name: &'a str, resource: &'a Runnable<'a>) {
        self.ready
            .entry(resource.plugin().name())
            .or_default()
            .insert(name, resource);
    }
}

/// A resource that has been started.
///
/// It cannot be copied or created outside of the scheduler, so a resource can
/// be completed only once and only after it has been started.
#[derive(Debug)]
#[must_use = "the scheduler waits until the task is completed"]
pub struct Task<'a> {
    name: &'a str,
    resource: &'a Runnable<'a>,
}

impl<'a> Task<'a> {
    #[must_use]
    pub fn name(&self) -> &'a str {
        self.name
    }

    #[must_use]
    pub fn resource(&self) -> &'a Runnable<'a> {
        self.resource
    }
}

#[derive(Debug)]
struct Waiting<'a> {
    /// The number of dependencies that have not been completed.
    dependencies: usize,
    resource: &'a Runnable<'a>,
}
