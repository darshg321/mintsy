//! Small loops of gates and flip-flops, solved for a whole block instead of being tried position by position.
//!
//! One flip-flop that depends on itself has two possible successors at each step, one for each of its levels; from these its
//! whole wave follows at once (`Wave::recur`), and so it does if the others only delay what the first one had. Several flip-flops that depend on each other are a state machine: its next
//! state is looked up in a table, which is filled as far as it is needed, 256 entries at a time by the gates themselves.
use super::blocks::{numbers, waves_of};
use super::wave::{POSITIONS, Wave};
use super::{Gate, Node, Unit, Waves, look_up};
use crate::model::Model;

/// Address bits of the largest table.
const KEY_BITS: usize = 14;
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
    /// The members in the order in which each passes on what the one before it had, if they are nothing but a delay between the first of
    /// them and itself.
    delay: Vec<usize>,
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
        let delay = if matches!(own.len(), 2 | 4) { delay(&members, &gates, states as u32) } else { None };
        let size = if own.len() > 1 { 1 << bits.max(8) } else { 0 };
        Some(Self { outside, domains, members, gates, delay: delay.unwrap_or_default(), next: vec![UNKNOWN; size] })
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

/// See `Loop::delay`. `states`: the number of the first member's output.
fn delay(members: &[Member], gates: &[Local], states: u32) -> Option<Vec<usize>> {
    // who copies whom: always enabled, never reset
    let copies = |member: &Member| {
        let from = member.data.checked_sub(states).map(|from| from as usize).filter(|from| *from < members.len())?;
        (member.enable == 1 && member.reset == 0 && member.clock == members[from].clock).then_some(from)
    };
    let from: Vec<Option<usize>> = members.iter().map(copies).collect();
    let first = from.iter().position(Option::is_none)?;
    let mut chain = vec![first];
    while let Some(next) = from.iter().position(|from| *from == chain.last().copied()) {
        chain.push(next);
    }
    // the first one looks at the last one only, if through gates
    let Member { data, enable, reset, .. } = members[first];
    let mut reads = gates.iter().flat_map(|gate| gate.inputs).chain([data, reset]);
    let is_hidden = |signal: u32| chain[..chain.len() - 1].iter().all(|member| states + *member as u32 != signal);
    (chain.len() == members.len() && enable == 1 && reads.all(is_hidden)).then_some(chain)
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
        let start = |member: &Member| self.units[(member.place >> 6) as usize].q >> (member.place & 63) & 1;
        let count = own.members.len();
        // nothing but the state changes, as long as steps follow
        let inputs = &locals[2..];
        let ahead = Wave::first(self.steps);
        let chain: &[usize] = if count == 1 { &[0] } else { &own.delay };
        if let Some(first) = chain.first().map(|first| own.members[*first])
            && (count == 1 || locals[first.clock as usize] == ahead)
        {
            let [low, high] = [Wave::LOW, Wave::HIGH].map(|state| {
                own.compute(&mut locals, &self.tables, std::iter::repeat_n(state, count));
                Loop::follow(&first, &locals, state)
            });
            let starts = chain.iter().enumerate().fold(0, |starts, (at, member)| starts | start(&own.members[*member]) << at);
            let mut wave = match count {
                1 => Wave::recur(starts == 1, low, high),
                2 => Wave::recur_after::<2>(starts, low, high).held_from(self.steps),
                _ => Wave::recur_after::<4>(starts, low, high).held_from(self.steps),
            };
            for (at, member) in chain.iter().enumerate() {
                if at > 0 {
                    wave = wave.next_from(starts >> at & 1 == 1).held_from(self.steps);
                }
                self.store(own.members[*member].out, wave);
            }
        } else {
            let mut state = own.members.iter().enumerate().fold(0, |state, (at, member)| state | start(member) << at);
            let mut states = [0; POSITIONS];
            let mut end = self.steps;
            let mut next = |key: u64, locals: &mut Vec<Wave>| {
                let known = own.next[key as usize];
                if known == UNKNOWN {
                    own.learn(key as usize >> 8, &self.tables, locals);
                }
                u64::from(if known == UNKNOWN { own.next[key as usize] } else { known })
            };
            if inputs.iter().all(|wave| ((*wave ^ Wave::splat(wave.bit(0))) & ahead).is_low()) {
                let constant = inputs.iter().enumerate().fold(0, |key, (at, wave)| key | u64::from(wave.bit(0)) << at) << count;
                for position in 0..self.steps {
                    states[position] = state;
                    let before = state;
                    state = next(before | constant, &mut locals);
                    if state == before {
                        // it has come to rest
                        end = position;
                        break;
                    }
                }
            } else {
                let inputs = numbers(inputs.iter().copied(), self.steps);
                for (inputs, now) in inputs.iter().zip(&mut states).take(self.steps) {
                    *now = state;
                    state = next(state | inputs << count, &mut locals);
                }
            }
            states[end..].fill(state);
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
        Self {
            outside: Vec::new(),
            domains: Vec::new(),
            members: Vec::new(),
            gates: Vec::new(),
            delay: Vec::new(),
            next: Vec::new(),
        }
    }
}
