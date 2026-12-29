//! The bar above in every width that the window can have.
#![allow(clippy::unwrap_used)]
mod bench;
use bench::{Bench, demo, folder};
use eframe::egui;
use egui::{Rect, vec2};
use egui_kittest::kittest::Queryable as _;
use gui::glance::clock;

/// Everything in the bar, with what it is.
fn in_the_bar(bench: &Bench) -> Vec<(String, Rect)> {
    let (app, harness) = (bench.app(), &bench.harness);
    let name = format!("{}: other boards, switch off", app.shown().unwrap());
    let run = if app.now.running { "Pause" } else { "Run" };
    let labels = ["Menu", &name, run, "Find anything", "USB in", "Put the window away", "Fill the screen"];
    let mut found: Vec<(String, Rect)> = labels
        .iter()
        .map(|label| {
            (
                (*label).to_owned(),
                harness.get_all_by_label(label).map(|node| node.rect()).min_by(|a, b| a.top().total_cmp(&b.top())).unwrap(),
            )
        })
        .collect();
    for running in [true, false] {
        let text = clock(app.now.ns, running);
        found.extend(harness.query_all_by_label(&text).map(|node| (text.clone(), node.rect())).filter(|(_, at)| at.top() < 40.0));
    }
    found.dedup();
    found
}

#[test]
fn nothing_in_the_bar_covers_anything_else() {
    let mut bench = Bench::new();
    let more = folder();
    let long = more.join("a board with a name that somebody has thought about.net");
    std::fs::rename(demo(&more), &long).unwrap();
    for has_long_name in [false, true] {
        if has_long_name {
            let first = bench.app().shown();
            bench.app_mut().look(&long.to_string_lossy());
            bench.wait("the long name", |app| app.shown().is_some() && app.shown() != first && !app.start.is_loading());
        }
        for runs in [true, false] {
            if bench.app().now.running != runs {
                bench.click_on(if runs { "Run" } else { "Pause" });
                bench.wait("it to run or stand still", |app| app.now.running == runs);
            }
            // from the least width of the window, see `main`
            for width in (560..1300).step_by(20) {
                bench.harness.set_size(vec2(width as f32, 500.0));
                bench.pass(1);
                let all = in_the_bar(&bench);
                for (at, (what, place)) in all.iter().enumerate() {
                    assert!(place.left() >= 0.0 && place.right() <= width as f32, "{what} at {place:?} in {width}");
                    for (other, its) in &all[at + 1..] {
                        let shared = place.shrink(0.5).intersect(its.shrink(0.5));
                        assert!(!shared.is_positive(), "{width} wide, running {runs}: {what} {place:?} and {other} {its:?}");
                    }
                }
                let time = clock(bench.app().now.ns, runs);
                assert!(runs || width < 800 || all.iter().any(|(what, _)| *what == time), "{width}: there is room for the time");
            }
        }
    }
    let _ = std::fs::remove_dir_all(more);
}
