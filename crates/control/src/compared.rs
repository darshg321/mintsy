//! Is it the layout? The same board is switched on twice more, with ideal wires and with its copper, and lives through what this one
//! has: the same programs and memories, the same presses, plugs and settings at the same times. Both run until the problems that this
//! board has now have shown themselves again. What has not come up in that time is named, and nothing is concluded from it.
use crate::keeper::Memories;
use crate::session::seconds;
use crate::world::{Plan, World};
use board::{Finding, Ns, Severity};
use kicad::{Physics, State};
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// Board time between two looks at what the other board does.
const STEP: Ns = 20_000_000;
/// Both boards run on for so long after the last problem has come, because the other one may have it a little later.
const MARGIN: Ns = 1_000_000_000;
/// For a board without problems.
const QUIET: Ns = 5_000_000_000;
/// A page has no second thread: it stands still meanwhile.
const LONGEST: Ns = if host::IN_BROWSER { 5_000_000_000 } else { 900_000_000_000 };

/// What somebody did to the board, or a program for him.
#[derive(Debug, Clone, PartialEq)]
pub enum Deed {
    Set(String, String, Value),
    Plug(String, bool),
}
/// Who pulls at a slider sets it many times in this time, and only where it is then counts.
const PULL: Ns = 100_000_000;
/// More than any hand does.
const DEEDS: usize = 20_000;

/// Everything that has been done to a board since it was switched on.
#[derive(Debug, Clone, Default)]
pub struct Story {
    /// How it was then.
    pub began: State,
    pub deeds: Vec<(Ns, Deed)>,
}
impl Story {
    pub fn add(&mut self, at: Ns, deed: Deed) {
        if let (Some((last, Deed::Set(part, key, value))), Deed::Set(new_part, new_key, new)) = (self.deeds.last_mut(), &deed)
            && (&*part, &*key) == (new_part, new_key)
            && value.is_f64()
            && at < *last + PULL
        {
            value.clone_from(new);
        } else if self.deeds.len() < DEEDS {
            self.deeds.push((at, deed));
        }
    }
}

/// How far the two boards are. Whoever drops it does not want to know any more.
#[derive(Debug)]
pub struct Running(Arc<Far>);
impl Drop for Running {
    fn drop(&mut self) {
        self.stop();
    }
}
impl Running {
    pub fn stop(&self) {
        self.0.stopped.store(true, Ordering::Relaxed);
    }
    pub fn how_far(&self) -> Value {
        let time = |time: &AtomicU64| seconds(time.load(Ordering::Relaxed));
        let far = &*self.0;
        json!({
            "running": !far.done.load(Ordering::Relaxed), "seconds": time(&far.ran[0]).min(time(&far.ran[1])), "of_at_most": time(&far.end),
        })
    }
}
#[derive(Debug, Default)]
struct Far {
    /// Of the board with its copper, and of the one with ideal wires.
    ran: [AtomicU64; 2],
    end: AtomicU64,
    stopped: AtomicBool,
    done: AtomicBool,
}

/// All that the two boards need.
pub struct Task {
    plan: Plan,
    story: Story,
    memories: Memories,
    /// The problems it is about, each as `Finding::brief` with its words and the time at which it came.
    asked: Vec<(String, String, Ns)>,
    far: Arc<Far>,
    /// The time was given, so nothing ends it before.
    is_fixed: bool,
}

struct Ran {
    findings: Vec<Finding>,
    trouble: Option<String>,
}

impl Task {
    /// `time` is how long to run, instead of as long as it takes.
    pub fn new(world: &mut World, time: Option<Ns>) -> (Self, Running) {
        // the lines of the list, in which pins with the same trouble are one, but for those that show without running the board
        let ran: Vec<String> = world.board().findings().iter().map(Finding::brief).collect();
        let is_asked = |finding: &Finding| {
            finding.is_open() && finding.severity > Severity::Info && finding.cause.is_none() && ran.contains(&finding.brief())
        };
        let own = world.findings().into_iter().filter(is_asked);
        let asked: Vec<_> = own.map(|f| (f.brief(), f.message.clone(), f.first_ns)).collect();
        let last = asked.iter().map(|(.., first)| *first).max();
        let long = time.unwrap_or_else(|| {
            let wanted = last.map_or(world.now().clamp(STEP, QUIET), |last| last + last / 2 + MARGIN);
            wanted.min(LONGEST)
        });
        world.keep_now();
        let memories = Memories(world.keeper.as_ref().map_or_default(|keeper| keeper.project.memories()));
        let plan = Plan { skips_copper: false, ..world.plan.clone() };
        let far = Arc::new(Far { end: AtomicU64::new(long), ..Far::default() });
        let running = Running(Arc::clone(&far));
        (Self { plan, story: world.story.clone(), memories, asked, far, is_fixed: time.is_some() }, running)
    }

    pub fn done(self) -> Result<Value, String> {
        let result = host::thread::scope(|threads| {
            let real = threads.spawn(|| self.run(0));
            let ideal = threads.spawn(|| self.run(1));
            let joined = |ran: std::thread::Result<Result<Ran, String>>| ran.map_err(|_| "a board has crashed".to_owned())?;
            Ok::<_, String>((joined(real.join())?, joined(ideal.join())?))
        });
        self.far.done.store(true, Ordering::Relaxed);
        let (real, ideal) = result?;
        Ok(self.verdict(&real, &ideal))
    }

    fn run(&self, which: usize) -> Result<Ran, String> {
        let mut plan = self.plan.clone();
        // the state has them too
        plan.changes.faults.retain(|fault| !self.story.began.faults.contains(fault));
        plan.changes.physics = Some([Physics::Real, Physics::Ideal][which]);
        let made = World::replay(plan, self.story.began.clone(), &self.memories);
        let mut world = made.inspect_err(|_| self.far.stopped.store(true, Ordering::Relaxed))?;
        let mut deeds = self.story.deeds.iter().peekable();
        let ran = &self.far.ran[which];
        loop {
            let (now, end) = (world.now(), self.far.end.load(Ordering::Relaxed));
            ran.store(now, Ordering::Relaxed);
            if now >= end || self.far.stopped.load(Ordering::Relaxed) {
                break;
            }
            while let Some((_, deed)) = deeds.next_if(|(at, _)| *at <= now) {
                // a part that a fault has removed is not there either
                let _ = match deed {
                    Deed::Set(part, key, value) => world.do_set(part, key, value),
                    Deed::Plug(part, into) => world.do_plug(part, *into),
                };
            }
            let next = deeds.peek().map_or(Ns::MAX, |(at, _)| *at);
            let step = STEP.min(end - now).min(next.saturating_sub(now).max(1));
            let mut passed = 0;
            while passed < step {
                passed += world.advance(step - passed).max(1);
            }
            if which == 0 && !self.is_fixed && !self.asked.is_empty() && self.has_all(world.board().findings()) {
                let last = world.now();
                self.far.end.fetch_min(last + MARGIN.max(last / 10), Ordering::Relaxed);
            }
        }
        Ok(Ran { findings: world.board().findings().to_vec(), trouble: world.trouble.clone() })
    }
    fn has_all(&self, findings: &[Finding]) -> bool {
        self.asked.iter().all(|(brief, ..)| findings.iter().any(|finding| finding.brief() == *brief))
    }

    fn verdict(&self, real: &Ran, ideal: &Ran) -> Value {
        let [far_real, far_ideal] = [0, 1].map(|which| self.far.ran[which].load(Ordering::Relaxed));
        let both = far_real.min(far_ideal);
        // what came right before the end may still be on its way on the other board
        let told = both.saturating_sub(MARGIN.min(both / 10));
        let is_new = |finding: &&Finding, other: &Ran| !other.findings.iter().any(|old| old.brief() == finding.brief());
        let only = |own: &Ran, other: &Ran| -> Vec<Value> {
            let own = own.findings.iter().filter(|finding| finding.first_ns <= told && is_new(finding, other));
            own.map(|f| json!({ "finding": f.brief(), "says": f.text(), "since": seconds(f.first_ns) })).collect()
        };
        let (new, gone) = (only(real, ideal), only(ideal, real));
        let has =
            |ran: &Ran, brief: &str| ran.findings.iter().any(|finding| finding.brief() == brief && finding.first_ns <= both);
        let (seen, unseen): (Vec<_>, Vec<_>) = self.asked.iter().partition(|(brief, ..)| has(real, brief) || has(ideal, brief));
        let as_line =
            |(brief, says, first): &(String, String, Ns)| json!({ "finding": brief, "says": says, "since": seconds(*first) });
        let ended = json!({ "ideal": ideal.trouble, "real": real.trouble });
        json!({
            "same": new.is_empty() && gone.is_empty() && ideal.trouble == real.trouble, "only_with_copper": new, "only_with_ideal_wires": gone,
            "ended": ended, "ran_seconds": seconds(both), "stopped": self.far.stopped.load(Ordering::Relaxed),
            "asked_about": seen.into_iter().map(as_line).collect::<Vec<_>>(),
            "did_not_appear": unseen.into_iter().map(as_line).collect::<Vec<_>>(),
            "about": "Two fresh boards with the programs, faults, plugs, presses and settings of this one, at the same times. Nothing is known about what did not appear in that time. What was sent over a serial port or USB is not repeated.",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slider_that_is_pulled_is_one_deed_and_one_that_is_moved_again_later_two() {
        let mut story = Story::default();
        let mut set = |ms: Ns, value: f64| story.add(ms * 1_000_000, Deed::Set("U1".into(), "celsius".into(), json!(value)));
        (0..5).for_each(|step| set(1_000 + 16 * step, 60.0 + step as f64));
        // it was that hot for four seconds, and what came of it has to come again
        set(5_000, 25.0);
        let told: Vec<_> = story.deeds.iter().map(|(at, deed)| (at / 1_000_000, deed.clone())).collect();
        let celsius = |value: f64| Deed::Set("U1".into(), "celsius".into(), json!(value));
        assert_eq!(told, [(1_000, celsius(64.0)), (5_000, celsius(25.0))]);
    }
}
