//! Decides when each resource in an [`ExecutionPlan`] can run.

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};

use crate::resolve::{ExecutionPlan, Resource, Runnable};

/// Hands out the runnable resources of a plan in dependency order.
///
/// The scheduler does not run anything itself. The caller starts tasks until
/// [`start_next`](Self::start_next) returns `None`, waits for one of them to
/// finish, passes it to [`complete`](Self::complete) with its outcome, and
/// repeats that until no task is running. A failure does not stop resources
/// that do not depend on the failed one.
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
    ready: BTreeMap<&'a str, BTreeMap<&'a str, Task<'a>>>,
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
            let task = Task {
                name,
                resource,
                unapplied: false,
            };
            // A plan has only runnable resources as dependencies, so all of
            // them will be completed or skipped.
            let dependencies = resource.dependencies().len();
            if dependencies == 0 {
                scheduler.add_ready(task);
            } else {
                let waiting = Waiting { dependencies, task };
                scheduler.waiting.insert(name, waiting);
            }
        }
        scheduler
    }

    /// Starts the alphabetically first resource that is ready and whose plugin
    /// is free.
    ///
    /// Returns `None` if nothing can be started before a running task is
    /// completed. If no task is running either, every resource has been
    /// completed or skipped.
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
        let task = self.ready.get_mut(plugin)?.remove(name)?;
        self.busy.insert(plugin);
        Some(task)
    }

    /// Frees the plugin of `task` and decides what happens to its dependents.
    ///
    /// If the task failed, every resource that directly or transitively depends
    /// on it is skipped. Otherwise the resources that waited only for it become
    /// ready, even if it has changes that are pending or not known.
    ///
    /// [`Outcome::Failed`] becomes [`Status::Unknown`] if a direct or
    /// transitive dependency has changes that are pending or not known, as the
    /// failure may go away when they are applied. This happens only when
    /// planning, as applying a resource never leaves such changes.
    ///
    /// Returns the resources that reached their final status: the one in `task`
    /// first, followed by the ones that are skipped because of it.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "a task must not be usable after it is completed"
    )]
    #[must_use = "this is the only report of the skipped resources"]
    pub fn complete(&mut self, task: Task<'a>, outcome: Outcome) -> Vec<(&'a str, Status<'a>)> {
        self.busy.remove(task.resource.plugin().name());

        let status = match outcome {
            Outcome::Failed if task.unapplied => Status::Unknown,
            Outcome::Failed | Outcome::Invalid => Status::Failed,
            Outcome::Pending => Status::Pending,
            Outcome::Satisfied => Status::Satisfied,
            Outcome::Unknown => Status::Unknown,
        };
        let mut finished = vec![(task.name, status)];
        if status == Status::Failed {
            let skipped = Status::Skipped { failed: task.name };
            let dependents = self.skip_dependents(task.resource);
            finished.extend(dependents.into_iter().map(|name| (name, skipped)));
        } else {
            let unapplied = task.unapplied || status != Status::Satisfied;
            self.release_dependents(task.resource, unapplied);
        }
        finished
    }

    fn release_dependents(&mut self, resource: &Runnable<'a>, unapplied: bool) {
        for &dependent in resource.dependents() {
            // A dependent is not waiting if it has been skipped.
            let Some(mut waiting) = self.waiting.remove(dependent) else {
                continue;
            };
            waiting.dependencies -= 1;
            waiting.task.unapplied |= unapplied;
            if waiting.dependencies == 0 {
                self.add_ready(waiting.task);
            } else {
                self.waiting.insert(dependent, waiting);
            }
        }
    }

    /// Removes the direct and transitive dependents of `resource` and returns
    /// their names in alphabetical order.
    fn skip_dependents(&mut self, resource: &Runnable<'a>) -> BTreeSet<&'a str> {
        let mut skipped = BTreeSet::new();
        let mut dependents: Vec<&str> = resource.dependents().iter().copied().collect();
        while let Some(name) = dependents.pop() {
            // Every dependent is waiting unless it has been skipped already.
            if let Some(waiting) = self.waiting.remove(name) {
                skipped.insert(name);
                dependents.extend(waiting.task.resource.dependents());
            }
        }
        skipped
    }

    /// Whether every resource has been completed or skipped.
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.busy.is_empty()
            && self.waiting.is_empty()
            && self.ready.values().all(BTreeMap::is_empty)
    }

    fn add_ready(&mut self, task: Task<'a>) {
        self.ready
            .entry(task.resource.plugin().name())
            .or_default()
            .insert(task.name, task);
    }
}

/// How running a task ended.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Outcome {
    /// The task failed. If a dependency has unapplied changes, they can be the
    /// cause.
    Failed,
    /// The task failed because the resource is not valid. Applying its
    /// dependencies would not help.
    Invalid,
    /// The resource has changes that were planned but not applied.
    Pending,
    /// The resource is in the desired state. It was either already in it or was
    /// changed successfully.
    Satisfied,
    /// The changes are not known before the dependencies of the resource are
    /// applied, for example because a runtime of the plugin is not installed.
    Unknown,
}

/// The final status of a resource.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Status<'a> {
    Failed,
    /// The resource has changes that were planned but not applied.
    Pending,
    /// The resource is in the desired state.
    Satisfied,
    /// The resource was not run because it depends on the resource `failed`,
    /// directly or through other resources.
    Skipped {
        failed: &'a str,
    },
    /// The changes are not known before the dependencies of the resource are
    /// applied.
    Unknown,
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
    /// Whether a direct or transitive dependency has changes that have not been
    /// applied or are not known.
    unapplied: bool,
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
    task: Task<'a>,
}
