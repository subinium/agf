//! Large-list measurements for the TUI hot paths.
//!
//! `measure_large_session_lists` is ignored by default and prints frame time,
//! keystroke time, allocations and heap use. Run it in an optimized build:
//! `cargo test --release --bin agf perf_tests -- --ignored --nocapture`.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::time::Instant;

use super::*;
use slt::{EventBuilder, KeyCode, KeyModifiers, TestBackend};

/// Counts this thread's heap traffic so a test can measure one frame without
/// seeing allocations made by tests running in parallel.
struct CountingAllocator;

thread_local! {
    static ALLOCATIONS: Cell<u64> = const { Cell::new(0) };
    static LIVE_BYTES: Cell<i64> = const { Cell::new(0) };
    static PEAK_BYTES: Cell<i64> = const { Cell::new(0) };
}

fn record(allocations: u64, bytes: i64) {
    let _ = ALLOCATIONS.try_with(|count| count.set(count.get() + allocations));
    let _ = LIVE_BYTES.try_with(|live| {
        let now = live.get() + bytes;
        live.set(now);
        let _ = PEAK_BYTES.try_with(|peak| peak.set(peak.get().max(now)));
    });
}

// SAFETY: every method forwards to `System` with the caller's arguments; the
// bookkeeping only touches const-initialized thread-locals, which never
// allocate.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record(1, layout.size() as i64);
        // SAFETY: forwarded unchanged.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        record(1, layout.size() as i64);
        // SAFETY: forwarded unchanged.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        record(0, -(layout.size() as i64));
        // SAFETY: forwarded unchanged.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        record(1, new_size as i64 - layout.size() as i64);
        // SAFETY: forwarded unchanged.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

#[derive(Debug, Clone, Copy)]
struct HeapStats {
    allocations: u64,
    live: i64,
    peak: i64,
}

fn heap() -> HeapStats {
    HeapStats {
        allocations: ALLOCATIONS.with(Cell::get),
        live: LIVE_BYTES.with(Cell::get),
        peak: PEAK_BYTES.with(Cell::get),
    }
}

fn reset_peak() {
    let live = LIVE_BYTES.with(Cell::get);
    PEAK_BYTES.with(|peak| peak.set(live));
}

pub(super) fn synthetic_sessions(count: usize) -> Vec<Session> {
    let agents = Agent::all();
    (0..count)
        .map(|i| {
            let project = if i % 7 == 0 {
                format!("\u{d504}\u{b85c}\u{c81d}\u{d2b8}-{:04}", i % 900)
            } else {
                format!("project-{:04}", i % 900)
            };
            Session {
                agent: agents[i % agents.len()],
                session_id: format!(
                    "{:08x}-synthetic-{i}",
                    (i as u64).wrapping_mul(2_654_435_761)
                ),
                project_path: format!("/home/user/work/org-{}/{project}", i % 13),
                project_name: project,
                summaries: (0..5)
                    .map(|k| {
                        format!(
                            "Refactor module {k} to stream results and fix flaky test {i} in CI"
                        )
                    })
                    .collect(),
                timestamp: 1_760_000_000_000 - i as i64 * 60_000,
                git_branch: (i % 3 == 0).then(|| format!("feature/synthetic-{}", i % 50)),
                worktree: None,
                recap: None,
                interactive: true,
            }
        })
        .collect()
}

pub(super) fn synthetic_app(count: usize) -> App {
    App::new(
        synthetic_sessions(count),
        None,
        5,
        false,
        None,
        Vec::new(),
        crate::settings::Settings::default(),
        None,
        HashSet::new(),
    )
}

/// One frame with `events`, focused on the search field like the real run loop.
fn frame(backend: &mut TestBackend, app: &mut App, events: Vec<slt::Event>) {
    let mut result = None;
    let focus_count = usize::from(app.mode == Mode::Browse);
    backend.render_with_events(events, 0, focus_count, |ui| {
        render_frame(ui, app, &mut result);
    });
}

struct Sample {
    micros: f64,
    allocations: f64,
}

fn sample(
    backend: &mut TestBackend,
    app: &mut App,
    inputs: &[Vec<slt::Event>],
    mut setup: impl FnMut(&mut App),
) -> Sample {
    let mut micros = 0.0;
    let mut allocations = 0;
    for input in inputs {
        setup(app);
        let before = heap().allocations;
        let start = Instant::now();
        frame(backend, app, input.clone());
        micros += start.elapsed().as_secs_f64() * 1e6;
        allocations += heap().allocations - before;
    }
    Sample {
        micros: micros / inputs.len() as f64,
        allocations: allocations as f64 / inputs.len() as f64,
    }
}

fn idle(count: usize) -> Vec<Vec<slt::Event>> {
    vec![Vec::new(); count]
}

fn repeated(code: KeyCode, count: usize) -> Vec<Vec<slt::Event>> {
    vec![EventBuilder::new().key_code(code).build(); count]
}

fn typed(text: &str) -> Vec<Vec<slt::Event>> {
    text.chars()
        .map(|ch| EventBuilder::new().key(ch).build())
        .collect()
}

/// Idle frames and keystrokes allocate per drawn row, not per session.
#[test]
fn frame_and_keystroke_allocations_do_not_grow_with_the_session_count() {
    let measure = |count| {
        let mut app = synthetic_app(count);
        let mut backend = TestBackend::new(120, 30);
        frame(&mut backend, &mut app, Vec::new());
        let idle = sample(&mut backend, &mut app, &idle(3), |_| {}).allocations;
        let typing = sample(&mut backend, &mut app, &typed("proj"), |_| {}).allocations;
        let deleting = sample(
            &mut backend,
            &mut app,
            &repeated(KeyCode::Backspace, 4),
            |_| {},
        )
        .allocations;
        (idle, typing, deleting)
    };
    let small = measure(500);
    let large = measure(5_000);
    // Growing result vectors double, so ten times the sessions may add a few
    // reallocations; per-session work would add thousands.
    assert!(large.0 <= small.0 + 20.0, "idle: {small:?} -> {large:?}");
    assert!(large.1 <= small.1 + 60.0, "typing: {small:?} -> {large:?}");
    assert!(
        large.2 <= small.2 + 60.0,
        "deleting: {small:?} -> {large:?}"
    );
}

/// Narrowing from the previous matches and reusing them on Backspace give
/// the same list as searching from scratch.
#[test]
fn incremental_search_matches_a_fresh_search() {
    let mut app = synthetic_app(1_500);
    let mut fresh = synthetic_app(1_500);
    for include_summaries in [false, true] {
        app.include_summaries = include_summaries;
        fresh.include_summaries = include_summaries;
        for query in [
            "p",
            "pr",
            "pro",
            "proj",
            "proj ",
            "proj 1",
            "proj 12",
            "proj 1",
            "proj",
            "pr",
            "pra",
            "p",
            "",
            "\u{d504}",
            "\u{d504}\u{b85c}",
            "\u{d504}",
            "fix",
            "fix\\",
            "fix\\ t",
        ] {
            app.query = query.into();
            app.update_filter();
            fresh.search = SearchState::default();
            fresh.query = query.into();
            fresh.update_filter();
            assert_eq!(app.filtered_indices, fresh.filtered_indices, "{query:?}");
        }
    }
}

#[test]
#[ignore = "benchmark; run in release with --ignored --nocapture"]
fn measure_large_session_lists() {
    for count in [20_000, 100_000] {
        let before = heap();
        let start = Instant::now();
        let mut app = synthetic_app(count);
        let construct = start.elapsed();
        let app_bytes = heap().live - before.live;
        let sessions_bytes = app.sessions.capacity() * std::mem::size_of::<Session>()
            + app
                .sessions
                .iter()
                .map(|session| {
                    session.session_id.capacity()
                        + session.project_name.capacity()
                        + session.project_path.capacity()
                        + session.summaries.capacity() * std::mem::size_of::<String>()
                        + session
                            .summaries
                            .iter()
                            .map(String::capacity)
                            .sum::<usize>()
                        + session.git_branch.as_ref().map_or(0, String::capacity)
                })
                .sum::<usize>();
        println!(
            "== {count} sessions: sessions {:.1} MiB, App total {:.1} MiB, App::new {:.1} ms",
            sessions_bytes as f64 / 1048576.0,
            app_bytes as f64 / 1048576.0,
            construct.as_secs_f64() * 1e3
        );
        for (width, height) in [(80, 24), (200, 60)] {
            let mut backend = TestBackend::new(width, height);
            frame(&mut backend, &mut app, Vec::new());
            let idle_frame = sample(&mut backend, &mut app, &idle(30), |_| {});
            println!(
                "  {width}x{height} idle browse frame: {:.0} us, {:.0} allocations",
                idle_frame.micros, idle_frame.allocations
            );
        }
        let mut backend = TestBackend::new(200, 60);
        frame(&mut backend, &mut app, Vec::new());
        for scope in [false, true] {
            app.include_summaries = scope;
            app.restart_search();
            reset_peak();
            let peak_before = heap().live;
            let typing = sample(&mut backend, &mut app, &typed("proj-04"), |_| {});
            let peak = heap().peak - peak_before;
            let deleting = sample(
                &mut backend,
                &mut app,
                &repeated(KeyCode::Backspace, 7),
                |_| {},
            );
            println!(
                "  scope {}: type 'proj-04' {:.0} us/key, {:.0} allocations/key; \
                 Backspace {:.0} us/key; peak transient heap {:.1} MiB",
                if scope { "all text" } else { "name/path" },
                typing.micros,
                typing.allocations,
                deleting.micros,
                peak as f64 / 1048576.0,
            );
        }
        app.include_summaries = false;
        app.restart_search();
        for ch in "proj".chars() {
            frame(&mut backend, &mut app, EventBuilder::new().key(ch).build());
        }
        let moving = sample(&mut backend, &mut app, &repeated(KeyCode::Down, 30), |_| {});
        let idle_query = sample(&mut backend, &mut app, &idle(30), |_| {});
        println!(
            "  query 'proj' ({} matches): Down {:.0} us, idle {:.0} us, {:.0} allocations",
            app.filtered_indices.len(),
            moving.micros,
            idle_query.micros,
            idle_query.allocations
        );
        frame(
            &mut backend,
            &mut app,
            EventBuilder::new()
                .key_with(KeyCode::Char('u'), KeyModifiers::CONTROL)
                .build(),
        );
        let start = Instant::now();
        frame(
            &mut backend,
            &mut app,
            EventBuilder::new()
                .key_with(KeyCode::Char('g'), KeyModifiers::CONTROL)
                .build(),
        );
        let open_groups = start.elapsed();
        frame(&mut backend, &mut app, Vec::new());
        let grouped = sample(&mut backend, &mut app, &idle(30), |_| {});
        app.group_expanded = app.groups.iter().map(|g| g.project_path.clone()).collect();
        app.grouped_selected = app.grouped_row_count() / 2;
        let expanded = sample(&mut backend, &mut app, &idle(30), |_| {});
        let grouped_down = sample(&mut backend, &mut app, &repeated(KeyCode::Down, 30), |_| {});
        println!(
            "  grouped: open {:.1} ms ({} groups); idle {:.0} us collapsed, {:.0} us \
             all expanded ({:.0} allocations); Down {:.0} us",
            open_groups.as_secs_f64() * 1e3,
            app.groups.len(),
            grouped.micros,
            expanded.micros,
            expanded.allocations,
            grouped_down.micros,
        );
        drop(app);
    }
}
