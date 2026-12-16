//! The parity guard: each field of the snapshot is drawn by `list` or `reset list`, or named here with why
//! neither draws it.

use std::collections::BTreeSet;

use serde_json::Value;

use super::*;

/// Where a field `list` leaves out is shown instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Instead {
    /// `reset list` draws it.
    ResetList,
    /// Only `list --json` and hosts have it.
    Json,
    /// `doctor` shows it, and so do `list --json` and hosts.
    Doctor,
}

/// Snapshot fields `list` leaves out, by their path in the snapshot, with where they show instead and why.
const HIDDEN: &[(&str, Instead, &str)] = &[
    ("apps[].service", Instead::Json, "the app names its service"),
    (
        "apps[].auto_swap.on",
        Instead::Json,
        "auto-swap has its own command, `hotswap auto`",
    ),
    (
        "apps[].auto_swap.follows_default",
        Instead::Json,
        "auto-swap has its own command, `hotswap auto`",
    ),
    (
        "apps[].active.key",
        Instead::Json,
        "the in-use marks show the active account's row",
    ),
    (
        "apps[].active.name",
        Instead::Json,
        "the in-use marks show the active account's row",
    ),
    ("apps[].last_switch.to.key", Instead::Json, "the note names the account"),
    (
        "apps[].setup_problem.code",
        Instead::Json,
        "the message says it, for people",
    ),
    (
        "apps[].accounts[].signed_out.at",
        Instead::Json,
        "the list says whether a login works, not since when",
    ),
    (
        "apps[].threadless_rollouts",
        Instead::Doctor,
        "it says how auto-swap fares, not how the accounts stand, and the log names the files",
    ),
    (
        "apps[].accounts[].renewal_failed.at",
        Instead::Doctor,
        "a failed renewal is tried again, and the list warns once the login nears its expiry",
    ),
    (
        "apps[].accounts[].renewal_failed.reason",
        Instead::Doctor,
        "a failed renewal is tried again, and the list warns once the login nears its expiry",
    ),
    (
        "apps[].accounts[].usage.read_at",
        Instead::Json,
        "a reading that stands in shows as plain bars; the daemon stops sending it once it is too old",
    ),
    (
        "apps[].accounts[].usage.source",
        Instead::Json,
        "a reading that stands in shows as plain bars; the daemon stops sending it once it is too old",
    ),
    (
        "apps[].accounts[].usage.fable.share_of_weekly_percent",
        Instead::Json,
        "the fable bar shows the allowance used; its share of the weekly limit is a detail for scripts",
    ),
    (
        "apps[].accounts[].usage.plan.id",
        Instead::Json,
        "the service's own id, for scripts",
    ),
    (
        "apps[].accounts[].usage.plan.name",
        Instead::ResetList,
        "the plan decides nothing the list shows; reset list names it with the resets",
    ),
    (
        "apps[].accounts[].usage.resets.usable_count",
        Instead::Json,
        "each kind's usable count says it",
    ),
    (
        "apps[].accounts[].usage.resets.items[].id",
        Instead::Json,
        "an id is for scripts; a person names a reset by its kind",
    ),
    (
        "apps[].accounts[].usage.resets.items[].label",
        Instead::Json,
        "the service's title for a reset; its kind names it",
    ),
    (
        "apps[].accounts[].usage.resets.items[].count",
        Instead::Json,
        "each kind's count says it",
    ),
    (
        "apps[].accounts[].usage.resets.items[].usable",
        Instead::Json,
        "each kind's usable count says it",
    ),
    (
        "apps[].accounts[].usage.resets.items[].reason",
        Instead::Json,
        "each kind's reasons say it",
    ),
    (
        "apps[].accounts[].usage.resets.items[].kind",
        Instead::ResetList,
        "reset list sorts each reset under its kind",
    ),
    (
        "apps[].accounts[].usage.resets.items[].clears[]",
        Instead::ResetList,
        "reset list says what each kind clears",
    ),
    (
        "apps[].accounts[].usage.resets.items[].expires_at",
        Instead::ResetList,
        "reset list says when each kind first expires",
    ),
];

/// Every leaf field of the snapshot, by path, from the API's schema: array items get `[]`.
fn schema_fields() -> BTreeSet<String> {
    let schema = hotswap_protocol::schema::api_schema();
    let definitions = &schema["$defs"];
    let mut fields = BTreeSet::new();
    walk_schema(&definitions["Accounts"], definitions, "", &mut fields);
    fields
}

fn walk_schema(node: &Value, definitions: &Value, path: &str, fields: &mut BTreeSet<String>) {
    if let Some(reference) = node["$ref"].as_str() {
        let name = reference.trim_start_matches("#/$defs/");
        return walk_schema(&definitions[name], definitions, path, fields);
    }
    let mut branched = false;
    for key in ["oneOf", "anyOf", "allOf"] {
        for branch in node[key].as_array().into_iter().flatten() {
            branched = true;
            walk_schema(branch, definitions, path, fields);
        }
    }
    if let Some(items) = node.get("items") {
        return walk_schema(items, definitions, &format!("{path}[]"), fields);
    }
    if let Some(properties) = node["properties"].as_object() {
        for (name, property) in properties {
            let path = if path.is_empty() {
                name.clone()
            } else {
                format!("{path}.{name}")
            };
            walk_schema(property, definitions, &path, fields);
        }
        return;
    }
    // A branch that is only `null` adds no field of its own.
    if !branched && node["type"] != "null" && !path.is_empty() {
        fields.insert(path.to_owned());
    }
}

/// A snapshot with every field set somewhere, in every variant the list draws differently.
fn full_snapshot() -> Value {
    let mut fable = reset("g_fable", ResetKind::Fable, 2, Some(false));
    fable.label = Some("Fable reset".into());
    fable.clears = vec!["seven_day_overage_included".into()];
    fable.expires_at = Some(time(in_minutes(33 * DAY)));
    fable.reason = Some(UnusableReason::BlockedWeekly);
    let mut resets = banked(
        &[
            (ResetKind::Full, 1, 1, &[]),
            (ResetKind::Fable, 2, 0, &[UnusableReason::BlockedWeekly]),
        ],
        Some(33 * DAY),
    );
    resets.kinds[1].usable_at = Some(time(in_minutes(3 * DAY)));
    resets.items = vec![reset("g_full", ResetKind::Full, 1, Some(true)), fable];
    let mut work = AccountEntry {
        email: Some("work@example.com".into()),
        expires_at: Some(time(in_minutes(3 * DAY))),
        renewal_failed: Some(api::RenewalFailed {
            at: time(in_minutes(-60)),
            reason: "the service answered 503".into(),
        }),
        ..in_use(account(
            "work",
            with_resets(with_fable(usage(38.0, 7.0), 19.0, 3 * DAY, Some(50.0)), resets),
        ))
    };
    if let Usage::Known(known) = &mut work.usage {
        known.plan = Some(api::Plan {
            id: "pro".into(),
            name: Some("Pro".into()),
        });
    }
    // Close enough that a higher peak for `idle` puts it after `busy`.
    let busy = account("busy", usage(50.0, 10.0));
    let idle = account("idle", standing_in(usage(30.0, 10.0), 2, Some(5)));
    let outlate = account("outlate", known(&[(Period::FiveHour, 100.0, Some(120))]));
    // One reset, so a different count says "next expires" instead of "expires".
    let outsoon = account(
        "outsoon",
        with_resets(
            known(&[(Period::FiveHour, 100.0, Some(30))]),
            banked(&[(ResetKind::Full, 1, 1, &[])], Some(35 * DAY)),
        ),
    );
    let limited = account(
        "limited",
        Usage::Unknown {
            rate_limited_until: Some(time(in_minutes(5))),
        },
    );
    let gone = signed_out("gone", SignedOutReason::Rejected, "signed out");
    let lapsed = signed_out("lapsed", SignedOutReason::Expired, "login expired");
    let mut counted = account("counted", usage(60.0, 10.0));
    if let Usage::Known(known) = &mut counted.usage {
        known.unlisted_resets = Some(2);
    }
    let code = AppEntry {
        setup_problem: None,
        auto_swap: Some(api::AutoSwap {
            on: true,
            follows_default: true,
        }),
        active: ActiveAccount::Saved(AccountId {
            key: "key-work".into(),
            name: "work".into(),
        }),
        last_switch: Some(LastSwitch {
            at: time(now() - SignedDuration::from_secs(12)),
            to: AccountId {
                key: "key-work".into(),
                name: "work".into(),
            },
        }),
        settling_until: Some(time(now() + SignedDuration::from_secs(23))),
        ..entry(
            api::App::ClaudeCode,
            vec![
                work.clone(),
                busy,
                idle,
                outlate,
                outsoon,
                limited,
                gone,
                lapsed,
                counted,
            ],
        )
    };
    let desktop = AppEntry {
        active: ActiveAccount::None,
        chat_signed_out: true,
        ..entry(api::App::ClaudeDesktop, vec![account("work", usage(90.0, 7.0))])
    };
    let codex = AppEntry {
        setup_problem: Some(problem(
            SetupProblemCode::Keyring,
            "CODEX_HOME stores logins in the keyring",
        )),
        ..codex(vec![])
    };
    serde_json::to_value(snapshot(vec![code, desktop, codex])).unwrap()
}

/// The list and `reset list`, or `None` for a value the snapshot can't hold.
fn drawn(snapshot: &Value) -> Option<Views> {
    let accounts: Accounts = serde_json::from_value(snapshot.clone()).ok()?;
    Some(Views {
        list: render(&accounts, &[], Style::Plain, &TimeZone::UTC),
        resets: render_resets(&accounts, None, Style::Plain, &TimeZone::UTC).unwrap_or_else(|report| report),
    })
}

/// What each terminal view draws of one snapshot.
#[derive(PartialEq)]
struct Views {
    list: Vec<String>,
    resets: Vec<String>,
}

/// Every leaf's path and where it is in the snapshot, as a JSON pointer.
fn leaves(value: &Value, path: &str, pointer: &str, out: &mut Vec<(String, String)>) {
    match value {
        Value::Object(map) => {
            for (name, child) in map {
                let path = if path.is_empty() {
                    name.clone()
                } else {
                    format!("{path}.{name}")
                };
                leaves(child, &path, &format!("{pointer}/{name}"), out);
            }
        }
        Value::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                leaves(item, &format!("{path}[]"), &format!("{pointer}/{i}"), out);
            }
        }
        Value::Null => {}
        _ => out.push((path.to_owned(), pointer.to_owned())),
    }
}

/// The value changed so that drawing it differently is possible: a flag flipped, a number grown, a
/// time moved a week on, and any other text altered, which turns a code into one this build doesn't
/// know.
fn changed(value: &Value) -> Value {
    match value {
        Value::Bool(flag) => Value::Bool(!flag),
        Value::Number(number) if number.is_u64() => Value::from(number.as_u64().unwrap_or(0) + 1),
        Value::Number(number) => Value::from(number.as_f64().unwrap_or(0.0) + 37.0),
        Value::String(text) => match text.parse::<Timestamp>() {
            Ok(at) => Value::from((at + SignedDuration::from_hours(7 * 24)).to_string()),
            Err(_) => Value::from(format!("{text}x")),
        },
        other => other.clone(),
    }
}

#[test]
fn every_snapshot_field_is_drawn_or_named_as_left_out_with_a_reason() {
    let snapshot = full_snapshot();
    let before = drawn(&snapshot).unwrap();
    let mut found = Vec::new();
    leaves(&snapshot, "", "", &mut found);
    let mut set = BTreeSet::new();
    let (mut in_list, mut in_resets) = (BTreeSet::new(), BTreeSet::new());
    for (path, pointer) in found {
        set.insert(path.clone());
        // A value can show by being there at all, so taking it away counts as a change too.
        let Some(leaf) = snapshot.pointer(&pointer) else {
            continue;
        };
        for replacement in [changed(leaf), Value::Null] {
            let mut mutated = snapshot.clone();
            if let Some(leaf) = mutated.pointer_mut(&pointer) {
                *leaf = replacement;
            }
            let Some(after) = drawn(&mutated) else {
                continue;
            };
            if after.list != before.list {
                in_list.insert(path.clone());
            }
            if after.resets != before.resets {
                in_resets.insert(path.clone());
            }
        }
    }
    for field in schema_fields() {
        // A union's tag is a field too: changing it to a kind this build doesn't know changes the row.
        let path = field.as_str();
        assert!(
            set.contains(path),
            "the snapshot in this test never sets {path}; set it, so the guard can check it"
        );
        let hidden = HIDDEN.iter().find(|(hidden, ..)| *hidden == path);
        match hidden {
            None => assert!(
                in_list.contains(path),
                "the list doesn't draw {path}: draw it, or add it to HIDDEN with the reason"
            ),
            Some(_) if in_list.contains(path) => panic!("the list draws {path}, which HIDDEN says it leaves out"),
            Some((_, Instead::ResetList, _)) => assert!(
                in_resets.contains(path),
                "HIDDEN says reset list draws {path}, and it doesn't"
            ),
            Some((_, Instead::Json | Instead::Doctor, _)) => assert!(
                !in_resets.contains(path),
                "reset list draws {path}, which HIDDEN says it leaves out"
            ),
        }
    }
    for (path, ..) in HIDDEN {
        assert!(
            set.contains(*path),
            "HIDDEN names {path}, which the snapshot has no more"
        );
    }
}
