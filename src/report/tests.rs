//! The report's core against values: transcript lines built as JSON in each case are read,
//! folded into calls, priced, measured, and rendered, and each case asserts on what one of
//! those steps returns. Times are placed in a fixed zone seven hours behind UTC.

use super::render::{Portion, dollars, millions, share};
use super::*;
use crate::cli::{Bound, Bounds, Grouping};
use jiff::civil::date;
use jiff::tz::{TimeZone, offset};
use serde_json::json;

use claude_code_transcript::record::{
    ResultPart, TOKENS_PER_FIELD_MAX, ToolResult, UserBlock, class_of,
};
use claude_code_transcript::store::AgentType;

/// The session every record a case builds names.
const SESSION: &str = "s1";

fn zone() -> TimeZone {
    TimeZone::fixed(offset(-7))
}

fn instant(text: &str) -> Timestamp {
    text.parse().unwrap()
}

fn range(bounds: Bounds) -> Range {
    Range::resolve(bounds, &zone()).unwrap()
}

/// One assistant record of a call.
struct Fixture {
    id: &'static str,
    at: &'static str,
    model: &'static str,
    usage: Usage,
}

fn record(fixture: &Fixture) -> String {
    let usage = &fixture.usage;
    let written = usage
        .cache_write_5m
        .checked_add(usage.cache_write_1h)
        .unwrap();
    json!({
        "type": "assistant",
        "sessionId": SESSION,
        "timestamp": fixture.at,
        "effort": "xhigh",
        "message": {
            "id": fixture.id,
            "model": fixture.model,
            "content": [],
            "usage": {
                "input_tokens": usage.input,
                "cache_read_input_tokens": usage.cache_read,
                "cache_creation_input_tokens": written,
                "cache_creation": {
                    "ephemeral_5m_input_tokens": usage.cache_write_5m,
                    "ephemeral_1h_input_tokens": usage.cache_write_1h
                },
                "output_tokens": usage.output,
                "output_tokens_details": { "thinking_tokens": usage.thinking }
            }
        }
    })
    .to_string()
}

/// The main thread of session `s1` holding `fixtures`, in order.
fn folded(fixtures: &[Fixture], range: Range) -> Transcript {
    let mut fold = Fold::new(range);
    for fixture in fixtures {
        fold.take(read_line(&record(fixture)));
    }
    fold.finish("s1".to_owned(), Thread::Main)
}

/// A main thread of two calls, the first written twice with its output growing, and a
/// subagent of one priced call, one synthetic notice, and one call by a model the table
/// lacks.
fn session() -> Vec<Transcript> {
    let first_call = Usage {
        input: 10,
        cache_read: 100_000,
        cache_write_1h: 20_000,
        output: 400,
        ..Usage::default()
    };
    let main = [
        Fixture {
            id: "a",
            at: "2026-10-30T10:00:00Z",
            model: "claude-opus-5-5",
            usage: first_call,
        },
        Fixture {
            id: "a",
            at: "2026-10-30T10:00:01Z",
            model: "claude-opus-5-5",
            usage: Usage {
                output: 1_000,
                ..first_call
            },
        },
        Fixture {
            id: "b",
            at: "2026-10-30T10:05:00Z",
            model: "claude-fable-5-1",
            usage: Usage {
                cache_write_1h: 50_000,
                output: 2_000,
                ..Usage::default()
            },
        },
    ];
    let subagent = [
        Fixture {
            id: "c",
            at: "2026-10-30T10:02:00Z",
            model: "claude-opus-5-5",
            usage: Usage {
                input: 5,
                cache_read: 30_000,
                cache_write_5m: 10_000,
                output: 500,
                ..Usage::default()
            },
        },
        Fixture {
            id: "d",
            at: "2026-10-30T10:03:00Z",
            model: SYNTHETIC_MODEL,
            usage: Usage::default(),
        },
        Fixture {
            id: "e",
            at: "2026-10-30T10:04:00Z",
            model: "claude-next",
            usage: Usage {
                output: 100,
                ..Usage::default()
            },
        },
    ];
    vec![
        folded(&main, Range::default()),
        Transcript {
            thread: Thread::Subagent,
            ..folded(&subagent, Range::default())
        },
    ]
}

mod given_a_range_flag {
    use super::*;

    #[test]
    fn when_a_date_is_given_to_since_then_the_range_starts_at_its_local_midnight() {
        let resolved = range(Bounds {
            since: Some(Bound::Date(date(2026, 10, 1))),
            until: None,
        });

        assert_eq!(resolved.start, Some(instant("2026-10-01T07:00:00Z")));
        assert_eq!(resolved.end, None);
    }

    #[test]
    fn when_a_date_is_given_to_until_then_the_range_runs_through_its_local_end() {
        let resolved = range(Bounds {
            since: None,
            until: Some(Bound::Date(date(2026, 10, 30))),
        });

        assert!(resolved.holds(instant("2026-10-31T06:59:59.999Z")));
        assert!(!resolved.holds(instant("2026-10-31T07:00:00Z")));
    }

    #[test]
    fn when_a_timestamp_is_given_to_until_then_that_instant_is_inside_the_range() {
        let cutoff = instant("2026-10-30T22:35:23.003Z");
        let resolved = range(Bounds {
            since: None,
            until: Some(Bound::Instant(cutoff)),
        });

        assert!(resolved.holds(cutoff));
        assert!(!resolved.holds(instant("2026-10-30T22:35:23.004Z")));
    }

    #[test]
    fn when_since_falls_after_until_then_the_range_is_refused() {
        let bounds = Bounds {
            since: Some(Bound::Date(date(2026, 10, 30))),
            until: Some(Bound::Date(date(2026, 10, 29))),
        };

        assert_eq!(Range::resolve(bounds, &zone()), Err(RangeFault::Empty));
    }

    #[test]
    fn when_a_transcript_was_last_written_before_the_start_then_it_holds_no_record_in_range() {
        let resolved = range(Bounds {
            since: Some(Bound::Date(date(2026, 10, 1))),
            until: None,
        });

        assert!(!resolved.may_hold_records_written_until(instant("2026-10-01T06:59:59Z")));
        assert!(resolved.may_hold_records_written_until(instant("2026-10-01T07:00:00Z")));
    }
}

mod given_a_transcript_location {
    use super::*;

    fn location(project: &str, session: &str, thread: Thread) -> Location {
        Location {
            project: project.to_owned(),
            session: session.to_owned(),
            thread,
        }
    }

    #[test]
    fn when_selected_then_each_list_narrows_and_an_empty_one_takes_everything() {
        let selection = Selection {
            sessions: vec!["s1".to_owned()],
            projects: vec!["-home-p".to_owned()],
        };
        let rows = [
            (location("-home-p", "s1", Thread::Main), true),
            (location("-home-p", "s1", Thread::Subagent), true),
            (location("-home-p", "s2", Thread::Main), false),
            (location("-home-q", "s1", Thread::Main), false),
        ];

        for (location, selected) in &rows {
            assert_eq!(selection.selects(location), *selected, "{location:?}");
            assert!(Selection::default().selects(location), "{location:?}");
        }
    }
}

mod given_a_transcript_line {
    use super::*;

    fn fixture() -> Fixture {
        Fixture {
            id: "a",
            at: "2026-10-30T10:00:00Z",
            model: "claude-opus-5-5",
            usage: Usage {
                input: 1,
                cache_read: 2,
                cache_write_5m: 3,
                cache_write_1h: 4,
                output: 5,
                thinking: 2,
            },
        }
    }

    #[test]
    fn when_it_is_an_assistant_record_carrying_usage_then_its_fields_are_read() {
        let line = record(&fixture());

        assert_eq!(
            read_line(&line),
            Line::Record {
                record: Record {
                    message_id: "a".to_owned(),
                    timestamp: instant("2026-10-30T10:00:00Z"),
                    model: "claude-opus-5-5".to_owned(),
                    effort: Some("xhigh".to_owned()),
                    usage: fixture().usage,
                },
                tool_calls: Vec::new(),
            }
        );
    }

    #[test]
    fn when_it_holds_no_record_the_report_reads_then_it_is_skipped() {
        let rows = [
            json!({ "type": "summary", "summary": "the assistant and the user" }).to_string(),
            json!({ "type": "user", "sessionId": SESSION, "timestamp": "2026-10-30T10:00:00Z", "message": { "content": [] } }).to_string(),
            "not json".to_owned(),
        ];

        for line in &rows {
            assert_eq!(read_line(line), Line::Other, "{line}");
        }
    }

    #[test]
    fn when_a_field_fails_its_check_then_the_record_names_that_field() {
        let above_bound = TOKENS_PER_FIELD_MAX.checked_add(1).unwrap();
        let rows = [
            ("/sessionId", json!("")),
            ("/message/id", json!(null)),
            ("/message/usage", json!(null)),
            ("/message/usage/input_tokens", json!("1")),
            ("/message/usage/output_tokens", json!(-1)),
            ("/message/usage/cache_read_input_tokens", json!(above_bound)),
            ("/message/model", json!("")),
            ("/timestamp", json!("yesterday")),
            ("/effort", json!(3)),
        ];

        for (pointer, broken) in rows {
            let mut line: serde_json::Value = serde_json::from_str(&record(&fixture())).unwrap();
            *line.pointer_mut(pointer).unwrap() = broken;

            assert_eq!(
                read_line(&line.to_string()),
                Line::Malformed(pointer),
                "{pointer}"
            );
        }
    }
}

mod given_a_calls_records {
    use super::*;

    #[test]
    fn when_folded_then_the_call_keeps_its_first_records_time_and_its_last_records_usage() {
        let transcript = &session()[0];

        let first = transcript.calls.first().unwrap();
        assert_eq!(transcript.calls.len(), 2);
        assert_eq!(first.timestamp, instant("2026-10-30T10:00:00Z"));
        assert_eq!(first.usage.output, 1_000);
    }

    #[test]
    fn when_a_record_falls_outside_the_range_then_it_is_skipped() {
        let fixtures = [
            Fixture {
                id: "a",
                at: "2026-10-30T09:59:59Z",
                model: "claude-opus-5-5",
                usage: Usage {
                    output: 1,
                    ..Usage::default()
                },
            },
            Fixture {
                id: "b",
                at: "2026-10-30T10:00:00Z",
                model: "claude-opus-5-5",
                usage: Usage {
                    output: 2,
                    ..Usage::default()
                },
            },
        ];
        let since = range(Bounds {
            since: Some(Bound::Instant(instant("2026-10-30T10:00:00Z"))),
            until: None,
        });

        let transcript = folded(&fixtures, since);

        let outputs: Vec<u64> = transcript
            .calls
            .iter()
            .map(|call| call.usage.output)
            .collect();
        assert_eq!(outputs, [2]);
    }

    #[test]
    fn when_the_model_is_synthetic_then_the_call_is_counted_apart() {
        let transcript = &session()[1];

        let models: Vec<&str> = transcript
            .calls
            .iter()
            .map(|call| call.model.as_str())
            .collect();
        assert_eq!(models, ["claude-opus-5-5", "claude-next"]);
        assert_eq!(transcript.synthetic, 1);
    }
}

mod given_a_price_table {
    use super::*;

    /// A call to `model` reporting `usage`, made after every rate change the table holds.
    fn call(model: &str, usage: Usage) -> Call {
        Call {
            timestamp: instant("2026-10-30T12:00:00Z"),
            model: model.to_owned(),
            effort: None,
            usage,
        }
    }

    #[test]
    fn when_a_call_is_priced_then_each_bucket_takes_its_rate_and_writes_their_multiple() {
        let usage = Usage {
            input: 1_000_000,
            cache_read: 1_000_000,
            cache_write_5m: 1_000_000,
            cache_write_1h: 1_000_000,
            output: 1_000_000,
            thinking: 0,
        };
        let opus = call("claude-opus-5-5", usage);

        assert_eq!(
            cost(&opus, &opus.usage),
            Some(Cost {
                input: 4_000_000_000,
                cache_read: 200_000_000,
                cache_write_5m: 5_000_000_000,
                cache_write_1h: 8_000_000_000,
                output: 20_000_000_000,
            })
        );
    }

    #[test]
    fn when_a_token_of_each_kind_is_priced_then_each_model_takes_its_listed_rates() {
        let usage = Usage {
            input: 1,
            cache_read: 1,
            output: 1,
            ..Usage::default()
        };
        let cases = [
            ("claude-fable-5-2", (8_000, 200, 40_000)),
            ("claude-fable-5-1", (10_000, 250, 50_000)),
            ("claude-opus-5-6", (4_000, 200, 20_000)),
            ("claude-opus-5-5", (4_000, 200, 20_000)),
            ("claude-opus-5", (5_000, 500, 25_000)),
            ("claude-sonnet-5-6", (2_000, 100, 10_000)),
            ("claude-sonnet-5-5", (2_000, 100, 10_000)),
            ("claude-haiku-5-5", (100, 10, 500)),
            ("claude-haiku-4-5-20251001", (1_000, 100, 5_000)),
        ];

        for (model, listed) in cases {
            let sent = call(model, usage);
            let priced = cost(&sent, &sent.usage);
            let rates = priced.map(|cost| (cost.input, cost.cache_read, cost.output));

            assert_eq!(rates, Some(listed), "a call to {model}");
        }
    }

    #[test]
    fn when_haiku_5_5_sends_more_than_its_lower_rate_context_then_it_takes_the_higher_rates() {
        let short = Usage {
            input: 100_000,
            output: 1,
            ..Usage::default()
        };
        let long = Usage {
            input: 100_001,
            ..short
        };

        let short_call = call("claude-haiku-5-5", short);
        let long_call = call("claude-haiku-5-5", long);

        let short_cost = cost(&short_call, &short_call.usage).unwrap();
        let long_cost = cost(&long_call, &long_call.usage).unwrap();

        assert_eq!((short_cost.input, short_cost.output), (10_000_000, 500));
        assert_eq!((long_cost.input, long_cost.output), (50_000_500, 2_500));
    }

    #[test]
    fn when_the_table_lacks_the_model_then_the_call_is_unpriced() {
        let unknown = call("claude-next", Usage::default());

        assert_eq!(cost(&unknown, &unknown.usage), None);
    }

    #[test]
    fn when_a_rate_changed_then_each_call_takes_the_rate_standing_on_its_day_in_utc() {
        let usage = Usage {
            cache_read: 1_000_000,
            ..Usage::default()
        };
        let cases = [
            ("2026-10-06T23:59:59Z", 200_000_000),
            ("2026-10-07T00:00:00Z", 100_000_000),
            ("2026-10-06T20:00:00-07:00", 100_000_000),
        ];

        for (at, cache_read) in cases {
            let sonnet = Call {
                timestamp: instant(at),
                ..call("claude-sonnet-5-5", usage)
            };
            let priced = cost(&sonnet, &sonnet.usage).unwrap();

            assert_eq!(priced.cache_read, cache_read, "a call made at {at}");
        }
    }
}

mod given_transcripts_to_measure {
    use super::*;

    #[test]
    fn when_measured_then_sessions_subagents_calls_and_what_was_left_out_are_counted() {
        let measured = Measured::of(&session(), 1);

        assert_eq!(
            measured,
            Measured {
                sessions: 1,
                subagents: 1,
                calls: 4,
                synthetic: 1,
                malformed: 0,
                unread: 1,
                first_call: Some(instant("2026-10-30T10:00:00Z")),
                last_call: Some(instant("2026-10-30T10:05:00Z")),
            }
        );
    }

    #[test]
    fn when_costed_then_every_grouping_sums_to_the_buckets_total() {
        let section = cost_section(&session());

        let total = section.buckets.total();
        let by_thread: u128 = section
            .by_thread_and_model
            .values()
            .map(|spend| spend.nanodollars)
            .sum();
        let by_effort: u128 = section
            .by_model_and_effort
            .values()
            .map(|spend| spend.nanodollars)
            .sum();
        assert_eq!(total, 1_366_060_000);
        assert_eq!(by_thread, total);
        assert_eq!(by_effort, total);
    }

    #[test]
    fn when_a_model_is_unpriced_then_its_calls_are_named_and_left_out_of_every_amount() {
        let section = cost_section(&session());

        let unpriced_key = (Thread::Subagent, "claude-next".to_owned());
        assert_eq!(section.unpriced.get("claude-next"), Some(&1));
        assert!(!section.by_thread_and_model.contains_key(&unpriced_key));
    }

    #[test]
    fn when_writes_are_grouped_then_each_ttl_carries_its_own_tokens() {
        let section = cost_section(&session());

        let writes: Vec<((Thread, Ttl), u128)> = section
            .cache_writes
            .iter()
            .map(|(key, writes)| (*key, writes.tokens))
            .collect();
        assert_eq!(
            writes,
            [
                ((Thread::Main, Ttl::OneHour), 70_000),
                ((Thread::Subagent, Ttl::FiveMinutes), 10_000),
            ]
        );
    }
}

mod given_figures_to_format {
    use super::*;

    #[test]
    fn when_dollars_are_formatted_then_they_round_half_up_to_the_cent_and_group_thousands() {
        let rows = [
            (0, "$0.00"),
            (4_999_999, "$0.00"),
            (5_000_000, "$0.01"),
            (1_234_565_000_000, "$1,234.57"),
        ];

        for (nanodollars, text) in rows {
            assert_eq!(dollars(nanodollars), text, "{nanodollars}");
        }
    }

    #[test]
    fn when_tokens_are_formatted_then_they_read_in_millions_to_a_tenth() {
        assert_eq!(millions(123_450_000), "123.5M");
        assert_eq!(millions(1_049_999), "1.0M");
    }

    #[test]
    fn when_a_share_is_formatted_then_it_reads_as_a_percentage_to_a_tenth() {
        let writes = Portion {
            part: 1_210_000_000,
            whole: 1_366_060_000,
        };
        let nothing = Portion { part: 0, whole: 0 };

        assert_eq!(share(writes), "88.6%");
        assert_eq!(share(nothing), "0.0%");
    }
}

mod given_a_report_to_render {
    use super::*;

    fn report(transcripts: &[Transcript]) -> Report {
        Report::of(Gathered {
            range: Range::default(),
            selection: &Selection::default(),
            transcripts,
            unread: 0,
            cap: None,
            restart_commands: &RestartCommands::default(),
            by: Some(Grouping::Model),
            zone: &zone(),
        })
    }

    #[test]
    fn when_rendered_as_text_then_it_reads_as_the_example() {
        let text = to_text(&report(&session()), &zone());

        assert_eq!(
            text,
            "\
Measured 1 session and 1 subagent: 4 calls, 2026-10-30 03:00 to 2026-10-30 03:05.
Left out: 1 synthetic record.

Cost at list price, as of 2026-12-24: $1.37

By bucket
  cache write   $1.21   88.6%
  output        $0.13    9.5%
  cache read    $0.03    1.9%
  input         $0.00    0.0%

By thread and model
  main       claude-fable-5-1   1 call   $1.10
  main       claude-opus-5-5    1 call   $0.20
  subagent   claude-opus-5-5    1 call   $0.07

By model and effort
  claude-fable-5-1   xhigh    1 call   $1.10
  claude-opus-5-5    xhigh   2 calls   $0.27

Cache writes by thread and TTL
  main       1h   0.1M tokens   $1.16
  subagent   5m   0.0M tokens   $0.05

Unpriced, left out of every amount
  claude-next   1 call

Main-thread calls by context, and their input-side cost
  under 50k       0 calls   $0.00
  50k to 100k      1 call   $1.00
  100k to 200k     1 call   $0.18
  200k to 400k    0 calls   $0.00
  400k and over   0 calls   $0.00
  Calls over 300k carry 0.0% of the main thread's cache-read cost.

Per main session, over 1 session
                         p10    median       p90       max
  starting context   120,010   120,010   120,010   120,010
  calls                    2         2         2         2

How fast a main session's context grows, in tokens, and the median calls, prompts, and minutes of the sessions that reached 300k
                    sessions   per call   per prompt   per active hour   reached 300k   calls   prompts   active min   elapsed min
  claude-opus-5-5          1          0            -                 0              0       -         -            -             -
  all                      1          0            -                 0              0       -         -            -             -
  A session is measured up to its first compaction. A gap between calls counts as active for at most 5 minutes, and a prompt counts where a call answered it, whether the user, a script, or a plugin sent it. A session counts under the model that ran most of its calls.

What a main session's context is made of, in mean tokens a session, with tool results estimated at 2.5 characters a token
                    startup            model output          tool results          everything else
  claude-opus-5-5   120,010   100.0%              0   0.0%              0   0.0%                 0   0.0%
  all               120,010   100.0%              0   0.0%              0   0.0%                 0   0.0%

Cache rebuilds: calls after their transcript's first writing over half of a context above 30k
  main   gap under 5m   within both TTLs   1 rebuild   $1.00   1 after a model switch

Cache writes by thread and kind
  main       first call    $0.16
  main       rebuild       $1.00
  subagent   first call    $0.05
  subagent   incremental   $0.00

Subagents by type, with one subagent's mean cost, calls, and context
            agents    cost   cost each   calls each   starts at   peaks at
  unknown        1   $0.07       $0.07            2       40.0k      40.0k

What fills the main thread's context: an item counts its characters over 4 as tokens, and each later call re-reads them at its own cache-read rate.

The model's own output
  output            0.0M tokens   $0.00
  of it, thinking   0.0M tokens   $0.00

Context cap: none given; `--cap <tokens>` simulates restarting each main session before a call would pass it.
  `METER_RESTART_COMMANDS` names no restart command, so no restart is priced.
"
        );
    }

    #[test]
    fn when_rendered_as_json_then_amounts_are_dollars_and_groups_run_most_costly_first() {
        let value: serde_json::Value = serde_json::from_str(&to_json(&report(&session()))).unwrap();

        assert_eq!(value["cost"]["total_usd"], json!(1.36606));
        assert_eq!(
            value["cost"]["by_thread_and_model"][0]["model"],
            json!("claude-fable-5-1")
        );
        assert_eq!(
            value["cost"]["unpriced"],
            json!([{ "model": "claude-next", "calls": 1 }])
        );
        assert_eq!(value["measured"]["calls"], json!(4));
        assert_eq!(value["context"]["bands"][1]["calls"], json!(1));
        assert_eq!(value["sessions"]["calls"]["median"], json!(2));
    }

    #[test]
    fn when_nothing_is_measured_then_the_text_says_so_and_holds_no_cost() {
        assert_eq!(to_text(&report(&[]), &zone()), "Measured no calls.\n");
    }
}

/// A main thread of Opus 5.5 calls reading `contexts` tokens from the cache, a minute apart
/// from 10:00, for at most six calls.
fn reading(contexts: &[u64]) -> Transcript {
    const IDS: [&str; 6] = ["a", "b", "c", "d", "e", "f"];
    const TIMES: [&str; 6] = [
        "2026-10-30T10:00:00Z",
        "2026-10-30T10:01:00Z",
        "2026-10-30T10:02:00Z",
        "2026-10-30T10:03:00Z",
        "2026-10-30T10:04:00Z",
        "2026-10-30T10:05:00Z",
    ];
    assert!(
        contexts.len() <= IDS.len(),
        "a reading holds at most six calls"
    );
    let fixtures: Vec<Fixture> = contexts
        .iter()
        .zip(IDS.into_iter().zip(TIMES))
        .map(|(&context, (id, at))| Fixture {
            id,
            at,
            model: "claude-opus-5-5",
            usage: Usage {
                cache_read: context,
                ..Usage::default()
            },
        })
        .collect();
    folded(&fixtures, Range::default())
}

mod given_main_thread_calls_to_band {
    use super::*;

    #[test]
    fn when_banded_then_each_call_falls_below_the_first_edge_above_its_context() {
        let transcripts = [
            reading(&[49_999, 50_000, 100_000, 399_999, 400_000]),
            Transcript {
                thread: Thread::Subagent,
                ..reading(&[10])
            },
        ];

        let section = context_section(&transcripts);

        let calls: Vec<u64> = section.bands.iter().map(|band| band.calls).collect();
        assert_eq!(calls, [1, 1, 1, 1, 1]);
    }

    #[test]
    fn when_the_cache_read_share_is_taken_then_calls_above_the_floor_alone_are_long() {
        let floor = LONG_CONTEXT_FLOOR_TOKENS;
        let above = floor.checked_add(1).unwrap();

        let section = context_section(&[reading(&[floor, above])]);

        assert_eq!(section.cache_read, 120_000_200);
        assert_eq!(section.long_context_cache_read, 60_000_200);
    }
}

mod given_values_to_spread {
    use super::*;

    #[test]
    fn when_spread_then_each_percentile_is_the_value_at_its_floored_position() {
        let values: Vec<u64> = (1..=20).rev().collect();

        assert_eq!(
            spread(&values),
            Some(Spread {
                p10: 2,
                median: 10,
                p90: 18,
                max: 20,
            })
        );
    }

    #[test]
    fn when_a_floored_position_is_zero_then_the_percentile_takes_the_first_value() {
        assert_eq!(
            spread(&[7, 5]),
            Some(Spread {
                p10: 5,
                median: 5,
                p90: 5,
                max: 7,
            })
        );
    }

    #[test]
    fn when_there_are_no_values_then_there_is_no_spread() {
        assert_eq!(spread(&[]), None);
    }
}

mod given_main_sessions {
    use super::*;

    #[test]
    fn when_a_sessions_calls_are_written_out_of_order_then_it_starts_at_its_earliest() {
        let fixtures = [
            Fixture {
                id: "b",
                at: "2026-10-30T10:05:00Z",
                model: "claude-opus-5-5",
                usage: Usage {
                    cache_read: 9,
                    ..Usage::default()
                },
            },
            Fixture {
                id: "a",
                at: "2026-10-30T10:00:00Z",
                model: "claude-opus-5-5",
                usage: Usage {
                    cache_read: 7,
                    ..Usage::default()
                },
            },
        ];

        let section = session_section(&[folded(&fixtures, Range::default())]);

        assert_eq!(section.starting_context.map(|spread| spread.max), Some(7));
    }

    #[test]
    fn when_a_session_began_before_the_range_then_it_is_left_out_of_the_figures_and_counted() {
        let since = range(Bounds {
            since: Some(Bound::Instant(instant("2026-10-30T10:02:30Z"))),
            until: None,
        });
        let fixtures = [
            Fixture {
                id: "a",
                at: "2026-10-30T10:00:00Z",
                model: "claude-opus-5-5",
                usage: Usage::default(),
            },
            Fixture {
                id: "b",
                at: "2026-10-30T10:03:00Z",
                model: "claude-opus-5-5",
                usage: Usage::default(),
            },
        ];
        let transcripts = [folded(&fixtures, since), reading(&[5, 6])];

        let section = session_section(&transcripts);

        assert_eq!(section.sessions, 1);
        assert_eq!(section.begun_before_range, 1);
        assert_eq!(section.calls.map(|spread| spread.max), Some(2));
    }
}

/// An Opus 5.5 call `id` at `at` sending `cache_read` tokens from the cache and writing
/// `written` to it at the 1-hour TTL.
fn writing(id: &'static str, at: &'static str, usage: (u64, u64)) -> Fixture {
    let (cache_read, written) = usage;
    Fixture {
        id,
        at,
        model: "claude-opus-5-5",
        usage: Usage {
            cache_read,
            cache_write_1h: written,
            ..Usage::default()
        },
    }
}

mod given_calls_that_write_the_cache {
    use super::*;

    fn rebuilds(section: &RebuildSection) -> u64 {
        section.rebuilds.values().map(|band| band.count).sum()
    }

    #[test]
    fn when_a_gap_is_banded_then_each_band_holds_its_upper_edge() {
        let rows = [
            (TTL_5M_MILLISECONDS, Gap::UnderFiveMinutes),
            (
                TTL_5M_MILLISECONDS.checked_add(1).unwrap(),
                Gap::FiveMinutesToAnHour,
            ),
            (TTL_1H_MILLISECONDS, Gap::FiveMinutesToAnHour),
            (TTL_1H_MILLISECONDS.checked_add(1).unwrap(), Gap::OverAnHour),
        ];

        for (milliseconds, gap) in rows {
            assert_eq!(Gap::of(milliseconds), gap, "{milliseconds}");
        }
    }

    #[test]
    fn when_a_later_call_writes_over_half_of_a_long_context_then_it_is_a_rebuild() {
        let rows = [
            ((19_999, 20_001), 1),
            ((20_000, 20_000), 0),
            ((0, 30_000), 0),
            ((0, 30_001), 1),
        ];

        for (usage, count) in rows {
            let fixtures = [
                writing("a", "2026-10-30T10:00:00Z", (0, 50_000)),
                writing("b", "2026-10-30T10:01:00Z", usage),
            ];

            let section = rebuild_section(&[folded(&fixtures, Range::default())]);

            assert_eq!(rebuilds(&section), count, "{usage:?}");
        }
    }

    #[test]
    fn when_classified_then_each_writes_cost_falls_to_its_kind() {
        let fixtures = [
            writing("a", "2026-10-30T10:00:00Z", (0, 1_000_000)),
            writing("b", "2026-10-30T10:01:00Z", (1_000_000, 1_000)),
            writing("c", "2026-10-30T11:30:00Z", (0, 1_001_000)),
        ];

        let section = rebuild_section(&[folded(&fixtures, Range::default())]);

        let kinds: Vec<(Kind, u128)> = section
            .writes_by_kind
            .iter()
            .map(|((_, kind), nanodollars)| (*kind, *nanodollars))
            .collect();
        assert_eq!(
            kinds,
            [
                (Kind::First, 8_000_000_000),
                (Kind::Rebuild, 8_008_000_000),
                (Kind::Incremental, 8_000_000),
            ]
        );
        assert_eq!(
            section.rebuilds.keys().copied().collect::<Vec<_>>(),
            [(Thread::Main, Gap::OverAnHour)]
        );
    }

    #[test]
    fn when_a_rebuild_names_another_model_than_the_call_before_then_it_counts_as_a_switch() {
        let fixtures = [
            writing("a", "2026-10-30T10:00:00Z", (0, 50_000)),
            Fixture {
                model: "claude-fable-5-1",
                ..writing("b", "2026-10-30T10:01:00Z", (0, 50_000))
            },
        ];

        let section = rebuild_section(&[folded(&fixtures, Range::default())]);

        let band = section
            .rebuilds
            .get(&(Thread::Main, Gap::UnderFiveMinutes))
            .unwrap();
        assert_eq!((band.count, band.after_model_switch), (1, 1));
    }

    #[test]
    fn when_a_session_began_before_the_range_then_its_first_call_in_range_follows_the_last_before()
    {
        let fixtures = [
            writing("a", "2026-10-30T10:00:00Z", (0, 50_000)),
            writing("b", "2026-10-30T11:45:00Z", (0, 50_000)),
        ];
        let since = range(Bounds {
            since: Some(Bound::Instant(instant("2026-10-30T10:30:00Z"))),
            until: None,
        });

        let section = rebuild_section(&[folded(&fixtures, since)]);

        assert!(
            !section
                .writes_by_kind
                .contains_key(&(Thread::Main, Kind::First))
        );
        assert_eq!(
            section.rebuilds.keys().copied().collect::<Vec<_>>(),
            [(Thread::Main, Gap::OverAnHour)]
        );
    }
}

mod given_a_subagents_meta_file {
    use super::*;

    #[test]
    fn when_it_names_a_type_then_that_type_is_kept_and_otherwise_none() {
        let rows = [
            (AgentType::Named("Explore".to_owned()), Some("Explore")),
            (AgentType::Unnamed, None),
            (AgentType::NoMeta, None),
            (AgentType::Malformed, None),
            (
                AgentType::Unread(std::io::ErrorKind::PermissionDenied),
                None,
            ),
        ];

        for (read, name) in rows {
            assert_eq!(agent_type(&read).as_deref(), name, "{read:?}");
        }
    }
}

mod given_subagents_to_group {
    use super::*;

    fn agent(name: Option<&str>, contexts: &[u64]) -> Transcript {
        Transcript {
            thread: Thread::Subagent,
            agent_type: name.map(str::to_owned),
            ..reading(contexts)
        }
    }

    #[test]
    fn when_grouped_then_a_type_sums_its_agents_and_means_round_half_up() {
        let transcripts = [
            agent(Some("Explore"), &[10, 30]),
            agent(Some("Explore"), &[21]),
            reading(&[99]),
        ];

        let section = subagent_section(&transcripts);

        let explore = section.by_type.get(&Some("Explore".to_owned())).unwrap();
        assert_eq!(
            *explore,
            Agents {
                agents: 2,
                nanodollars: 12_200,
                calls: 3,
                starting_context: 31,
                peak_context: 51,
            }
        );
        assert_eq!(explore.mean(explore.starting_context), 16);
        assert_eq!(explore.mean(explore.calls), 2);
        assert_eq!(section.by_type.len(), 1);
    }

    #[test]
    fn when_a_subagents_type_is_unknown_then_it_groups_under_none() {
        let section = subagent_section(&[agent(None, &[5])]);

        assert_eq!(
            section.by_type.get(&None).map(|agents| agents.agents),
            Some(1)
        );
    }
}

mod given_a_bash_command_line {
    use super::*;

    #[test]
    fn when_its_program_is_named_then_a_leading_cd_and_variable_assignments_are_passed() {
        let rows = [
            ("git status", Some("git")),
            ("  cd /home/p && just check", Some("just")),
            ("cd /home/p; rg foo", Some("rg")),
            ("S=/tmp/scratch; jq . \"$S/a.json\"", Some("jq")),
            ("S=/tmp/scratch\njq . \"$S/a.json\"", Some("jq")),
            ("cd /home/p\ncargo test", Some("cargo")),
            ("# the newest first\nls -t", Some("ls")),
            ("S=/tmp/scratch", None),
            ("FOO=1 BAR=2 cargo test", Some("cargo")),
            ("for f in a b; do echo $f; done", Some("for")),
            ("1>&2 echo", Some("1>&2")),
            ("", None),
        ];

        for (command, name) in rows {
            assert_eq!(program(command).as_deref(), name, "{command}");
        }
    }
}

mod given_a_user_record {
    use super::*;

    #[test]
    fn when_its_text_is_classed_then_typed_text_and_a_shell_command_alone_count_as_typed() {
        let rows = [
            ("Base directory for this skill: /x", TextClass::SkillBody),
            (
                "<command-message>x</command-message><command-name>/x</command-name>",
                TextClass::SlashCommand,
            ),
            (
                "<system-reminder>x</system-reminder>",
                TextClass::HarnessText,
            ),
            ("<task-notification>x", TextClass::HarnessText),
            ("<local-command-stdout>x", TextClass::HarnessText),
            ("[Request interrupted by user]", TextClass::HarnessText),
            ("<bash-stdout>x</bash-stdout>", TextClass::HarnessText),
            ("<bash-input>ls</bash-input>", TextClass::UserTyped),
            ("please continue", TextClass::UserTyped),
        ];

        for (text, expected) in rows {
            assert_eq!(text_class(&class_of(text)), expected, "{text}");
        }
    }

    #[test]
    fn when_a_tool_results_content_is_measured_then_each_part_counts_by_its_type() {
        let parts = [
            ResultPart::Text("héllo".to_owned()),
            ResultPart::Image,
            ResultPart::Other(json!({ "type": "other" })),
        ];

        let other = json!({ "type": "other" }).to_string().chars().count();
        let expected = 5_u64
            .checked_add(IMAGE_CHARACTERS)
            .and_then(|sum| sum.checked_add(u64::try_from(other).unwrap()))
            .unwrap();
        assert_eq!(content_characters(&parts), expected);
        assert_eq!(content_characters(&[]), 0);
    }

    #[test]
    fn when_read_then_its_tool_results_and_text_are_its_items() {
        let line = json!({
            "type": "user",
            "sessionId": SESSION,
            "timestamp": "2026-10-30T10:00:00Z",
            "message": { "content": [
                { "type": "tool_result", "tool_use_id": "t1", "content": "four" },
                { "type": "text", "text": "hi" }
            ] }
        })
        .to_string();

        assert_eq!(
            read_line(&line),
            Line::Added {
                timestamp: instant("2026-10-30T10:00:00Z"),
                items: vec![
                    Item::ToolResult(ToolResult {
                        tool_use_id: "t1".to_owned(),
                        is_error: false,
                        parts: vec![ResultPart::Text("four".to_owned())],
                        persisted_output: None,
                    }),
                    Item::Text {
                        class: TextClass::UserTyped,
                        characters: 2,
                    },
                ],
                prompt: Some(Prompt::Other),
            }
        );
    }
}

mod given_items_carried_in_a_context {
    use super::*;
    use claude_code_transcript::calls::CALLS_AWAITING_MAX;

    /// An assistant record of call `id` at `at` by `model`, calling tool `t1` where `bash`
    /// names a command.
    fn call_line(id: &str, at: &str, model: &str, bash: Option<&str>) -> String {
        let content = match bash {
            Some(command) => {
                json!([{ "type": "tool_use", "id": "t1", "name": "Bash", "input": { "command": command } }])
            }
            None => json!([]),
        };
        json!({
            "type": "assistant",
            "sessionId": SESSION,
            "timestamp": at,
            "message": { "id": id, "model": model, "content": content, "usage": { "output_tokens": 10 } }
        })
        .to_string()
    }

    fn result_line(at: &str, characters: usize) -> String {
        json!({
            "type": "user",
            "sessionId": SESSION,
            "timestamp": at,
            "message": { "content": [{ "type": "tool_result", "tool_use_id": "t1", "content": "x".repeat(characters) }] }
        })
        .to_string()
    }

    fn transcript(lines: &[String]) -> Transcript {
        let mut fold = Fold::new(Range::default());
        for line in lines {
            fold.take(read_line(line));
        }
        fold.finish("s1".to_owned(), Thread::Main)
    }

    /// An assistant record of call `m<index>` on 2026-10-29, calling Read under the tool id
    /// `p<index>`.
    fn read_call_line(index: usize) -> String {
        json!({
            "type": "assistant",
            "sessionId": SESSION,
            "timestamp": "2026-10-29T10:00:00Z",
            "message": {
                "id": format!("m{index}"),
                "model": "claude-opus-5-5",
                "content": [{ "type": "tool_use", "id": format!("p{index}"), "name": "Read", "input": {} }],
                "usage": { "output_tokens": 10 }
            }
        })
        .to_string()
    }

    /// The result of the tool call `p<index>` on 2026-10-29.
    fn read_result_line(index: usize) -> String {
        json!({
            "type": "user",
            "sessionId": SESSION,
            "timestamp": "2026-10-29T10:00:01Z",
            "message": { "content": [{ "type": "tool_result", "tool_use_id": format!("p{index}"), "content": "x" }] }
        })
        .to_string()
    }

    /// A Bash call of `git log` on 2026-10-30 returning 400 characters, then a later call.
    fn bash_exchange() -> [String; 3] {
        [
            call_line(
                "a",
                "2026-10-30T10:00:00Z",
                "claude-opus-5-5",
                Some("git log"),
            ),
            result_line("2026-10-30T10:00:01Z", 400),
            call_line("b", "2026-10-30T10:01:00Z", "claude-opus-5-5", None),
        ]
    }

    #[test]
    fn when_an_item_is_carried_then_each_later_call_re_reads_it_at_its_own_rate() {
        let lines = [
            call_line(
                "a",
                "2026-10-30T10:00:00Z",
                "claude-opus-5-5",
                Some("git log"),
            ),
            result_line("2026-10-30T10:00:01Z", 400),
            call_line("b", "2026-10-30T10:01:00Z", "claude-opus-5-5", None),
            call_line("c", "2026-10-30T10:02:00Z", "claude-fable-5-1", None),
        ];

        let carriage = transcript(&lines).carriage;

        let bash = carriage.tools.get("Bash").unwrap();
        assert_eq!(bash.tokens(), 100);
        assert_eq!(bash.nanodollars(), 45_000);
        assert_eq!(carriage.commands.get("git"), Some(bash));
    }

    #[test]
    fn when_output_is_carried_then_the_calls_after_it_alone_re_read_it() {
        let lines = [
            call_line("a", "2026-10-30T10:00:00Z", "claude-opus-5-5", None),
            call_line("b", "2026-10-30T10:01:00Z", "claude-opus-5-5", None),
        ];

        let output = transcript(&lines).carriage.output;

        assert_eq!(output.tokens, 20);
        assert_eq!(output.nanodollars, 2_000);
    }

    #[test]
    fn when_a_result_names_no_call_the_transcript_made_then_it_is_left_out() {
        let lines = [
            result_line("2026-10-30T10:00:01Z", 400),
            call_line("b", "2026-10-30T10:01:00Z", "claude-opus-5-5", None),
        ];

        assert!(transcript(&lines).carriage.tools.is_empty());
    }

    #[test]
    fn when_a_calls_result_is_written_twice_then_the_second_is_left_out() {
        let [call, result, later] = bash_exchange();
        let lines = [call, result.clone(), result, later];

        let carriage = transcript(&lines).carriage;

        assert_eq!(carriage.tools.get("Bash").unwrap().tokens(), 100);
    }

    #[test]
    fn when_results_fall_before_the_range_then_their_calls_await_no_longer() {
        let mut lines = Vec::new();
        for index in 0..CALLS_AWAITING_MAX {
            lines.push(read_call_line(index));
            lines.push(read_result_line(index));
        }
        for line in bash_exchange() {
            lines.push(line);
        }
        let since = range(Bounds {
            since: Some(Bound::Date(date(2026, 10, 30))),
            until: None,
        });

        let carriage = folded_lines(&lines, since).carriage;

        assert_eq!(carriage.tools.get("Bash").unwrap().tokens(), 100);
    }

    #[test]
    fn when_more_calls_await_than_the_pairings_bound_then_a_later_calls_result_is_left_out() {
        let mut lines = Vec::new();
        for index in 0..CALLS_AWAITING_MAX {
            lines.push(read_call_line(index));
        }
        for line in bash_exchange() {
            lines.push(line);
        }

        let carriage = transcript(&lines).carriage;

        assert_eq!(carriage.tools.get("Bash"), None);
    }
}

const RESTART_COMMANDS: &str = "/resume-work /team:resume-work";
const RESTART_PROMPT: &str =
    "<command-message>resume-work</command-message>\n<command-name>/resume-work</command-name>";
const CLEAR_PROMPT: &str = "<command-name>/clear</command-name>\n            <command-message>clear</command-message>\n            <command-args></command-args>";

/// A user record at `at` whose content is the text `text`.
fn prompt_line(at: &str, text: &str) -> String {
    json!({ "type": "user", "sessionId": SESSION, "timestamp": at, "message": { "content": text } })
        .to_string()
}

/// An Opus 5.5 call `id` at `at` reading `cache_read` tokens from the cache.
fn reading_line(id: &'static str, at: &'static str, cache_read: u64) -> String {
    record(&Fixture {
        id,
        at,
        model: "claude-opus-5-5",
        usage: Usage {
            cache_read,
            ..Usage::default()
        },
    })
}

fn harness_line(at: &str, text: &str) -> String {
    json!({ "type": "user", "sessionId": SESSION, "timestamp": at, "isMeta": true, "message": { "content": text } })
        .to_string()
}

/// A compaction boundary at `at`.
fn compaction_line(at: &str) -> String {
    json!({ "type": "system", "subtype": "compact_boundary", "sessionId": SESSION, "timestamp": at })
        .to_string()
}

/// The main thread of session `s1` folded from `lines`, in order, over `range`.
fn folded_lines(lines: &[String], range: Range) -> Transcript {
    let mut fold = Fold::new(range);
    for line in lines {
        fold.take(read_line(line));
    }
    fold.finish("s1".to_owned(), Thread::Main)
}

fn restarted(range: Range) -> Transcript {
    let lines = [
        prompt_line("2026-10-30T09:00:00Z", RESTART_PROMPT),
        reading_line("p1", "2026-10-30T09:00:01Z", 50_000),
        reading_line("p2", "2026-10-30T09:00:02Z", 80_000),
        prompt_line("2026-10-30T09:01:00Z", "go on"),
        reading_line("p3", "2026-10-30T09:01:01Z", 81_000),
    ];
    folded_lines(&lines, range)
}

fn restart_commands() -> RestartCommands {
    RestartCommands::read(RESTART_COMMANDS).commands
}

fn section(transcripts: &[Transcript], cap: Option<u64>) -> CapSection {
    cap_section(CapInput {
        transcripts,
        cap,
        restart_commands: &restart_commands(),
    })
}

mod given_a_user_records_prompt {
    use super::*;

    fn text(text: &str) -> UserBlock {
        UserBlock::Text {
            text: text.to_owned(),
            class: class_of(text),
        }
    }

    #[test]
    fn when_read_then_a_typed_text_or_slash_command_opens_a_turn_and_the_command_is_named() {
        let result = UserBlock::ToolResult(ToolResult {
            tool_use_id: "t1".to_owned(),
            is_error: false,
            parts: vec![ResultPart::Text("x".to_owned())],
            persisted_output: None,
        });
        let rows = [
            (
                text(RESTART_PROMPT),
                Some(Prompt::SlashCommand("/resume-work".to_owned())),
            ),
            (
                text(CLEAR_PROMPT),
                Some(Prompt::SlashCommand("/clear".to_owned())),
            ),
            (
                text("<command-message>x</command-message><command-name>/x</command-name>"),
                Some(Prompt::SlashCommand("/x".to_owned())),
            ),
            (text("<command-name>/unended"), Some(Prompt::Other)),
            (
                text("<command-name>/x</command-name>\n<command-args>now</command-args>"),
                Some(Prompt::SlashCommand("/x".to_owned())),
            ),
            (text("please continue"), Some(Prompt::Other)),
            (text("<bash-input>ls</bash-input>"), Some(Prompt::Other)),
            (text("<system-reminder>x</system-reminder>"), None),
            (text("[Request interrupted by user]"), None),
            (text("Base directory for this skill: /x"), None),
            (result, None),
        ];

        for (block, expected) in rows {
            let blocks = [block];
            assert_eq!(prompt(&blocks), expected, "{blocks:?}");
        }
    }
}

mod given_a_system_record {
    use super::*;

    #[test]
    fn when_it_marks_a_compaction_boundary_then_its_time_is_read() {
        assert_eq!(
            read_line(&compaction_line("2026-10-30T10:00:00Z")),
            Line::Compaction {
                timestamp: instant("2026-10-30T10:00:00Z"),
            }
        );
    }

    #[test]
    fn when_it_marks_anything_else_then_it_is_skipped() {
        let line = json!({ "type": "system", "subtype": "api_error", "timestamp": "2026-10-30T10:00:00Z" })
            .to_string();

        assert_eq!(read_line(&line), Line::Other);
    }
}

mod given_a_transcripts_prompts {
    use super::*;

    #[test]
    fn when_folded_then_the_first_opens_a_turn_running_up_to_the_second() {
        let transcript = restarted(Range::default());

        assert_eq!(
            transcript.opening,
            Some(Opening {
                prompt: Prompt::SlashCommand("/resume-work".to_owned()),
                turn: Turn {
                    start: instant("2026-10-30T09:00:00Z"),
                    end: Some(instant("2026-10-30T09:01:00Z")),
                },
            })
        );
    }

    #[test]
    fn when_it_opens_on_a_clear_then_the_prompt_after_it_opens_the_turn() {
        let lines = [
            prompt_line("2026-10-30T08:59:00Z", CLEAR_PROMPT),
            prompt_line("2026-10-30T09:00:00Z", RESTART_PROMPT),
            reading_line("p1", "2026-10-30T09:00:01Z", 80_000),
            prompt_line("2026-10-30T09:01:00Z", "go on"),
        ];

        assert_eq!(
            folded_lines(&lines, Range::default()).opening,
            Some(Opening {
                prompt: Prompt::SlashCommand("/resume-work".to_owned()),
                turn: Turn {
                    start: instant("2026-10-30T09:00:00Z"),
                    end: Some(instant("2026-10-30T09:01:00Z")),
                },
            })
        );
    }

    #[test]
    fn when_the_harness_writes_text_around_a_command_then_the_text_opens_and_ends_no_turn() {
        let lines = [
            harness_line("2026-10-30T08:59:00Z", "Another session sent a message."),
            prompt_line("2026-10-30T09:00:00Z", RESTART_PROMPT),
            harness_line("2026-10-30T09:00:00Z", "Read the notes and resume."),
            reading_line("p1", "2026-10-30T09:00:01Z", 80_000),
            prompt_line("2026-10-30T09:01:00Z", "go on"),
        ];

        assert_eq!(
            folded_lines(&lines, Range::default()).opening,
            Some(Opening {
                prompt: Prompt::SlashCommand("/resume-work".to_owned()),
                turn: Turn {
                    start: instant("2026-10-30T09:00:00Z"),
                    end: Some(instant("2026-10-30T09:01:00Z")),
                },
            })
        );
    }
}

mod given_a_context_cap {
    use super::*;

    const CAP_TOKENS: u64 = 180_000;
    const RESTARTED_INPUT_SIDE_NANODOLLARS: u128 = 42_200_000;

    fn ran(transcripts: &[Transcript]) -> Outcome {
        match section(transcripts, Some(CAP_TOKENS)).simulation {
            Simulation::Ran(outcome) => outcome,
            other => panic!("the simulation ran: {other:?}"),
        }
    }

    #[test]
    fn when_no_cap_is_given_then_the_restart_turns_are_measured_and_nothing_is_simulated() {
        let section = section(&[restarted(Range::default())], None);

        assert_eq!(
            section,
            CapSection {
                restart_commands: restart_commands(),
                restart_turns: Some(RestartTurns {
                    turns: 1,
                    median_nanodollars: 26_000_000,
                    median_context: 80_000,
                }),
                simulation: Simulation::NoCap,
            }
        );
    }

    #[test]
    fn when_a_session_opens_then_its_turn_counts_where_its_first_prompt_runs_a_named_command() {
        let other = "<command-name>/other</command-name>";
        let longer = "<command-name>/resume-work-later</command-name>";
        let second = "<command-name>/team:resume-work</command-name>";
        let rows: [(&[&str], Option<u64>); 9] = [
            (&[RESTART_PROMPT], Some(1)),
            (&[second], Some(1)),
            (&[CLEAR_PROMPT, RESTART_PROMPT], Some(1)),
            (&[CLEAR_PROMPT, "hello"], None),
            (&[CLEAR_PROMPT, "hello", RESTART_PROMPT], None),
            (&["hello", RESTART_PROMPT], None),
            (&[other, RESTART_PROMPT], None),
            (&[longer], None),
            (&[CLEAR_PROMPT], None),
        ];

        for (prompts, expected) in rows {
            let mut lines: Vec<String> = prompts
                .iter()
                .map(|text| prompt_line("2026-10-30T09:00:00Z", text))
                .collect();
            lines.push(reading_line("p1", "2026-10-30T09:00:01Z", 80_000));
            let transcripts = [folded_lines(&lines, Range::default())];

            let section = section(&transcripts, None);

            let turns = section.restart_turns.map(|counted| counted.turns);
            assert_eq!(turns, expected, "{prompts:?}");
        }
    }

    #[test]
    fn when_a_subagent_opens_on_a_named_command_then_its_turn_is_left_out() {
        let subagent = Transcript {
            thread: Thread::Subagent,
            ..restarted(Range::default())
        };

        assert_eq!(section(&[subagent], None).restart_turns, None);
    }

    #[test]
    fn when_no_restart_turn_opens_a_session_then_no_restart_is_priced() {
        let section = section(&[reading(&[100_000, 200_000])], Some(CAP_TOKENS));

        assert_eq!(
            section.simulation,
            Simulation::NoRestartTurn { cap: CAP_TOKENS }
        );
    }

    #[test]
    fn when_the_restarted_session_began_before_the_range_then_its_turn_is_left_out() {
        let since = Bounds {
            since: Some(Bound::Instant(instant("2026-10-30T09:00:02Z"))),
            until: None,
        };

        let section = section(&[restarted(range(since))], None);

        assert_eq!(section.restart_turns, None);
    }

    #[test]
    fn when_the_cap_is_at_or_below_the_context_a_restart_turn_ends_at_then_no_restart_is_priced() {
        let section = section(&[restarted(Range::default())], Some(80_000));

        assert_eq!(
            section.simulation,
            Simulation::CapAtOrBelowRestart { cap: 80_000 }
        );
    }

    #[test]
    fn when_a_call_would_pass_the_cap_then_the_session_restarts_and_later_calls_keep_the_growth_since()
     {
        let transcripts = [
            restarted(Range::default()),
            reading(&[100_000, 150_000, 200_000, 250_000]),
        ];

        assert_eq!(
            ran(&transcripts),
            Outcome {
                cap: CAP_TOKENS,
                sessions: 2,
                sessions_restarted: 1,
                restarts: 1,
                as_run: RESTARTED_INPUT_SIDE_NANODOLLARS + 140_000_000,
                simulated: RESTARTED_INPUT_SIDE_NANODOLLARS + 112_000_000,
                restart_cost: 26_000_000,
            }
        );
    }

    #[test]
    fn when_a_restart_would_not_shrink_the_call_then_none_is_made() {
        let outcome = ran(&[restarted(Range::default()), reading(&[50_000, 300_000])]);

        assert_eq!(outcome.restarts, 0);
        assert_eq!(outcome.simulated, outcome.as_run);
    }

    #[test]
    fn when_a_drop_is_taken_then_it_comes_out_of_the_cache_read_and_then_the_writes() {
        // The 200k call reads 30k and writes 170k; the 70k drop takes the read and 40k of
        // the write, leaving 130k written at $8 per million.
        let rebuild = Fixture {
            id: "c",
            at: "2026-10-30T10:02:00Z",
            model: "claude-opus-5-5",
            usage: Usage {
                cache_read: 30_000,
                cache_write_1h: 170_000,
                ..Usage::default()
            },
        };
        let lines = [
            reading_line("a", "2026-10-30T10:00:00Z", 100_000),
            reading_line("b", "2026-10-30T10:01:00Z", 150_000),
            record(&rebuild),
        ];

        let outcome = ran(&[
            restarted(Range::default()),
            folded_lines(&lines, Range::default()),
        ]);

        assert_eq!(
            outcome.simulated,
            RESTARTED_INPUT_SIDE_NANODOLLARS + 50_000_000 + 1_040_000_000
        );
    }

    #[test]
    fn when_a_later_call_sends_less_than_the_drop_leaves_then_it_keeps_the_context_a_restart_leaves()
     {
        let outcome = ran(&[
            restarted(Range::default()),
            reading(&[100_000, 150_000, 200_000, 120_000]),
        ]);

        assert_eq!(
            outcome.simulated,
            RESTARTED_INPUT_SIDE_NANODOLLARS + 92_000_000
        );
    }

    #[test]
    fn when_a_compaction_boundary_falls_then_the_calls_after_it_carry_no_drop() {
        // The restart before the 200k call drops 70k; after the boundary the 100k and 150k
        // calls send what they sent.
        let lines = [
            reading_line("a", "2026-10-30T10:00:00Z", 100_000),
            reading_line("b", "2026-10-30T10:01:00Z", 150_000),
            reading_line("c", "2026-10-30T10:02:00Z", 200_000),
            compaction_line("2026-10-30T10:02:30Z"),
            reading_line("d", "2026-10-30T10:03:00Z", 100_000),
            reading_line("e", "2026-10-30T10:04:00Z", 150_000),
        ];

        let outcome = ran(&[
            restarted(Range::default()),
            folded_lines(&lines, Range::default()),
        ]);

        assert_eq!(outcome.restarts, 1);
        assert_eq!(
            outcome.simulated,
            RESTARTED_INPUT_SIDE_NANODOLLARS + 126_000_000
        );
    }

    #[test]
    fn when_rendered_then_the_text_ends_on_the_simulation_and_the_json_carries_it() {
        let transcripts = [
            restarted(Range::default()),
            reading(&[100_000, 150_000, 200_000, 250_000]),
        ];
        let report = Report::of(Gathered {
            range: Range::default(),
            selection: &Selection::default(),
            transcripts: &transcripts,
            unread: 0,
            cap: Some(CAP_TOKENS),
            restart_commands: &restart_commands(),
            by: None,
            zone: &zone(),
        });

        let text = to_text(&report, &zone());
        let value: serde_json::Value = serde_json::from_str(&to_json(&report)).unwrap();

        assert!(
            text.ends_with(
                "
Context cap at 180,000 tokens: each main session restarts before a call would pass it.
  Restart turns opening a main session: 1, a median of $0.03 each, ending at a median of 80,000 tokens.
  Restarts: 1, in 1 of 2 sessions, at $0.03.

Main-thread input side under the cap
  as run                            $0.18
  as simulated, restarts included   $0.18
  saved, at most                    $0.00   1.1%
"
            ),
            "{text}"
        );
        assert_eq!(value["cap"]["outcome"], json!("simulated"));
        assert_eq!(value["cap"]["simulated"]["saved_at_most_usd"], json!(0.002));
        assert_eq!(value["cap"]["restart_turns"]["turns"], json!(1));
        assert_eq!(
            value["cap"]["restart_commands"],
            json!(["/resume-work", "/team:resume-work"])
        );
    }

    #[test]
    fn when_rendered_with_no_command_named_then_the_section_says_so_and_prices_no_restart() {
        let transcripts = [restarted(Range::default())];
        let rows = [
            (
                None,
                "Context cap: none given; `--cap <tokens>` simulates restarting each main session before a call would pass it.",
                "no_cap_given",
            ),
            (
                Some(CAP_TOKENS),
                "Context cap at 180,000 tokens: nothing is simulated.",
                "no_restart_command",
            ),
        ];

        for (cap, heading, outcome) in rows {
            let report = Report::of(Gathered {
                range: Range::default(),
                selection: &Selection::default(),
                transcripts: &transcripts,
                unread: 0,
                cap,
                restart_commands: &RestartCommands::default(),
                by: None,
                zone: &zone(),
            });

            let text = to_text(&report, &zone());
            let value: serde_json::Value = serde_json::from_str(&to_json(&report)).unwrap();

            let ending = format!(
                "\n{heading}\n  `METER_RESTART_COMMANDS` names no restart command, so no restart is priced.\n"
            );
            assert!(text.ends_with(&ending), "{text}");
            assert_eq!(
                value["cap"],
                json!({
                    "thread": "main",
                    "cap_tokens": cap,
                    "outcome": outcome,
                    "restart_commands": [],
                    "restart_turns": null,
                    "simulated": null,
                })
            );
        }
    }

    #[test]
    fn when_rendered_with_no_session_opening_on_a_named_command_then_the_text_says_none_did() {
        let transcripts = [reading(&[100_000])];
        let report = Report::of(Gathered {
            range: Range::default(),
            selection: &Selection::default(),
            transcripts: &transcripts,
            unread: 0,
            cap: Some(CAP_TOKENS),
            restart_commands: &restart_commands(),
            by: None,
            zone: &zone(),
        });

        let text = to_text(&report, &zone());

        let ending = "\nContext cap at 180,000 tokens: no restart is priced without a restart turn.\n  No restart turn opens a main session in the range.\n";
        assert!(text.ends_with(ending), "{text}");
    }
}

mod given_a_cap_outcome {
    use super::*;

    /// A cap the comparison does not read.
    const CAP_TOKENS: u64 = 1;

    #[test]
    fn when_compared_then_the_simulated_side_and_the_restarts_together_save_or_add() {
        let rows = [
            (50, Difference::Saved(30)),
            (90, Difference::Added(10)),
            (80, Difference::Saved(0)),
        ];

        for (simulated, expected) in rows {
            let outcome = Outcome {
                cap: CAP_TOKENS,
                sessions: 1,
                sessions_restarted: 1,
                restarts: 1,
                as_run: 100,
                simulated,
                restart_cost: 20,
            };
            assert_eq!(outcome.difference(), expected, "{simulated}");
        }
    }
}

mod given_main_sessions_whose_context_grows {
    use super::*;

    const MINUTE_MILLISECONDS: u64 = 1_000 * 60;

    fn call_line(id: &'static str, at: &'static str, usage: Usage) -> String {
        record(&Fixture {
            id,
            at,
            model: "claude-opus-5-5",
            usage,
        })
    }

    fn model_line(id: &'static str, at: &'static str, model: &'static str) -> String {
        record(&Fixture {
            id,
            at,
            model,
            usage: Usage::default(),
        })
    }

    fn tool_line(id: &str, at: &str, command: &str) -> String {
        json!({
            "type": "assistant",
            "sessionId": SESSION,
            "timestamp": at,
            "message": {
                "id": format!("m-{id}"),
                "model": "claude-opus-5-5",
                "content": [{ "type": "tool_use", "id": id, "name": "Bash", "input": { "command": command } }],
                "usage": { "output_tokens": 10 }
            }
        })
        .to_string()
    }

    fn result_line(id: &str, at: &str, content: &serde_json::Value) -> String {
        json!({
            "type": "user",
            "sessionId": SESSION,
            "timestamp": at,
            "message": { "content": [{ "type": "tool_result", "tool_use_id": id, "content": content }] }
        })
        .to_string()
    }

    fn grown(transcripts: &[Transcript], by: Option<Grouping>) -> GrowthSection {
        growth_section(GrowthInput {
            transcripts,
            by,
            zone: &zone(),
        })
    }

    fn growth_of(lines: &[String]) -> Growth {
        let transcript = folded_lines(lines, Range::default());
        grown(&[transcript], None).all
    }

    fn results_of(lines: &[String]) -> Results {
        let growth = growth_of(lines);
        let source = Source {
            tool: "Bash".to_owned(),
            program: Some("cat".to_owned()),
        };
        *growth.results.get(&source).unwrap()
    }

    #[test]
    fn when_a_call_follows_another_then_its_growth_past_the_others_output_is_input() {
        let before = Usage {
            cache_read: 50_000,
            output: 1_000,
            ..Usage::default()
        };
        let after = Usage {
            cache_read: 54_000,
            output: 700,
            ..Usage::default()
        };

        let growth = growth_of(&[
            call_line("a", "2026-10-30T10:00:00Z", before),
            call_line("b", "2026-10-30T10:01:00Z", after),
        ]);

        assert_eq!(growth.starting_tokens, 50_000);
        assert_eq!(growth.output_tokens, 1_000);
        assert_eq!(growth.other_tokens, 3_000);
        assert_eq!(growth.tokens_per_call(), Some(4_000));
    }

    #[test]
    fn when_the_context_shrinks_then_the_call_adds_nothing() {
        let growth = growth_of(&[
            reading_line("a", "2026-10-30T10:00:00Z", 50_000),
            reading_line("b", "2026-10-30T10:01:00Z", 40_000),
            reading_line("c", "2026-10-30T10:02:00Z", 42_000),
        ]);

        assert_eq!(growth.grown_tokens(), 2_000);
        assert_eq!(growth.tokens_per_call(), Some(1_000));
    }

    #[test]
    fn when_a_result_arrives_between_calls_then_it_takes_its_estimate_of_the_growth() {
        let growth = growth_of(&[
            tool_line("t1", "2026-10-30T10:00:00Z", "cat a"),
            result_line("t1", "2026-10-30T10:00:01Z", &json!("x".repeat(1_000))),
            reading_line("b", "2026-10-30T10:01:00Z", 510),
        ]);

        assert_eq!(growth.output_tokens, 10);
        assert_eq!(growth.result_tokens, 400);
        assert_eq!(growth.other_tokens, 100);
    }

    #[test]
    fn when_a_results_estimate_passes_the_growth_then_it_takes_no_more_than_the_growth() {
        let growth = growth_of(&[
            tool_line("t1", "2026-10-30T10:00:00Z", "cat a"),
            result_line("t1", "2026-10-30T10:00:01Z", &json!("x".repeat(1_000))),
            reading_line("b", "2026-10-30T10:01:00Z", 310),
        ]);

        assert_eq!(growth.result_tokens, 300);
        assert_eq!(growth.other_tokens, 0);
    }

    #[test]
    fn when_a_session_holds_many_prompts_then_every_one_answered_counts() {
        let mut lines = Vec::new();
        let turns = [
            ("a", "2026-10-30T10:00:00Z", "2026-10-30T10:00:01Z"),
            ("b", "2026-10-30T10:01:00Z", "2026-10-30T10:01:01Z"),
            ("c", "2026-10-30T10:02:00Z", "2026-10-30T10:02:01Z"),
            ("d", "2026-10-30T10:03:00Z", "2026-10-30T10:03:01Z"),
            ("e", "2026-10-30T10:04:00Z", "2026-10-30T10:04:01Z"),
        ];
        for (id, prompted, answered) in turns {
            lines.push(prompt_line(prompted, "go on"));
            lines.push(reading_line(id, answered, 50_000));
        }

        assert_eq!(growth_of(&lines).prompts, 5);
    }

    #[test]
    fn when_a_gap_passes_five_minutes_then_five_of_them_are_active() {
        let growth = growth_of(&[
            reading_line("a", "2026-10-30T10:00:00Z", 50_000),
            reading_line("b", "2026-10-30T10:01:00Z", 51_000),
            reading_line("c", "2026-10-30T11:01:00Z", 56_000),
        ]);

        assert_eq!(growth.active_milliseconds, 6 * MINUTE_MILLISECONDS);
        assert_eq!(growth.tokens_per_active_hour(), Some(60_000));
    }

    #[test]
    fn when_a_session_holds_no_prompt_then_its_growth_is_left_out_of_the_growth_per_prompt() {
        let prompted = folded_lines(
            &[
                prompt_line("2026-10-30T09:59:59Z", "begin"),
                reading_line("a", "2026-10-30T10:00:00Z", 50_000),
                reading_line("b", "2026-10-30T10:01:00Z", 51_000),
            ],
            Range::default(),
        );
        let unprompted = folded_lines(
            &[
                reading_line("c", "2026-10-30T10:00:00Z", 50_000),
                reading_line("d", "2026-10-30T10:01:00Z", 90_000),
            ],
            Range::default(),
        );

        let growth = grown(&[prompted, unprompted], None).all;

        assert_eq!(growth.tokens_per_prompt(), Some(1_000));
        assert_eq!(growth.tokens_per_call(), Some(20_500));
    }

    #[test]
    fn when_a_rate_falls_between_two_tokens_then_it_rounds_half_up() {
        let growth = growth_of(&[
            reading_line("a", "2026-10-30T10:00:00Z", 50_000),
            reading_line("b", "2026-10-30T10:01:00Z", 50_003),
            reading_line("c", "2026-10-30T10:02:00Z", 50_003),
        ]);

        assert_eq!(growth.tokens_per_call(), Some(2));
    }

    #[test]
    fn when_a_session_is_one_call_then_it_has_no_rate_of_growth() {
        let growth = growth_of(&[reading_line("a", "2026-10-30T10:00:00Z", 50_000)]);

        assert_eq!(growth.sessions, 1);
        assert_eq!(growth.tokens_per_call(), None);
        assert_eq!(growth.tokens_per_prompt(), None);
        assert_eq!(growth.tokens_per_active_hour(), None);
    }

    #[test]
    fn when_prompts_are_counted_then_one_that_no_call_answers_is_left_out() {
        let growth = growth_of(&[
            prompt_line("2026-10-30T10:00:00Z", CLEAR_PROMPT),
            prompt_line("2026-10-30T10:00:01Z", "begin"),
            reading_line("a", "2026-10-30T10:00:02Z", 50_000),
            reading_line("b", "2026-10-30T10:01:00Z", 51_000),
            prompt_line("2026-10-30T10:02:00Z", "go on"),
            reading_line("c", "2026-10-30T10:02:01Z", 52_000),
            prompt_line("2026-10-30T10:03:00Z", "stop"),
        ]);

        assert_eq!(growth.prompts, 2);
        assert_eq!(growth.tokens_per_prompt(), Some(1_000));
    }

    #[test]
    fn when_a_session_reaches_300k_then_its_way_there_is_kept() {
        let growth = growth_of(&[
            prompt_line("2026-10-30T09:59:59Z", "begin"),
            reading_line("a", "2026-10-30T10:00:00Z", 299_999),
            prompt_line("2026-10-30T10:19:59Z", "go on"),
            reading_line("b", "2026-10-30T10:20:00Z", 300_000),
            reading_line("c", "2026-10-30T10:21:00Z", 310_000),
        ]);

        assert_eq!(
            growth.reached,
            [Progress {
                calls: 2,
                prompts: 2,
                active_milliseconds: 5 * MINUTE_MILLISECONDS,
                elapsed_milliseconds: 20 * MINUTE_MILLISECONDS,
            }]
        );
    }

    #[test]
    fn when_a_session_compacts_then_it_is_measured_up_to_the_boundary() {
        let text = json!("x".repeat(100));
        let growth = growth_of(&[
            tool_line("t1", "2026-10-30T10:00:00Z", "cat a"),
            result_line("t1", "2026-10-30T10:00:01Z", &text),
            tool_line("t2", "2026-10-30T10:01:00Z", "cat b"),
            compaction_line("2026-10-30T10:01:30Z"),
            result_line("t2", "2026-10-30T10:01:31Z", &text),
            reading_line("c", "2026-10-30T10:02:00Z", 400_000),
        ]);

        assert_eq!(growth.calls_after_first, 1);
        assert_eq!(growth.reached, []);
        let results: u64 = growth.results.values().map(|results| results.results).sum();
        assert_eq!(results, 1);
    }

    #[test]
    fn when_a_transcript_opens_on_a_compaction_then_its_calls_are_measured() {
        let growth = growth_of(&[
            compaction_line("2026-10-30T09:59:00Z"),
            reading_line("a", "2026-10-30T10:00:00Z", 50_000),
            reading_line("b", "2026-10-30T10:01:00Z", 51_000),
        ]);

        assert_eq!(growth.grown_tokens(), 1_000);
    }

    #[test]
    fn when_a_session_began_before_the_range_or_is_a_subagents_then_it_is_left_out() {
        let lines = [
            reading_line("a", "2026-10-29T10:00:00Z", 50_000),
            reading_line("b", "2026-10-30T10:01:00Z", 51_000),
        ];
        let since = range(Bounds {
            since: Some(Bound::Date(date(2026, 10, 30))),
            until: None,
        });
        let begun_before = folded_lines(&lines, since);
        let subagent = Transcript {
            thread: Thread::Subagent,
            ..folded_lines(&lines, Range::default())
        };

        let section = grown(&[begun_before, subagent], Some(Grouping::Week));

        assert_eq!(section.all, Growth::default());
        assert!(section.groups.is_empty());
    }

    #[test]
    fn when_a_result_passes_20k_characters_then_it_is_oversized() {
        let results = results_of(&[
            tool_line("t1", "2026-10-30T10:00:00Z", "cat a"),
            result_line("t1", "2026-10-30T10:00:01Z", &json!("x".repeat(20_000))),
            tool_line("t2", "2026-10-30T10:01:00Z", "cat b"),
            result_line("t2", "2026-10-30T10:01:01Z", &json!("x".repeat(20_001))),
        ]);

        assert_eq!(results.results, 2);
        assert_eq!(results.characters, 40_001);
        assert_eq!(results.oversized, 1);
        assert_eq!(results.oversized_characters, 20_001);
    }

    #[test]
    fn when_a_result_holds_an_earlier_ones_text_then_it_is_repeated() {
        let results = results_of(&[
            tool_line("t1", "2026-10-30T10:00:00Z", "cat a"),
            result_line("t1", "2026-10-30T10:00:01Z", &json!("same")),
            tool_line("t2", "2026-10-30T10:01:00Z", "cat b"),
            result_line("t2", "2026-10-30T10:01:01Z", &json!("same")),
            tool_line("t3", "2026-10-30T10:02:00Z", "cat c"),
            result_line("t3", "2026-10-30T10:02:01Z", &json!("else")),
        ]);

        assert_eq!(results.repeated, 1);
        assert_eq!(results.repeated_characters, 4);
    }

    #[test]
    fn when_two_results_hold_images_then_neither_is_repeated() {
        let image = json!([{ "type": "image", "source": { "type": "base64", "data": "x" } }]);

        let results = results_of(&[
            tool_line("t1", "2026-10-30T10:00:00Z", "cat a"),
            result_line("t1", "2026-10-30T10:00:01Z", &image),
            tool_line("t2", "2026-10-30T10:01:00Z", "cat b"),
            result_line("t2", "2026-10-30T10:01:01Z", &image),
        ]);

        assert_eq!(results.results, 2);
        assert_eq!(results.repeated, 0);
    }

    #[test]
    fn when_split_by_week_then_a_session_falls_in_the_local_week_it_began() {
        let sunday = folded_lines(
            &[
                reading_line("a", "2026-12-21T06:59:59Z", 50_000),
                reading_line("b", "2026-12-23T10:00:00Z", 51_000),
            ],
            Range::default(),
        );
        let monday = folded_lines(
            &[reading_line("c", "2026-12-21T07:00:00Z", 50_000)],
            Range::default(),
        );

        let section = grown(&[monday, sunday], Some(Grouping::Week));

        let sessions: Vec<(String, u64)> = section
            .groups
            .iter()
            .map(|(group, growth)| (group.name(), growth.sessions))
            .collect();
        assert_eq!(
            sessions,
            [("2026-12-14".to_owned(), 1), ("2026-12-21".to_owned(), 1)]
        );
        assert_eq!(section.all.sessions, 2);
    }

    #[test]
    fn when_split_by_model_then_a_session_falls_to_the_model_most_of_its_calls_ran() {
        let session = folded_lines(
            &[
                model_line("a", "2026-10-30T10:00:00Z", "claude-opus-5-5"),
                model_line("b", "2026-10-30T10:01:00Z", "claude-fable-5-1"),
                model_line("c", "2026-10-30T10:02:00Z", "claude-fable-5-1"),
            ],
            Range::default(),
        );

        let section = grown(&[session], Some(Grouping::Model));

        let groups: Vec<&Group> = section.groups.keys().collect();
        assert_eq!(groups, [&Group::Model("claude-fable-5-1".to_owned())]);
    }

    fn two_sessions() -> [Transcript; 2] {
        let same = json!("y".repeat(10_000));
        let first = [
            prompt_line("2026-10-30T09:59:59Z", "begin"),
            tool_line("t1", "2026-10-30T10:00:00Z", "zcat a"),
            result_line("t1", "2026-10-30T10:00:01Z", &json!("x".repeat(40_000))),
            reading_line("b", "2026-10-30T10:10:00Z", 300_000),
            tool_line("t2", "2026-10-30T10:11:00Z", "git log"),
            result_line("t2", "2026-10-30T10:11:01Z", &same),
        ];
        let second = [
            prompt_line("2026-10-30T09:59:59Z", "begin"),
            tool_line("t1", "2026-10-30T10:00:00Z", "git log"),
            result_line("t1", "2026-10-30T10:00:01Z", &same),
            tool_line("t2", "2026-10-30T10:01:00Z", "git log"),
            result_line("t2", "2026-10-30T10:01:01Z", &same),
            reading_line("c", "2026-10-30T10:02:00Z", 100_000),
            reading_line("d", "2026-10-30T10:03:31Z", 300_000),
        ];
        [
            folded_lines(&first, Range::default()),
            folded_lines(&second, Range::default()),
        ]
    }

    #[test]
    fn when_rendered_then_each_group_and_the_whole_take_a_row_in_every_table() {
        let report = Report::of(Gathered {
            range: Range::default(),
            selection: &Selection::default(),
            transcripts: &two_sessions(),
            unread: 0,
            cap: None,
            restart_commands: &RestartCommands::default(),
            by: Some(Grouping::Week),
            zone: &zone(),
        });

        let text = to_text(&report, &zone());
        let value: serde_json::Value = serde_json::from_str(&to_json(&report)).unwrap();

        let whole = &value["growth"]["all"];
        assert_eq!(whole["output_tokens"], json!(20));
        assert_eq!(whole["tool_result_tokens"], json!(20_000));
        assert_eq!(whole["other_tokens"], json!(579_980));
        assert_eq!(whole["reached"]["calls"]["median"], json!(2));
        assert_eq!(value["growth"]["groups"][0]["growth"], *whole);
        let from = text.find("How fast a main session's").unwrap();
        let to = text.find("\nCache rebuilds").unwrap();
        assert_eq!(
            text.get(from..to).unwrap(),
            "\
How fast a main session's context grows, in tokens, and the median calls, prompts, and minutes of the sessions that reached 300k
               sessions   per call   per prompt   per active hour   reached 300k   calls   prompts   active min   elapsed min
  2026-10-26          2    120,000      300,000         3,782,837              2       2         1            4             4
  all                 2    120,000      300,000         3,782,837              2       2         1            4             4
  A session is measured up to its first compaction. A gap between calls counts as active for at most 5 minutes, and a prompt counts where a call answered it, whether the user, a script, or a plugin sent it. A session counts in the week, named by its Monday, that its first call began in.

What a main session's context is made of, in mean tokens a session, with tool results estimated at 2.5 characters a token
               startup          model output          tool results          everything else
  2026-10-26         0   0.0%             10   0.0%         10,000   3.3%           289,990   96.7%
  all                0   0.0%             10   0.0%         10,000   3.3%           289,990   96.7%

Tool results in the main thread, each share being of the row's characters: a large one holds over 20,000, and a repeated one the text of an earlier result in its session
               results   mean characters   large   large share   repeated   repeated share
  2026-10-26         4            17,500       1         57.1%          1            14.3%
  all                4            17,500       1         57.1%          1            14.3%

The same results by tool, and Bash's by program, each share being of all their characters
               results   mean characters   share   large   large share   repeated   repeated share
  Bash: zcat         1            40,000   57.1%       1         57.1%          0             0.0%
  Bash: git          3            10,000   42.9%       0          0.0%          1            14.3%

Tokens of tool results added per call, by the tools and programs that added most, estimated the same way
               Bash: zcat   Bash: git   the rest
  2026-10-26        3,200       2,400          0
  all               3,200       2,400          0
"
        );
    }
}

mod given_results_of_many_programs {
    use super::*;

    #[test]
    fn when_rendered_then_the_programs_past_the_fifteenth_share_a_row() {
        let mut lines = Vec::new();
        for index in 0..17 {
            let id = format!("t{index}");
            lines.push(
                json!({
                    "type": "assistant",
                    "sessionId": SESSION,
                    "timestamp": "2026-10-30T10:00:00Z",
                    "message": {
                        "id": id,
                        "model": "claude-opus-5-5",
                        "content": [{ "type": "tool_use", "id": id, "name": "Bash", "input": { "command": format!("run{index:02}") } }],
                        "usage": { "output_tokens": 10 }
                    }
                })
                .to_string(),
            );
            lines.push(
                json!({
                    "type": "user",
                    "sessionId": SESSION,
                    "timestamp": "2026-10-30T10:00:01Z",
                    "message": { "content": [{ "type": "tool_result", "tool_use_id": id, "content": id }] }
                })
                .to_string(),
            );
        }
        let report = Report::of(Gathered {
            range: Range::default(),
            selection: &Selection::default(),
            transcripts: &[folded_lines(&lines, Range::default())],
            unread: 0,
            cap: None,
            restart_commands: &RestartCommands::default(),
            by: None,
            zone: &zone(),
        });

        let text = to_text(&report, &zone());

        let rest = text
            .lines()
            .find(|line| line.contains("2 other tools and programs"))
            .unwrap();
        let figures: Vec<&str> = rest.split_whitespace().skip(5).collect();
        assert_eq!(figures, ["2", "2", "9.8%", "0", "0.0%", "0", "0.0%"]);
    }
}
