//! Time and supplies.
use super::{Answer, Wait, listed, over};
use crate::args::Args;
use crate::session::seconds;
use crate::world::World;
use board::{Finding, Ns};
use serde_json::json;

type Result = std::result::Result<Answer, String>;

/// The session carries these out itself, because they are about its clock.
pub fn own(_world: &mut World, _args: &Args) -> Result {
    Err("this board has no clock of its own".into())
}

pub fn run(world: &mut World, args: &Args) -> Result {
    match args.nanoseconds("seconds")? {
        Some(time) => Ok(pass(world, time)),
        None => own(world, args),
    }
}
pub fn step(world: &mut World, args: &Args) -> Result {
    let time = args.nanoseconds("seconds")?.unwrap_or(1_000_000);
    Ok(pass(world, time))
}

/// Answers when the time has passed, with what went wrong meanwhile.
fn pass(world: &mut World, time: Ns) -> Answer {
    let known: Vec<Finding> = world.findings();
    Wait::until(world.now() + time, move |world| {
        let mut new = world.findings();
        let is_known = |f: &Finding| {
            let same = |old: &&Finding| {
                (old.kind, &old.message, &old.parts, old.is_open()) == (f.kind, &f.message, &f.parts, f.is_open())
            };
            known.iter().any(|old| same(&old))
        };
        new.retain(|f| !is_known(f));
        for finding in &mut new {
            finding.cause = None; // its place was in the whole list
        }
        let mut result = json!({ "time": seconds(world.now()), "new_findings": listed(&new, true), "trouble": world.trouble });
        let ended = over(&new, false);
        if !ended.is_empty() {
            result["over"] = json!(ended);
        }
        Ok(result)
    })
}

pub fn reset(world: &mut World, args: &Args) -> Result {
    if args.flag("as_new") {
        world.renew()?;
    } else {
        world.rebuild(world.plan.clone())?;
    }
    Ok(Answer::Now(json!({ "time": seconds(world.now()) })))
}

pub fn power(world: &mut World, args: &Args) -> Result {
    let supplies = world.supplies();
    if supplies.is_empty() {
        return Err("nothing supplies this board; `plug` a UsbHost, a Battery or a LiPo into it".into());
    }
    match args.must("to") {
        "cycle" => {
            let back = world.power_cycle()?;
            let done = move |world: &mut World| Ok(json!({ "supplies": supplies, "power": "on", "time": seconds(world.now()) }));
            Ok(Wait::until(back + 1, done))
        }
        to => {
            world.power(to == "on")?;
            Ok(Answer::Now(json!({ "supplies": supplies, "power": to, "time": seconds(world.now()) })))
        }
    }
}
