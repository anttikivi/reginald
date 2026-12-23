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
/// oldest first. `outcome` returns the outcome of the named resource.
///
/// Returns the events in order: `+a` when a resource is started, `-a` when it
/// is satisfied, `~a` when it is pending, `?a` when it is unknown, `!a` when it
/// has failed, and `/a(b)` when it is skipped because of `b`. Checks that the
/// rules that apply to every run hold.
fn simulate(
    plan: &ExecutionPlan,
    jobs: usize,
    mut pick: impl FnMut(usize) -> usize,
    outcome: impl Fn(&str) -> Outcome,
) -> String {
    let mut scheduler = Scheduler::new(plan, jobs);
    let mut running: Vec<Task> = Vec::new();
    let mut succeeded = BTreeSet::new();
    let mut statuses = BTreeMap::new();
    let mut events = Vec::new();
    loop {
        while let Some(task) = scheduler.start_next() {
            assert!(
                task.resource().dependencies().is_subset(&succeeded),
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
        let result = outcome(task.name());
        for (name, status) in scheduler.complete(task, result) {
            events.push(event(name, status));
            assert_eq!(
                statuses.insert(name, status),
                None,
                "{name} finished twice: {events:?}"
            );
            if !matches!(status, Status::Failed | Status::Skipped { .. }) {
                succeeded.insert(name);
            }
        }
    }

    assert!(scheduler.is_finished(), "stalled: {events:?}");
    let runnable: Vec<_> = plan
        .resources()
        .iter()
        .filter(|(_, r)| matches!(r, Resource::Runnable(_)))
        .map(|(name, _)| *name)
        .collect();
    assert_eq!(statuses.into_keys().collect::<Vec<_>>(), runnable);
    events.join(" ")
}

fn event(name: &str, status: Status) -> String {
    match status {
        Status::Failed => format!("!{name}"),
        Status::Pending => format!("~{name}"),
        Status::Satisfied => format!("-{name}"),
        Status::Skipped { failed } => format!("/{name}({failed})"),
        Status::Unknown => format!("?{name}"),
    }
}

/// Asserts the events when every resource is satisfied and the running tasks
/// are completed in the order they were started.
fn assert_events(data: &str, jobs: usize, expected: &str) {
    assert_outcomes(data, jobs, &[], expected);
}

/// Like [`assert_events`], but the resources in `outcomes` have another
/// outcome.
fn assert_outcomes(data: &str, jobs: usize, outcomes: &[(&str, Outcome)], expected: &str) {
    with_config(data, |config, plugins| {
        let plan = resolve::resolve(config, plugins, |_| None).unwrap();
        let outcome = |name: &str| {
            outcomes
                .iter()
                .find(|(n, _)| *n == name)
                .map_or(Outcome::Satisfied, |(_, outcome)| *outcome)
        };
        assert_eq!(simulate(&plan, jobs, |_| 0, outcome), expected);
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
        let satisfied = |_: &str| Outcome::Satisfied;
        let in_order = simulate(&plan, 1, |_| 0, satisfied);
        for seed in 0..200 {
            // The outcome depends only on the seed and the name.
            let outcome = |name: &str| {
                let sum = name.bytes().fold(seed, |sum, b| sum + usize::from(b));
                [
                    Outcome::Satisfied,
                    Outcome::Pending,
                    Outcome::Failed,
                    Outcome::Satisfied,
                    Outcome::Unknown,
                    Outcome::Invalid,
                    Outcome::Pending,
                ][random(sum * 31)(7)]
            };
            for jobs in [0, 1, 2, 3] {
                assert_eq!(
                    simulate(&plan, jobs, random(seed), outcome),
                    simulate(&plan, jobs, random(seed), outcome),
                    "jobs = {jobs}, seed = {seed}"
                );
            }
            assert_eq!(simulate(&plan, 1, random(seed), satisfied), in_order);
        }
    });
}

#[test]
fn failure_skips_direct_and_transitive_dependents() {
    let data = config(&[
        ("a", "file.link", &[]),
        ("b", "file.link", &["a"]),
        ("c", "web.site", &["b", "e"]),
        ("d", "python.install", &["c"]),
        ("e", "backup.job", &[]),
        ("f", "backup.job", &["e"]),
    ]);
    // `e` and `f` do not depend on `a`, so they still run. `c` is not released
    // or skipped again when `e` is completed.
    for outcome in [Outcome::Failed, Outcome::Invalid] {
        assert_outcomes(
            &data,
            0,
            &[("a", outcome)],
            "+a +e !a /b(a) /c(a) /d(a) -e +f -f",
        );
    }
}

#[test]
fn dependents_are_skipped_once_if_many_dependencies_fail() {
    let data = config(&[
        ("a", "file.link", &[]),
        ("b", "web.site", &[]),
        ("c", "backup.job", &["a", "b"]),
    ]);
    let outcomes = [("a", Outcome::Failed), ("b", Outcome::Failed)];
    assert_outcomes(&data, 0, &outcomes, "+a +b !a /c(a) !b");
}

#[test]
fn failed_provider_skips_the_resources_that_need_its_runtime() {
    let data = r#"
[plugins.backup]
[plugins.python]

[resources.job]
type = "backup.job"

[resources.py]
type = "python.install"
"#;
    assert_outcomes(data, 0, &[("py", Outcome::Failed)], "+py !py /job(py)");
}

#[test]
fn failure_is_unknown_if_a_dependency_is_not_applied() {
    // `b` is satisfied, but `c` still depends on the changes in `a`.
    let data = config(&[
        ("a", "file.link", &[]),
        ("b", "file.link", &["a"]),
        ("c", "file.link", &["b"]),
        ("d", "file.link", &["c"]),
    ]);
    for (outcome, symbol) in [(Outcome::Pending, '~'), (Outcome::Unknown, '?')] {
        assert_outcomes(
            &data,
            1,
            &[("a", outcome), ("c", Outcome::Failed)],
            &format!("+a {symbol}a +b -b +c ?c +d -d"),
        );
    }
    assert_outcomes(
        &data,
        1,
        &[("c", Outcome::Failed)],
        "+a -a +b -b +c !c /d(c)",
    );
}

#[test]
fn failure_is_not_unknown_because_of_unrelated_resources() {
    let data = config(&[
        ("a", "file.link", &[]),
        ("b", "file.link", &[]),
        ("c", "file.link", &["b"]),
    ]);
    let outcomes = [("a", Outcome::Pending), ("c", Outcome::Failed)];
    assert_outcomes(&data, 1, &outcomes, "+a ~a +b -b +c !c");
}

#[test]
fn invalid_resource_fails_even_if_a_dependency_is_not_applied() {
    let data = config(&[
        ("a", "file.link", &[]),
        ("b", "file.link", &["a"]),
        ("c", "file.link", &["b"]),
    ]);
    let outcomes = [("a", Outcome::Pending), ("b", Outcome::Invalid)];
    assert_outcomes(&data, 1, &outcomes, "+a ~a +b !b /c(b)");
}

#[test]
fn one_unapplied_dependency_is_enough() {
    let data = config(&[
        ("a", "file.link", &[]),
        ("b", "web.site", &[]),
        ("c", "backup.job", &["a", "b"]),
    ]);
    let outcomes = [("a", Outcome::Pending), ("c", Outcome::Failed)];
    assert_outcomes(&data, 0, &outcomes, "+a +b ~a -b +c ?c");
}
