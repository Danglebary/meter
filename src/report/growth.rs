use std::collections::BTreeMap;

use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};

use super::context::LONG_CONTEXT_FLOOR_TOKENS;
use super::range::Thread;
use super::tally::{add, count_one, plus};
use super::transcript::{Call, ToolOutcome, Transcript};
use crate::cli::Grouping;

pub const ACTIVE_GAP_MILLISECONDS_MAX: u64 = 1_000 * 60 * 5;
pub const OVERSIZED_FLOOR_CHARACTERS: u64 = 20_000;
const HOUR_MILLISECONDS: u128 = 1_000 * 60 * 60;

#[derive(Debug, Clone, Copy)]
pub struct GrowthInput<'a> {
    pub transcripts: &'a [Transcript],
    pub by: Option<Grouping>,
    pub zone: &'a TimeZone,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrowthSection {
    pub by: Option<Grouping>,
    pub all: Growth,
    pub groups: BTreeMap<Group, Growth>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Group {
    Week(Date),
    Model(String),
}

impl Group {
    #[must_use]
    pub fn name(&self) -> String {
        match self {
            Self::Week(monday) => monday.to_string(),
            Self::Model(model) => model.clone(),
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Growth {
    pub sessions: u64,
    pub calls_after_first: u64,
    pub prompts: u64,
    pub active_milliseconds: u64,
    pub starting_tokens: u128,
    pub output_tokens: u128,
    pub input_tokens: u128,
    pub prompted_tokens: u128,
    pub reached: Vec<Progress>,
    pub results: BTreeMap<Source, Results>,
}

impl Growth {
    #[must_use]
    pub fn grown_tokens(&self) -> u128 {
        add(self.output_tokens, self.input_tokens)
    }

    #[must_use]
    pub fn tokens_per_call(&self) -> Option<u128> {
        rounded_quotient(self.grown_tokens(), u128::from(self.calls_after_first))
    }

    #[must_use]
    pub fn tokens_per_prompt(&self) -> Option<u128> {
        rounded_quotient(self.prompted_tokens, u128::from(self.prompts))
    }

    #[must_use]
    pub fn tokens_per_active_hour(&self) -> Option<u128> {
        let Some(scaled) = self.grown_tokens().checked_mul(HOUR_MILLISECONDS) else {
            unreachable!("bounded tokens times an hour's milliseconds fit a u128")
        };
        rounded_quotient(scaled, u128::from(self.active_milliseconds))
    }

    #[must_use]
    pub fn every_result(&self) -> Results {
        self.results
            .values()
            .fold(Results::default(), |sum, results| sum.plus(*results))
    }

    fn plus(self, more: &Self) -> Self {
        let mut reached = self.reached;
        reached.extend_from_slice(&more.reached);
        let mut results = self.results;
        for (source, added) in &more.results {
            let entry = results.entry(source.clone()).or_default();
            *entry = entry.plus(*added);
        }
        Self {
            sessions: plus(self.sessions, more.sessions),
            calls_after_first: plus(self.calls_after_first, more.calls_after_first),
            prompts: plus(self.prompts, more.prompts),
            active_milliseconds: plus(self.active_milliseconds, more.active_milliseconds),
            starting_tokens: add(self.starting_tokens, more.starting_tokens),
            output_tokens: add(self.output_tokens, more.output_tokens),
            input_tokens: add(self.input_tokens, more.input_tokens),
            prompted_tokens: add(self.prompted_tokens, more.prompted_tokens),
            reached,
            results,
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    pub calls: u64,
    pub prompts: u64,
    pub active_milliseconds: u64,
    pub elapsed_milliseconds: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Source {
    pub tool: String,
    pub program: Option<String>,
}

impl Source {
    #[must_use]
    pub fn name(&self) -> String {
        match &self.program {
            None => self.tool.clone(),
            Some(program) => format!("{}: {program}", self.tool),
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Results {
    pub results: u64,
    pub characters: u64,
    pub oversized: u64,
    pub oversized_characters: u64,
    pub repeated: u64,
    pub repeated_characters: u64,
}

impl Results {
    fn of(outcome: &ToolOutcome) -> Self {
        let characters = outcome.characters;
        let oversized = characters > OVERSIZED_FLOOR_CHARACTERS;
        Self {
            results: 1,
            characters,
            oversized: u64::from(oversized),
            oversized_characters: if oversized { characters } else { 0 },
            repeated: u64::from(outcome.repeated),
            repeated_characters: if outcome.repeated { characters } else { 0 },
        }
    }

    #[must_use]
    pub fn plus(self, more: Self) -> Self {
        Self {
            results: plus(self.results, more.results),
            characters: plus(self.characters, more.characters),
            oversized: plus(self.oversized, more.oversized),
            oversized_characters: plus(self.oversized_characters, more.oversized_characters),
            repeated: plus(self.repeated, more.repeated),
            repeated_characters: plus(self.repeated_characters, more.repeated_characters),
        }
    }
}

#[must_use]
pub fn growth_section(input: GrowthInput<'_>) -> GrowthSection {
    let GrowthInput {
        transcripts,
        by,
        zone,
    } = input;
    let mut all = Growth::default();
    let mut groups: BTreeMap<Group, Growth> = BTreeMap::new();
    let begun_in_range = transcripts
        .iter()
        .filter(|transcript| transcript.thread == Thread::Main)
        .filter(|transcript| transcript.before_range.is_none());
    for transcript in begun_in_range {
        let stretch = Stretch::of(transcript);
        let Some(first) = stretch.calls.first() else {
            continue;
        };
        let session = session_growth(transcript, stretch);
        if let Some(by) = by {
            let group = match by {
                Grouping::Week => Group::Week(week_of(first.timestamp, zone)),
                Grouping::Model => Group::Model(main_model(stretch.calls)),
            };
            let entry = groups.entry(group).or_default();
            let so_far = std::mem::take(entry);
            *entry = so_far.plus(&session);
        }
        all = all.plus(&session);
    }
    GrowthSection { by, all, groups }
}

#[derive(Debug, Clone, Copy)]
struct Stretch<'a> {
    calls: &'a [Call],
    end: Option<Timestamp>,
}

impl<'a> Stretch<'a> {
    fn of(transcript: &'a Transcript) -> Self {
        let calls = transcript.calls.as_slice();
        let end = calls.first().and_then(|first| {
            transcript
                .compactions
                .iter()
                .copied()
                .find(|at| *at > first.timestamp)
        });
        let Some(boundary) = end else {
            return Self { calls, end };
        };
        let count = calls.partition_point(|call| call.timestamp < boundary);
        let Some(calls) = calls.get(..count) else {
            unreachable!("a partition point is at most the count of calls: {count}")
        };
        assert!(
            !calls.is_empty(),
            "the boundary falls after the first call, so that call stands before it"
        );
        Self { calls, end }
    }

    fn holds(&self, at: Timestamp) -> bool {
        self.end.is_none_or(|end| at < end)
    }
}

fn session_growth(transcript: &Transcript, stretch: Stretch<'_>) -> Growth {
    let mut growth = Growth {
        sessions: 1,
        ..Growth::default()
    };
    let mut progress = Progress::default();
    let mut prompts_passed = 0;
    let mut previous: Option<&Call> = None;
    for call in stretch.calls {
        let prompts_before = transcript
            .prompts
            .partition_point(|at| *at <= call.timestamp);
        if prompts_before > prompts_passed {
            progress.prompts = count_one(progress.prompts);
            prompts_passed = prompts_before;
        }
        progress.calls = count_one(progress.calls);
        let context = call.usage.context();
        match previous {
            None => growth.starting_tokens = u128::from(context),
            Some(previous) => {
                let step = Step::between(previous, call);
                growth.calls_after_first = count_one(growth.calls_after_first);
                growth.output_tokens = add(growth.output_tokens, u128::from(step.output));
                growth.input_tokens = add(growth.input_tokens, u128::from(step.input));
                let active = step.gap_milliseconds.min(ACTIVE_GAP_MILLISECONDS_MAX);
                progress.active_milliseconds = plus(progress.active_milliseconds, active);
                progress.elapsed_milliseconds =
                    plus(progress.elapsed_milliseconds, step.gap_milliseconds);
            }
        }
        if growth.reached.is_empty() {
            if context >= LONG_CONTEXT_FLOOR_TOKENS {
                growth.reached.push(progress);
            }
        }
        previous = Some(call);
    }
    assert!(
        progress.active_milliseconds <= progress.elapsed_milliseconds,
        "the active time is part of the time elapsed"
    );
    growth.prompts = progress.prompts;
    if growth.prompts > 0 {
        growth.prompted_tokens = growth.grown_tokens();
    }
    growth.active_milliseconds = progress.active_milliseconds;
    growth.results = session_results(&transcript.results, stretch);
    growth
}

struct Step {
    output: u64,
    input: u64,
    gap_milliseconds: u64,
}

impl Step {
    fn between(previous: &Call, call: &Call) -> Self {
        let before = previous.usage.context();
        let grown = call.usage.context().saturating_sub(before);
        let output = previous.usage.output.min(grown);
        let Some(input) = grown.checked_sub(output) else {
            unreachable!("the output counted is at most the growth: {output} of {grown}")
        };
        let from = previous.timestamp.as_millisecond();
        let to = call.timestamp.as_millisecond();
        let gap = to.checked_sub(from).and_then(|gap| u64::try_from(gap).ok());
        let Some(gap_milliseconds) = gap else {
            unreachable!("a transcript's calls run in the order they began: {from} then {to}")
        };
        Self {
            output,
            input,
            gap_milliseconds,
        }
    }
}

fn session_results(outcomes: &[ToolOutcome], stretch: Stretch<'_>) -> BTreeMap<Source, Results> {
    let mut results: BTreeMap<Source, Results> = BTreeMap::new();
    let held = outcomes
        .iter()
        .filter(|outcome| stretch.holds(outcome.timestamp));
    for outcome in held {
        let source = Source {
            tool: outcome.tool.clone(),
            program: outcome.program.clone(),
        };
        let entry = results.entry(source).or_default();
        *entry = entry.plus(Results::of(outcome));
    }
    results
}

fn week_of(at: Timestamp, zone: &TimeZone) -> Date {
    let date = at.to_zoned(zone.clone()).date();
    let days_past_monday = date.weekday().to_monday_zero_offset();
    date.saturating_sub(days_past_monday.days())
}

fn main_model(calls: &[Call]) -> String {
    let mut calls_by_model: BTreeMap<&str, u64> = BTreeMap::new();
    for call in calls {
        let count = calls_by_model.entry(call.model.as_str()).or_default();
        *count = count_one(*count);
    }
    let most = calls_by_model.into_iter().max_by_key(|(_, count)| *count);
    let Some((model, _)) = most else {
        unreachable!("a session measured holds a call")
    };
    model.to_owned()
}

fn rounded_quotient(amount: u128, divisor: u128) -> Option<u128> {
    let half = divisor.checked_div(2)?;
    let raised = add(amount, half);
    raised.checked_div(divisor)
}
