use std::fmt::Write;

use super::*;
use crate::resolve::{self, tests::with_config};

/// Plugins that can work at the same time without depending on each other.
const PLUGINS: &str = r#"
[plugins.backup.runtimes]
python = { path = "/bin/python3" }
[plugins.file]
[plugins.python]
[plugins.web.runtimes]
node = { path = "/bin/node" }
python = { path = "/bin/python3" }
"#;

/// Returns a config with a resource for each name, type, and dependencies.
fn config(resources: &[(&str, &str, &[&str])]) -> String {
    let mut data = PLUGINS.to_owned();
    for (name, ty, depends_on) in resources {
        let _ = writeln!(
            data,
            "[resources.{name}]\ntype = '{ty}'\ndepends-on = {depends_on:?}"
        );
    }
    data
}

/// Runs the resources in `plan`. When nothing more can be started, `pick` gets
/// the number of running tasks and returns the index of the one to complete,
/// oldest first.
///
/// Returns the events in order, `+name` when a resource is started and `-name`
/// when it is completed. Checks that the rules that apply to every run hold.
fn simulate(plan: &ExecutionPlan, jobs: usize, mut pick: impl FnMut(usize) -> usize) -> String {
    let mut scheduler = Scheduler::new(plan, jobs);
    let mut running: Vec<Task> = Vec::new();
    let mut completed = BTreeSet::new();
    let mut events = Vec::new();
    loop {
        while let Some(task) = scheduler.start_next() {
            assert!(
                task.resource().dependencies().is_subset(&completed),
                "{} started before its dependencies: {events:?}",
                task.name()
            );
            let plugin = task.resource().plugin().name();
            assert!(
                running
                    .iter()
                    .all(|t| t.resource().plugin().name() != plugin),
                "{} started while its plugin is busy: {events:?}",
                task.name()
            );
            events.push(format!("+{}", task.name()));
            running.push(task);
            assert!(
                jobs == 0 || running.len() <= jobs,
                "too many tasks running: {events:?}"
            );
        }
        if running.is_empty() {
            break;
        }
        assert!(!scheduler.is_finished(), "finished early: {events:?}");
        let task = running.remove(pick(running.len()));
        events.push(format!("-{}", task.name()));
        completed.insert(task.name());
        scheduler.complete(task);
    }

    assert!(scheduler.is_finished(), "stalled: {events:?}");
    let runnable: BTreeSet<_> = plan
        .resources()
        .iter()
        .filter(|(_, r)| matches!(r, Resource::Runnable(_)))
        .map(|(name, _)| *name)
        .collect();
    assert_eq!(completed, runnable);
    events.join(" ")
}

/// Asserts the events when the running tasks are completed in the order they
/// were started.
fn assert_events(data: &str, jobs: usize, expected: &str) {
    with_config(data, |config, plugins| {
        let plan = resolve::resolve(config, plugins, |_| None).unwrap();
        assert_eq!(simulate(&plan, jobs, |_| 0), expected);
    });
}

/// Returns a function that picks pseudorandom indices.
fn random(seed: usize) -> impl FnMut(usize) -> usize {
    let mut state = seed;
    move |count| {
        // A linear congruential generator is random enough here.
        state = (state * 1_103 + 12_345) % 65_536;
        (state / 7) % count
    }
}

#[test]
fn single_job_runs_ready_resources_in_alphabetical_order() {
    let data = config(&[
        ("a", "file.link", &["d"]),
        ("b", "web.site", &[]),
        ("c", "backup.job", &["b"]),
        ("d", "python.install", &[]),
        ("e", "file.link", &[]),
    ]);
    // Completing `b` makes `c` ready, which goes before `d`.
    assert_events(&data, 1, "+b -b +c -c +d -d +a -a +e -e");
}

#[test]
fn plugin_runs_one_resource_at_a_time() {
    let data = config(&[
        ("a", "file.link", &[]),
        ("b", "file.link", &[]),
        ("c", "web.site", &[]),
    ]);
    // `b` is ready before `c`, but its plugin is busy.
    assert_events(&data, 0, "+a +c -a +b -c -b");
}

#[test]
fn jobs_limits_the_number_of_running_resources() {
    let data = config(&[
        ("a", "file.link", &[]),
        ("b", "web.site", &[]),
        ("c", "backup.job", &[]),
        ("d", "python.install", &[]),
    ]);
    assert_events(&data, 2, "+a +b -a +c -b +d -c -d");
    assert_events(&data, 0, "+a +b +c +d -a -b -c -d");
}

#[test]
fn resource_waits_for_all_of_its_dependencies() {
    let data = config(&[
        ("a", "file.link", &["b", "c", "d"]),
        ("b", "web.site", &[]),
        ("c", "backup.job", &[]),
        ("d", "python.install", &[]),
    ]);
    assert_events(&data, 0, "+b +c +d -b -c -d +a -a");
}

#[test]
fn provider_runs_before_the_resources_that_need_its_runtime() {
    let data = r#"
[plugins.backup]
[plugins.python]

[resources.job]
type = "backup.job"

[resources.py]
type = "python.install"
"#;
    assert_events(data, 0, "+py -py +job -job");
}

#[test]
fn skipped_resources_are_not_scheduled() {
    let data = config(&[
        ("a", "file.link", &["off"]),
        ("b", "file.link", &[]),
        ("off", "file.link", &[]),
    ]) + "enable = false";
    assert_events(&data, 0, "+b -b");
    assert_events(PLUGINS, 0, "");
}

#[test]
fn rules_hold_for_any_completion_order() {
    let data = config(&[
        ("a", "file.link", &["h", "k"]),
        ("b", "web.site", &[]),
        ("c", "backup.job", &["b"]),
        ("d", "python.install", &["b", "e"]),
        ("e", "file.link", &[]),
        ("f", "web.site", &["c", "d"]),
        ("g", "backup.job", &[]),
        ("h", "python.install", &["g"]),
        ("i", "file.link", &["b"]),
        ("j", "web.site", &["i", "g"]),
        ("k", "backup.job", &["e", "h"]),
        ("l", "python.install", &[]),
    ]);
    with_config(&data, |config, plugins| {
        let plan = resolve::resolve(config, plugins, |_| None).unwrap();
        let in_order = simulate(&plan, 1, |_| 0);
        for seed in 0..200 {
            for jobs in [0, 2, 3] {
                assert_eq!(
                    simulate(&plan, jobs, random(seed)),
                    simulate(&plan, jobs, random(seed)),
                    "jobs = {jobs}, seed = {seed}"
                );
            }
            assert_eq!(simulate(&plan, 1, random(seed)), in_order);
        }
    });
}
