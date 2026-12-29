//! Small loops of gates and flip-flops, solved for a whole block instead of being tried position by position.
//!
//! One flip-flop that depends on itself has two possible successors at each step, one for each of its levels; from these its
//! whole wave follows at once (`Wave::recur`). Several flip-flops that depend on each other are a state machine: its next
//! state is looked up in a table, which is filled as far as it is needed, 256 entries at a time by the gates themselves.
use super::blocks::{numbers, waves_of};
use super::wave::{POSITIONS, Wave};
use super::{Gate, Node, Unit, Waves, look_up};
use crate::model::Model;
use std::ops::Range;

/// Address bits of the largest table.
const KEY_BITS: usize = 14;
/// In a loop with more gates it is less work to look its states up than to compute the gates for both levels of a flip-flop.
const FEW_GATES: usize = 32;
/// An entry of the table that has not been worked out yet.
const UNKNOWN: u16 = u16::MAX;

/// A gate whose inputs are numbers of `Loop::locals`.
#[derive(Debug, Clone, Copy)]
struct Local {
    inputs: [u32; 4],
    table: u32,
}

#[derive(Debug, Clone, Copy)]
struct Member {
    /// Unit and bit.
    place: u32,
    out: u32,
    /// Numbers of locals.
    data: u32,
    enable: u32,
    reset: u32,
    clock: u32,
    reset_to: bool,
}

/// The locals are: low, high, signals from outside, clocks, outputs of the flip-flops, outputs of the gates.
pub(super) struct Loop {
    outside: Vec<u32>,
    domains: Vec<u32>,
    members: Vec<Member>,
    gates: Vec<Local>,
    /// Next state for a key made of the state, the signals from outside and the clocks, or `UNKNOWN`.
    next: Vec<u16>,
}

impl Loop {
    /// `None` for a loop that is too large or has a memory or an asynchronous reset in it.
    pub fn new(nodes: &[Node], gates: &[Gate], units: &[Unit], ff_data: &[u32], ff_out: &[u32]) -> Option<Self> {
        let mut places = Vec::new();
        let mut outs = Vec::new();
        for node in nodes {
            match *node {
                Node::Ff(place) if !units[(place >> 6) as usize].is_async => places.push(place),
                Node::Gate(index) => outs.push(gates[index as usize].out),
                Node::Control(_) => {}
                _ => return None,
            }
        }
        if places.is_empty() || places.len() > KEY_BITS {
            return None;
        }
        let own: Vec<u32> = places.iter().map(|place| ff_out[*place as usize]).collect();
        let mut outside: Vec<u32> = Vec::new();
        let mut meet = |signal: u32| {
            if signal > 1 && !own.contains(&signal) && !outs.contains(&signal) && !outside.contains(&signal) {
                outside.push(signal);
            }
        };
        let mut domains: Vec<u32> = Vec::new();
        for node in nodes {
            if let Node::Gate(index) = node {
                gates[*index as usize].inputs.iter().for_each(|signal| meet(*signal));
            }
        }
        for place in &places {
            let unit = &units[(place >> 6) as usize];
            [ff_data[*place as usize], unit.enable, unit.reset].into_iter().for_each(&mut meet);
            if !domains.contains(&unit.domain) {
                domains.push(unit.domain);
            }
        }
        let bits = own.len() + outside.len() + domains.len();
        if own.len() > 1 && bits > KEY_BITS {
            return None;
        }
        let clocks = 2 + outside.len();
        let states = clocks + domains.len();
        let find = |list: &[u32], signal: u32| list.iter().position(|other| *other == signal);
        let local = |signal: u32| -> u32 {
            let number = if signal <= 1 {
                signal as usize
            } else if let Some(at) = find(&outside, signal) {
                2 + at
            } else if let Some(at) = find(&own, signal) {
                states + at
            } else {
                states + own.len() + find(&outs, signal).unwrap_or(0)
            };
            number as u32
        };
        let members = places.iter().zip(&own).map(|(place, out)| {
            let unit = &units[(place >> 6) as usize];
            Member {
                place: *place,
                out: *out,
                data: local(ff_data[*place as usize]),
                enable: local(unit.enable),
                reset: local(unit.reset),
                clock: (clocks + find(&domains, unit.domain).unwrap_or(0)) as u32,
                reset_to: unit.reset_to >> (place & 63) & 1 == 1,
            }
        });
        let members: Vec<Member> = members.collect();
        let locals = nodes.iter().filter_map(|node| match node {
            Node::Gate(index) => {
                let gate = &gates[*index as usize];
                Some(Local { inputs: gate.inputs.map(local), table: gate.table })
            }
            _ => None,
        });
        let gates: Vec<Local> = locals.collect();
        let size = if own.len() > 1 { 1 << bits.max(8) } else { 0 };
        Some(Self { outside, domains, members, gates, next: vec![UNKNOWN; size] })
    }

    /// The outputs of its flip-flops.
    pub fn outputs(&self) -> impl Iterator<Item = u32> {
        self.members.iter().map(|member| member.out)
    }
    /// What it has to know from outside.
    pub fn inputs(&self) -> impl Iterator<Item = u32> {
        self.outside.iter().copied()
    }
    /// The signals get other numbers.
    pub fn rename(&mut self, name: impl Fn(u32) -> u32) {
        self.outside.iter_mut().chain(self.members.iter_mut().map(|member| &mut member.out)).for_each(|own| *own = name(*own));
    }

    /// Puts what is outside and the states in front of the gates and computes these.
    fn compute(&self, locals: &mut Vec<Wave>, tables: &[[u64; 16]], states: impl Iterator<Item = Wave>) {
        locals.truncate(2 + self.outside.len() + self.domains.len());
        locals.extend(states);
        for gate in &self.gates {
            let [a, b, c, d] = gate.inputs;
            let inputs = [&locals[a as usize], &locals[b as usize], &locals[c as usize], &locals[d as usize]];
            let wave = look_up(&tables[gate.table as usize], inputs);
            locals.push(wave);
        }
    }
    /// The level of a flip-flop after each step, if it is `own` before.
    fn follow(member: &Member, locals: &[Wave], own: Wave) -> Wave {
        let [data, enable, reset, clock] =
            [member.data, member.enable, member.reset, member.clock].map(|local| locals[local as usize]);
        let takes = enable & clock;
        (data & !reset | Wave::splat(member.reset_to) & reset) & takes | own & !takes
    }

    /// Goes from state to state at these steps. `inputs`: the part of the key that is not the state. Returns the step and the key where the table does not know how to go on.
    fn walk(&self, states: &mut [u64; POSITIONS], inputs: &[u64; POSITIONS], steps: Range<usize>) -> Option<(usize, usize)> {
        let next = &self.next[..];
        let mut state = states[steps.start];
        // the ranges are cut out first: with `skip` and `take` behind it this loop is several times slower
        for (step, (now, inputs)) in states[steps.clone()].iter_mut().zip(&inputs[steps.clone()]).enumerate() {
            *now = state;
            let key = (state | inputs) as usize;
            if next[key] == UNKNOWN {
                return Some((steps.start + step, key));
            }
            state = u64::from(next[key]);
        }
        states[steps.end..].fill(state);
        None
    }
    /// Computes the 256 entries of the table around a key.
    fn learn(&mut self, chunk: usize, tables: &[[u64; 16]], locals: &mut Vec<Wave>) {
        // position k stands for the key 256 * chunk + k
        let bit = |number: usize| {
            if number >= 8 {
                return Wave::splat(chunk >> (number - 8) & 1 == 1);
            }
            (0..POSITIONS).filter(|key| key >> number & 1 == 1).fold(Wave::LOW, |wave, key| wave | Wave::only(key))
        };
        let states = self.members.len();
        locals.clear();
        locals.extend([Wave::LOW, Wave::HIGH]);
        locals.extend((0..self.outside.len() + self.domains.len()).map(|at| bit(states + at)));
        self.compute(locals, tables, (0..states).map(bit));
        let next = self.members.iter().enumerate().map(|(at, member)| Self::follow(member, locals, bit(at)));
        let next: Vec<Wave> = next.collect();
        let next = numbers(next.into_iter(), POSITIONS);
        for (slot, number) in self.next[chunk << 8..].iter_mut().zip(next) {
            *slot = number as u16;
        }
    }
}

impl<M: Model> Waves<M> {
    /// Works out the flip-flops of a loop, assuming that everything outside of it has its final wave. The gates follow when
    /// they are marked by that, and confirm it.
    pub(super) fn solve(&mut self, index: usize) {
        let mut own = std::mem::take(&mut self.loops[index]);
        let mut locals = std::mem::take(&mut self.locals);
        locals.clear();
        locals.extend([Wave::LOW, Wave::HIGH]);
        locals.extend(own.outside.iter().map(|signal| self.wave[*signal as usize]));
        locals.extend(own.domains.iter().map(|domain| self.domains[*domain as usize].steps));
        let count = own.members.len();
        let start = |member: &Member| self.units[(member.place >> 6) as usize].q >> (member.place & 63) & 1;
        let starts = own.members.iter().enumerate().fold(0, |starts, (at, member)| starts | start(member) << at);
        let level = |at: usize| Wave::splat(starts >> at & 1 == 1);
        // nothing but the state changes, as long as steps follow
        let inputs = &locals[2..];
        let ahead = Wave::first(self.steps);
        let (mut is_quiet, mut constant, mut moving) = (false, 0, 1_u16);
        if count > 1 {
            is_quiet = inputs.iter().all(|wave| ((*wave ^ Wave::splat(wave.bit(0))) & ahead).is_low());
            constant = inputs.iter().enumerate().fold(0, |key, (at, wave)| key | u64::from(wave.bit(0)) << at) << count;
            // a state that follows itself, with nothing around it that moves, is the last one
            let rests = is_quiet && u64::from(own.next[(starts | constant) as usize]) == starts;
            // Those that take nothing in keep what they have, and if only one is left it depends on nothing but itself.
            let states = (2 + own.outside.len() + own.domains.len()) as u32;
            let moves = |member: &Member| {
                member.enable >= states || !(locals[member.enable as usize] & locals[member.clock as usize] & ahead).is_low()
            };
            let all = own.members.iter().enumerate().filter(|(_, member)| !rests && moves(member));
            moving = all.fold(0, |all, (at, _)| all | 1 << at);
        }
        if moving == 0 || moving.is_power_of_two() && (count == 1 || own.gates.len() <= FEW_GATES) {
            let at = moving.trailing_zeros() as usize;
            own.members.iter().enumerate().for_each(|(other, member)| {
                if other != at {
                    self.store(member.out, level(other));
                }
            });
            if let Some(member) = own.members.get(at) {
                let [low, high] = [Wave::LOW, Wave::HIGH].map(|state| {
                    let states = (0..count).map(|other| if other == at { state } else { level(other) });
                    own.compute(&mut locals, &self.tables, states);
                    Loop::follow(member, &locals, state)
                });
                self.store(member.out, Wave::recur(starts >> at & 1 == 1, low, high));
            }
        } else {
            let inputs = if is_quiet {
                [constant; POSITIONS]
            } else {
                numbers(inputs.iter().copied(), self.steps).map(|inputs| inputs << count)
            };
            let mut states = [starts; POSITIONS];
            let mut done = 0;
            while let Some((step, key)) = own.walk(&mut states, &inputs, done..self.steps) {
                own.learn(key >> 8, &self.tables, &mut locals);
                done = step;
            }
            waves_of(&states, count, POSITIONS, |at, wave| self.store(own.members[at].out, wave));
        }
        for member in &own.members {
            self.touch(member.place);
        }
        self.locals = locals;
        self.loops[index] = own;
    }
}

impl Default for Loop {
    /// Holds the place of one that is being solved.
    fn default() -> Self {
        Self { outside: Vec::new(), domains: Vec::new(), members: Vec::new(), gates: Vec::new(), next: Vec::new() }
    }
}
