use std::{
    collections::{BTreeMap, VecDeque},
    fmt::{self, Display, Formatter},
};

use super::{
    Runtime, SkipReason,
    error::{Error, Result},
};
use crate::config;

/// A resource that another resource depends on.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Dependency<'a> {
    pub(super) name: &'a str,
    /// The capability that the resource provides for the plugin of the
    /// dependent, or `None` if the dependency is from `depends-on`.
    runtime: Option<&'a str>,
}

impl<'a> Dependency<'a> {
    /// Why the dependent is skipped if this resource is.
    fn skip_reason(self) -> SkipReason<'a> {
        match self.runtime {
            None => SkipReason::Dependency(self.name),
            Some(capability) => SkipReason::Runtime {
                capability,
                resource: self.name,
            },
        }
    }
}

impl Display for Dependency<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self.runtime {
            None => write!(f, "depends on {:?}", self.name),
            Some(capability) => write!(f, "needs runtime {capability:?} from {:?}", self.name),
        }
    }
}

/// The dependencies of every enabled resource, including the ones that are
/// skipped.
#[derive(Debug, Default)]
pub(super) struct Graph<'a>(BTreeMap<&'a str, Vec<Dependency<'a>>>);

impl<'a> Graph<'a> {
    /// Adds a resource with the dependencies in its `depends-on` followed by the
    /// ones that provide `runtimes` for its plugin.
    pub(super) fn insert(
        &mut self,
        name: &'a str,
        resource: &'a config::Resource,
        runtimes: &BTreeMap<&'a str, Runtime<'a>>,
    ) {
        let explicit = resource.depends_on().iter().map(|dependency| Dependency {
            name: dependency,
            runtime: None,
        });
        let implicit = runtimes
            .iter()
            .filter_map(|(&capability, runtime)| match runtime {
                Runtime::Path(_) => None,
                Runtime::Resource(provider) => Some(Dependency {
                    name: provider,
                    runtime: Some(capability),
                }),
            });
        self.0.insert(name, explicit.chain(implicit).collect());
    }

    pub(super) fn dependencies(&self, name: &str) -> &[Dependency<'a>] {
        self.0.get(name).map(Vec::as_slice).unwrap_or_default()
    }

    /// Returns an error that describes one of the dependency cycles if there
    /// are any.
    pub(super) fn check_cycles(&self) -> Result<()> {
        match self.find_cycle() {
            None => Ok(()),
            Some(cycle) => Err(Error::Cycle {
                steps: cycle
                    .into_iter()
                    .map(|(name, dependency)| format!("{name:?} {dependency}"))
                    .collect(),
            }),
        }
    }

    /// Adds every resource that directly or transitively depends on one in
    /// `skips`.
    ///
    /// The search is breadth-first, so each added reason points one step closer
    /// to the nearest resource that was in `skips` to begin with.
    pub(super) fn propagate_skips(&self, skips: &mut BTreeMap<&'a str, SkipReason<'a>>) {
        let dependents = self.dependents();
        let mut queue: VecDeque<&str> = skips.keys().copied().collect();
        while let Some(name) = queue.pop_front() {
            for &(dependent, dependency) in dependents.get(name).into_iter().flatten() {
                let is_new = !skips.contains_key(dependent);
                skips
                    .entry(dependent)
                    .or_insert_with(|| dependency.skip_reason());
                queue.extend(is_new.then_some(dependent));
            }
        }
    }

    /// Finds a dependency cycle. Each item in the result is a resource and the
    /// dependency that leads to the next item, or from the last item back to
    /// the first.
    fn find_cycle(&self) -> Option<Vec<(&'a str, Dependency<'a>)>> {
        // Remove resources whose dependencies have all been removed until none
        // are left or every one of them waits for another. Disabled resources
        // are not in the graph, so nothing waits for them.
        let dependents = self.dependents();
        let mut waiting: BTreeMap<&str, usize> = BTreeMap::new();
        for (&name, dependencies) in &self.0 {
            let count = dependencies
                .iter()
                .filter(|d| self.0.contains_key(d.name))
                .count();
            waiting.insert(name, count);
        }
        let mut removable: Vec<&str> = waiting
            .iter()
            .filter(|(_, count)| **count == 0)
            .map(|(name, _)| *name)
            .collect();
        while let Some(name) = removable.pop() {
            waiting.remove(name);
            for (dependent, _) in dependents.get(name).into_iter().flatten() {
                let count = waiting.entry(dependent).or_default();
                *count = count.saturating_sub(1);
                removable.extend((*count == 0).then_some(*dependent));
            }
        }

        // Every resource left depends on another one that is left, so following
        // the dependencies leads to a cycle.
        let mut name = *waiting.keys().next()?;
        let mut steps = Vec::new();
        let mut visited = BTreeMap::new();
        while !visited.contains_key(name) {
            let dependency = *self
                .dependencies(name)
                .iter()
                .find(|d| waiting.contains_key(d.name))?;
            visited.insert(name, steps.len());
            steps.push((name, dependency));
            name = dependency.name;
        }
        // The resources before the first one in the cycle only lead to it.
        Some(steps.split_off(*visited.get(name)?))
    }

    /// Maps each resource to the ones that depend on it and how they do.
    pub(super) fn dependents(&self) -> BTreeMap<&'a str, Vec<(&'a str, Dependency<'a>)>> {
        let mut dependents: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for (&name, dependencies) in &self.0 {
            for &dependency in dependencies {
                dependents
                    .entry(dependency.name)
                    .or_default()
                    .push((name, dependency));
            }
        }
        dependents
    }
}
