use std::cmp::Reverse;

use serde_json::{Value, json};

use super::{
    Cell, Noun, Portion, ROW_INDENT, checked, counted, grouped, header_row, integer, section,
    share, spread_json, thousands,
};
use crate::cli::Grouping;
use crate::report::context::LONG_CONTEXT_FLOOR_TOKENS;
use crate::report::growth::{
    ACTIVE_GAP_MILLISECONDS_MAX, Growth, GrowthSection, OVERSIZED_FLOOR_CHARACTERS, Progress,
    Results, Source,
};
use crate::report::sessions::spread;
use crate::report::tally::{add, count_one, plus};

const EVERY_SESSION: &str = "all";
const NO_FIGURE: &str = "-";
const MINUTE_MILLISECONDS: u64 = 1_000 * 60;
const SOURCES_SHOWN_MAX: usize = 15;
const OTHER_SOURCE: Noun = Noun {
    one: "other tool or program",
    many: "other tools and programs",
};

pub(super) fn growth_text(growth: &GrowthSection) -> String {
    if growth.all.sessions == 0 {
        return String::new();
    }
    let rows = named_rows(growth);
    let mut text = speed_text(&rows);
    text.push_str(&definition_line(growth.by));
    text.push_str(&parts_text(&rows));
    text.push_str(&results_text(&rows));
    text.push_str(&sources_text(&growth.all));
    text
}

fn named_rows(growth: &GrowthSection) -> Vec<(String, &Growth)> {
    let mut rows: Vec<(String, &Growth)> = growth
        .groups
        .iter()
        .map(|(group, grown)| (group.name(), grown))
        .collect();
    rows.push((EVERY_SESSION.to_owned(), &growth.all));
    rows
}

fn speed_text(rows: &[(String, &Growth)]) -> String {
    let floor = thousands(LONG_CONTEXT_FLOOR_TOKENS);
    let reached = format!("reached {floor}");
    let mut cells = vec![header_row(&[
        "sessions",
        "per call",
        "per prompt",
        "per active hour",
        &reached,
        "calls",
        "prompts",
        "active min",
        "elapsed min",
    ])];
    for (name, growth) in rows {
        let reached = Reached::of(&growth.reached);
        cells.push(vec![
            Cell::left(name.clone()),
            Cell::right(grouped(u128::from(growth.sessions))),
            Cell::right(figure(growth.tokens_per_call())),
            Cell::right(figure(growth.tokens_per_prompt())),
            Cell::right(figure(growth.tokens_per_active_hour())),
            Cell::right(grouped(u128::from(reached.sessions))),
            Cell::right(median(&reached.calls)),
            Cell::right(median(&reached.prompts)),
            Cell::right(median(&reached.active_minutes)),
            Cell::right(median(&reached.elapsed_minutes)),
        ]);
    }
    let heading = format!(
        "How fast a main session's context grows, in tokens, and the median session's way to {floor}"
    );
    section(&heading, &cells)
}

fn definition_line(by: Option<Grouping>) -> String {
    let minutes = minutes(ACTIVE_GAP_MILLISECONDS_MAX);
    let grouping = match by {
        None => "",
        Some(Grouping::Week) => {
            " A session counts in the week, named by its Monday, that its first call began in."
        }
        Some(Grouping::Model) => " A session counts under the model that ran most of its calls.",
    };
    format!(
        "{ROW_INDENT}A session is measured up to its first compaction. A gap between calls counts as active for at most {minutes} minutes, and a prompt counts where the user typed it and a call answered it.{grouping}\n"
    )
}

fn parts_text(rows: &[(String, &Growth)]) -> String {
    let mut cells = vec![header_row(&[
        "startup",
        "",
        "model output",
        "",
        "results and prompts",
        "",
    ])];
    for (name, growth) in rows {
        let whole = add(growth.starting_tokens, growth.grown_tokens());
        let mut row = vec![Cell::left(name.clone())];
        let parts = [
            growth.starting_tokens,
            growth.output_tokens,
            growth.input_tokens,
        ];
        for part in parts {
            row.push(Cell::right(figure(mean(part, growth.sessions))));
            row.push(Cell::right(share(Portion { part, whole })));
        }
        cells.push(row);
    }
    section(
        "What a main session's context is made of, in mean tokens a session",
        &cells,
    )
}

fn results_text(rows: &[(String, &Growth)]) -> String {
    let mut cells = vec![header_row(&[
        "results",
        "mean characters",
        "large",
        "large share",
        "repeated share",
    ])];
    let mut held: u64 = 0;
    for (name, growth) in rows {
        let every = growth.every_result();
        held = plus(held, every.results);
        cells.push(vec![
            Cell::left(name.clone()),
            Cell::right(grouped(u128::from(every.results))),
            Cell::right(mean_characters(every)),
            Cell::right(grouped(u128::from(every.oversized))),
            Cell::right(share_of(every.oversized_characters, every)),
            Cell::right(share_of(every.repeated_characters, every)),
        ]);
    }
    if held == 0 {
        return String::new();
    }
    let floor = grouped(u128::from(OVERSIZED_FLOOR_CHARACTERS));
    let heading = format!(
        "Tool results in the main thread, each share being of the row's characters: a large one holds over {floor}, and a repeated one the text of an earlier result in its session"
    );
    section(&heading, &cells)
}

fn sources_text(growth: &Growth) -> String {
    let every = growth.every_result();
    if every.results == 0 {
        return String::new();
    }
    let mut cells = vec![header_row(&[
        "results",
        "mean characters",
        "share",
        "large",
        "large share",
        "repeated share",
    ])];
    let mut rest = Results::default();
    let mut rest_sources: u64 = 0;
    for (index, (source, results)) in largest_first(growth).into_iter().enumerate() {
        if index < SOURCES_SHOWN_MAX {
            cells.push(source_row(source.name(), results, every));
        } else {
            rest = rest.plus(results);
            rest_sources = count_one(rest_sources);
        }
    }
    if rest_sources > 0 {
        let name = counted(rest_sources, &OTHER_SOURCE);
        cells.push(source_row(name, rest, every));
    }
    section(
        "The same results by tool, and Bash's by program, each share being of all their characters",
        &cells,
    )
}

fn source_row(name: String, results: Results, every: Results) -> Vec<Cell> {
    vec![
        Cell::left(name),
        Cell::right(grouped(u128::from(results.results))),
        Cell::right(mean_characters(results)),
        Cell::right(share_of(results.characters, every)),
        Cell::right(grouped(u128::from(results.oversized))),
        Cell::right(share_of(results.oversized_characters, every)),
        Cell::right(share_of(results.repeated_characters, every)),
    ]
}

fn mean_characters(results: Results) -> String {
    let characters = u128::from(results.characters);
    figure(mean(characters, results.results))
}

fn share_of(characters: u64, whole: Results) -> String {
    share(Portion {
        part: u128::from(characters),
        whole: u128::from(whole.characters),
    })
}

fn largest_first(growth: &Growth) -> Vec<(&Source, Results)> {
    let mut sources: Vec<(&Source, Results)> = growth
        .results
        .iter()
        .map(|(source, results)| (source, *results))
        .collect();
    sources.sort_by_key(|(_, results)| Reverse(results.characters));
    sources
}

struct Reached {
    sessions: u64,
    calls: Vec<u64>,
    prompts: Vec<u64>,
    active_minutes: Vec<u64>,
    elapsed_minutes: Vec<u64>,
}

impl Reached {
    fn of(reached: &[Progress]) -> Self {
        let Ok(sessions) = u64::try_from(reached.len()) else {
            unreachable!("a count of sessions fits a u64")
        };
        Self {
            sessions,
            calls: reached.iter().map(|progress| progress.calls).collect(),
            prompts: reached.iter().map(|progress| progress.prompts).collect(),
            active_minutes: reached
                .iter()
                .map(|progress| minutes(progress.active_milliseconds))
                .collect(),
            elapsed_minutes: reached
                .iter()
                .map(|progress| minutes(progress.elapsed_milliseconds))
                .collect(),
        }
    }
}

fn median(values: &[u64]) -> String {
    let median = spread(values).map(|spread| u128::from(spread.median));
    figure(median)
}

fn figure(value: Option<u128>) -> String {
    value.map_or_else(|| NO_FIGURE.to_owned(), grouped)
}

fn mean(amount: u128, count: u64) -> Option<u128> {
    if count == 0 {
        return None;
    }
    let count = u128::from(count);
    let half = checked(count.checked_div(2));
    let raised = add(amount, half);
    raised.checked_div(count)
}

fn minutes(milliseconds: u64) -> u64 {
    let half = MINUTE_MILLISECONDS / 2;
    let raised = milliseconds.saturating_add(half);
    let Some(minutes) = raised.checked_div(MINUTE_MILLISECONDS) else {
        unreachable!("the divisor is a nonzero constant")
    };
    minutes
}

pub(super) fn growth_json(growth: &GrowthSection) -> Value {
    let groups: Vec<Value> = growth
        .groups
        .iter()
        .map(|(group, grown)| json!({ "group": group.name(), "growth": grown_json(grown) }))
        .collect();
    json!({
        "by": growth.by.map(Grouping::spelling),
        "active_gap_minutes_max": minutes(ACTIVE_GAP_MILLISECONDS_MAX),
        "reached_tokens": LONG_CONTEXT_FLOOR_TOKENS,
        "oversized_floor_characters": OVERSIZED_FLOOR_CHARACTERS,
        "all": grown_json(&growth.all),
        "groups": groups,
    })
}

fn grown_json(growth: &Growth) -> Value {
    let reached = Reached::of(&growth.reached);
    let results: Vec<Value> = largest_first(growth)
        .into_iter()
        .map(|(source, results)| source_json(source, results))
        .collect();
    json!({
        "sessions": growth.sessions,
        "calls_after_first": growth.calls_after_first,
        "prompts": growth.prompts,
        "active_minutes": minutes(growth.active_milliseconds),
        "tokens_per_call": growth.tokens_per_call().map(integer),
        "tokens_per_prompt": growth.tokens_per_prompt().map(integer),
        "tokens_per_active_hour": growth.tokens_per_active_hour().map(integer),
        "reached": {
            "sessions": reached.sessions,
            "calls": spread(&reached.calls).map(spread_json),
            "prompts": spread(&reached.prompts).map(spread_json),
            "active_minutes": spread(&reached.active_minutes).map(spread_json),
            "elapsed_minutes": spread(&reached.elapsed_minutes).map(spread_json),
        },
        "starting_tokens": integer(growth.starting_tokens),
        "output_tokens": integer(growth.output_tokens),
        "input_tokens": integer(growth.input_tokens),
        "tool_results": results,
    })
}

fn source_json(source: &Source, results: Results) -> Value {
    json!({
        "tool": source.tool,
        "program": source.program,
        "results": results.results,
        "characters": results.characters,
        "oversized": results.oversized,
        "oversized_characters": results.oversized_characters,
        "repeated": results.repeated,
        "repeated_characters": results.repeated_characters,
    })
}
