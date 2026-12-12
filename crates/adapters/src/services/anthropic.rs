//! Anthropic's OAuth endpoints: profile, usage with the banked resets, spending a reset, and token renewal.

use std::time::Duration;

use hotswap_core::login::Identity;
use hotswap_core::model::AccountKey;
use hotswap_core::secret::Secret;
use hotswap_core::service::CallError;
use hotswap_core::settings::Endpoints;
use hotswap_core::usage::resets::{Grant, Resets, SpendAnswer};
use hotswap_core::usage::{FableAllowance, Usage, UsageReport, Window};
use hotswap_engine::ports::{Anthropic, RenewedTokens};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::json;
use crate::services::http::{
    API_TIMEOUT, AUTHORIZATION, CONTENT_TYPE, Http, JSON_MEDIA_TYPE, REFRESH_GRANT, TOKEN_TIMEOUT, TokenAnswer, bearer,
    call, request_id, url,
};

const API: &str = "https://api.anthropic.com";
const TOKEN: &str = "https://platform.claude.com";
/// Claude Code's OAuth client, which issued the tokens being renewed.
const CLIENT_ID: &str = "9d1c250a-e61b-44d9-88ed-5944d1962f5e";
const BETA: (&str, &str) = ("anthropic-beta", "oauth-2025-04-20");
/// The usage read and the spend go out as Claude Code sends them; the reset inventory is Claude Code's.
const USER_AGENT: (&str, &str) = ("user-agent", "claude-cli/2.1.322 (external, cli)");
const JSON: (&str, &str) = (CONTENT_TYPE, JSON_MEDIA_TYPE);
/// The time a spend gets; it is never tried again, so it gets longer than a read.
const SPEND_TIMEOUT: Duration = Duration::from_secs(25);

pub struct AnthropicApi {
    http: Http,
    api: String,
    profile_url: String,
    usage_url: String,
    token_url: String,
}

impl AnthropicApi {
    /// The real hosts, unless `endpoints` replaces them.
    pub(crate) fn new(endpoints: &Endpoints) -> Self {
        let api = endpoints.anthropic.as_deref().unwrap_or(API);
        Self {
            http: Http::new(),
            api: api.to_owned(),
            profile_url: url(api, "/api/oauth/profile"),
            usage_url: url(api, "/api/oauth/usage?cedar_ember=1&skip_spend=1"),
            token_url: url(endpoints.anthropic_token.as_deref().unwrap_or(TOKEN), "/v1/oauth/token"),
        }
    }

    async fn get<T: serde::de::DeserializeOwned + Send + 'static>(
        &self,
        url: &str,
        token: &Secret<String>,
    ) -> Result<T, CallError> {
        let (http, url, authorization) = (self.http.clone(), url.to_owned(), bearer(token));
        call(move || http.get(&url, &[(AUTHORIZATION, authorization.expose()), BETA], API_TIMEOUT)).await
    }
}

impl Anthropic for AnthropicApi {
    async fn profile(&self, access_token: &Secret<String>) -> Result<Identity, CallError> {
        let profile: Profile = self.get(&self.profile_url, access_token).await?;
        Ok(Identity {
            key: AccountKey::new(&profile.account.uuid, &profile.organization.uuid),
            email: profile.account.email,
            display_name: profile.account.display_name,
        })
    }

    async fn usage(&self, access_token: &Secret<String>) -> Result<UsageReport, CallError> {
        let (http, url, authorization) = (self.http.clone(), self.usage_url.clone(), bearer(access_token));
        let usage: UsageAnswer = call(move || {
            let headers = [(AUTHORIZATION, authorization.expose().as_str()), BETA, USER_AGENT, JSON];
            http.get(&url, &headers, API_TIMEOUT)
        })
        .await?;
        Ok(UsageReport {
            usage: Usage {
                five_hour: usage.five_hour.and_then(WindowAnswer::window),
                weekly: usage.seven_day.and_then(WindowAnswer::window),
            },
            fable: usage
                .limits
                .as_ref()
                .and_then(|limits| fable(limits, usage.weekly_scoped_shares.as_ref())),
            // The usage response names no plan.
            plan: None,
            resets: usage.cedar_ember.as_ref().and_then(inventory),
            unlisted_resets: None,
        })
    }

    async fn spend_reset(
        &self,
        access_token: &Secret<String>,
        organization: &str,
        grant: &str,
    ) -> Result<SpendAnswer, CallError> {
        let url = url(
            &self.api,
            &format!("/api/organizations/{}/reset_rate_limits", path_segment(organization)),
        );
        let body = json::to_bytes(&SpendRequest {
            program: "cedar_ember",
            grant_id: grant,
            request_id: request_id()?,
        });
        let (http, authorization) = (self.http.clone(), bearer(access_token));
        let answer: SpendResult = call(move || {
            let headers = [(AUTHORIZATION, authorization.expose().as_str()), BETA, USER_AGENT];
            http.post(&url, &headers, &body, SPEND_TIMEOUT)
        })
        .await?;
        Ok(match answer.result.as_deref() {
            Some("reset") => SpendAnswer::Spent {
                cleared: answer.cleared,
                windows_reset: None,
            },
            other => SpendAnswer::Refused {
                answer: other.unwrap_or("unavailable").to_owned(),
                reason: answer.reason,
            },
        })
    }

    async fn renew(&self, refresh_token: &Secret<String>, scopes: &[String]) -> Result<RenewedTokens, CallError> {
        let body = Secret::new(json::to_bytes(&RenewRequest {
            grant_type: REFRESH_GRANT,
            refresh_token: refresh_token.expose(),
            client_id: CLIENT_ID,
            scope: (!scopes.is_empty()).then(|| scopes.join(" ")),
        }));
        let (http, url, old) = (self.http.clone(), self.token_url.clone(), refresh_token.clone());
        let answer: TokenAnswer = call(move || http.post_json(&url, &body, TOKEN_TIMEOUT)).await?;
        Ok(answer.renewed(old))
    }
}

#[derive(Serialize)]
struct RenewRequest<'a> {
    grant_type: &'static str,
    refresh_token: &'a str,
    client_id: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    scope: Option<String>,
}

#[derive(Deserialize)]
struct Profile {
    account: ProfileAccount,
    organization: ProfileOrganization,
}

#[derive(Deserialize)]
struct ProfileAccount {
    uuid: String,
    email: Option<String>,
    display_name: Option<String>,
}

#[derive(Deserialize)]
struct ProfileOrganization {
    uuid: String,
}

#[derive(Deserialize)]
struct UsageAnswer {
    five_hour: Option<WindowAnswer>,
    seven_day: Option<WindowAnswer>,
    // The scoped limits and the inventory are read apart from the windows, so a malformed one leaves the
    // windows readable.
    limits: Option<Value>,
    weekly_scoped_shares: Option<Value>,
    cedar_ember: Option<Value>,
}

#[derive(Serialize)]
struct SpendRequest<'a> {
    program: &'static str,
    grant_id: &'a str,
    request_id: String,
}

#[derive(Deserialize)]
struct SpendResult {
    result: Option<String>,
    reason: Option<String>,
    #[serde(default)]
    cleared: Vec<String>,
}

/// Fable's weekly allowance: the one weekly limit scoped to the Fable model on every surface, with its
/// share of the whole weekly limit from the one share that names its position. A missing, repeated, or
/// malformed limit leaves the allowance out; such a share leaves out only the share.
fn fable(limits: &Value, shares: Option<&Value>) -> Option<FableAllowance> {
    let mut scoped = limits
        .as_array()?
        .iter()
        .enumerate()
        .filter(|(_, limit)| is_fables_own(limit));
    let (index, limit) = scoped.next()?;
    if scoped.next().is_some() {
        return None;
    }
    let window = Window {
        used_percent: percent(&limit["percent"])?,
        resets_at: time(&limit["resets_at"]).ok()?,
    };
    let share_of_weekly = shares.and_then(Value::as_array).and_then(|shares| {
        let mut named = shares
            .iter()
            .filter(|share| share["limit_index"].as_u64().and_then(|at| usize::try_from(at).ok()) == Some(index));
        let share = named.next()?;
        if named.next().is_some() {
            return None;
        }
        percent(&share["allowance_percent_of_weekly"])
    });
    Some(FableAllowance {
        window,
        share_of_weekly,
    })
}

/// A weekly limit scoped to the Fable model, with a `null` surface: the allowance on every surface, not
/// one surface's part of it.
fn is_fables_own(limit: &Value) -> bool {
    let scope = &limit["scope"];
    limit["kind"] == "weekly_scoped"
        && limit["group"] == "weekly"
        && scope["model"]["display_name"] == "Fable"
        && scope.get("surface") == Some(&Value::Null)
}

/// A percentage from 0 to 100.
fn percent(value: &Value) -> Option<f64> {
    value.as_f64().filter(|percent| (0.0..=100.0).contains(percent))
}

/// The grants an eligible account holds, or `None` when the inventory is missing, not eligible, or
/// malformed: unknown is never read as none. Claude Code counts a grant that doesn't say it is usable as
/// not usable.
fn inventory(status: &Value) -> Option<Resets> {
    if status["eligible"] != Value::Bool(true) {
        return None;
    }
    let grants = status["grants"]
        .as_array()?
        .iter()
        .map(grant)
        .collect::<Option<Vec<Grant>>>()?;
    Some(Resets {
        grants,
        usable_count: None,
    })
}

fn grant(grant: &Value) -> Option<Grant> {
    let text = |name: &str| grant[name].as_str().filter(|text| !text.is_empty()).map(str::to_owned);
    Some(Grant {
        id: grant["id"].as_str()?.to_owned(),
        service_type: text("type"),
        gives_back_weekly: grant["gives_back_weekly"] == Value::Bool(true),
        label: text("label"),
        clears: grant["clears"]
            .as_array()
            .map(|clears| clears.iter().filter_map(Value::as_str).map(str::to_owned).collect())
            .unwrap_or_default(),
        count: u32::try_from(grant["resets_left"].as_u64()?).ok()?,
        paused: grant["paused"].as_bool()?,
        starts_at: time(&grant["starts_at"]).ok()?,
        ends_at: time(&grant["ends_at"]).ok()?,
        usable_now: Some(grant["usable_now"] == Value::Bool(true)),
        unavailable_reason: text("unavailable_reason"),
        use_requires_limit: grant["use_requires_limit"].as_bool(),
    })
}

/// A value that should be a time and isn't.
struct NotATime;

/// A time that may be absent.
fn time(value: &Value) -> Result<Option<Timestamp>, NotATime> {
    match value {
        Value::Null => Ok(None),
        Value::String(text) => text.parse().map(Some).map_err(|_| NotATime),
        _ => Err(NotATime),
    }
}

/// An ID as one segment of a URL's path.
fn path_segment(id: &str) -> String {
    id.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => char::from(byte).to_string(),
            other => format!("%{other:02X}"),
        })
        .collect()
}

#[derive(Deserialize)]
struct WindowAnswer {
    utilization: Option<f64>,
    resets_at: Option<Timestamp>,
}

impl WindowAnswer {
    fn window(self) -> Option<Window> {
        Some(Window {
            used_percent: self.utilization?,
            resets_at: self.resets_at,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use hotswap_core::usage::resets::Kind;

    use super::*;
    use crate::services::http::tests::{Canned, serve};

    fn api(base: &str) -> AnthropicApi {
        AnthropicApi::new(&Endpoints {
            anthropic: Some(base.to_owned()),
            anthropic_token: Some(base.to_owned()),
            ..Endpoints::default()
        })
    }

    fn token() -> Secret<String> {
        Secret::new("sk-ant-oat-1".into())
    }

    #[tokio::test]
    async fn the_profile_names_the_account_and_organization() {
        let (base, seen) = serve(Canned::json(
            r#"{"account":{"uuid":"u1","email":"w@x.com","display_name":"Work","full_name":"W"},"organization":{"uuid":"o1","name":"Org"}}"#,
        ));
        let identity = api(&base).profile(&token()).await.unwrap();
        assert_eq!(identity.key, AccountKey::new("u1", "o1"));
        assert_eq!(identity.email.as_deref(), Some("w@x.com"));
        assert_eq!(identity.display_name.as_deref(), Some("Work"));
        let seen = seen.recv().unwrap();
        assert_eq!(
            (seen.method.as_str(), seen.path.as_str()),
            ("GET", "/api/oauth/profile")
        );
        assert_eq!(seen.header("authorization"), Some("Bearer sk-ant-oat-1"));
        assert_eq!(seen.header("anthropic-beta"), Some("oauth-2025-04-20"));
    }

    #[tokio::test]
    async fn usage_reads_the_five_hour_and_seven_day_windows() {
        let (base, seen) = serve(Canned::json(
            r#"{"five_hour":{"utilization":18.0,"resets_at":"2026-11-07T15:00:00.123+00:00"},"seven_day":{"utilization":40,"resets_at":null},"seven_day_opus":null}"#,
        ));
        let usage = api(&base).usage(&token()).await.unwrap().usage;
        assert_eq!(
            usage.five_hour,
            Some(Window {
                used_percent: 18.0,
                resets_at: Some("2026-11-07T15:00:00.123Z".parse().unwrap()),
            })
        );
        assert_eq!(
            usage.weekly,
            Some(Window {
                used_percent: 40.0,
                resets_at: None,
            })
        );
        let seen = seen.recv().unwrap();
        assert_eq!(seen.path, "/api/oauth/usage?cedar_ember=1&skip_spend=1");
        assert_eq!(seen.header("user-agent"), Some("claude-cli/2.1.322 (external, cli)"));
        assert_eq!(seen.header("anthropic-beta"), Some("oauth-2025-04-20"));
        assert_eq!(seen.header("authorization"), Some("Bearer sk-ant-oat-1"));
    }

    #[tokio::test]
    async fn a_missing_window_reads_as_none() {
        let (base, _seen) = serve(Canned::json(r#"{"five_hour":null}"#));
        assert_eq!(api(&base).usage(&token()).await.unwrap(), UsageReport::default());
    }

    /// The usage report for this answer.
    async fn report_of(body: String) -> UsageReport {
        let (base, _seen) = serve(Canned::json(Box::leak(body.into_boxed_str())));
        api(&base).usage(&token()).await.unwrap()
    }

    /// Fable's weekly limit as the usage answer lists it, with `extra` fields replaced.
    fn fable_limit(extra: &str) -> String {
        let limit = serde_json::json!({
            "kind": "weekly_scoped", "group": "weekly", "percent": 19, "resets_at": "2099-11-18T10:00:00Z",
            "scope": {"model": {"id": null, "display_name": "Fable"}, "surface": null},
        });
        let mut limit = limit.as_object().unwrap().clone();
        let extra: serde_json::Map<String, Value> = serde_json::from_str(&format!("{{{extra}}}")).unwrap();
        limit.extend(extra);
        Value::Object(limit).to_string()
    }

    fn fable(percent: f64, share_of_weekly: Option<f64>) -> FableAllowance {
        FableAllowance {
            window: Window {
                used_percent: percent,
                resets_at: Some("2099-11-18T10:00:00Z".parse().unwrap()),
            },
            share_of_weekly,
        }
    }

    #[tokio::test]
    async fn fables_allowance_is_its_account_wide_weekly_limit_with_the_share_named_by_its_position() {
        let surface = fable_limit(r#""percent":70,"scope":{"model":{"display_name":"Fable"},"surface":"code"}"#);
        let report = report_of(format!(
            r#"{{"five_hour":{{"utilization":42}},"seven_day":{{"utilization":38}},"seven_day_opus":{{"utilization":99}},
                "limits":[{{"kind":"session"}},{surface},{}],
                "weekly_scoped_shares":[{{"limit_index":1,"allowance_percent_of_weekly":20}},
                                        {{"limit_index":2,"used_percent_of_weekly":10,"allowance_percent_of_weekly":50}}]}}"#,
            fable_limit("")
        ))
        .await;
        assert_eq!(report.fable, Some(fable(19.0, Some(50.0))));
        assert_eq!(report.usage.weekly.map(|window| window.used_percent), Some(38.0));
    }

    #[tokio::test]
    async fn fables_allowance_keeps_zero_use_and_an_unknown_reset_time() {
        let report = report_of(format!(
            r#"{{"limits":[{}]}}"#,
            fable_limit(r#""percent":0,"resets_at":null"#)
        ))
        .await;
        let window = report.fable.map(|fable| fable.window);
        assert_eq!(
            window,
            Some(Window {
                used_percent: 0.0,
                resets_at: None,
            })
        );
    }

    #[tokio::test]
    async fn a_missing_malformed_other_or_repeated_fable_limit_leaves_fable_out_and_the_windows_read() {
        let limit = fable_limit("");
        let mut lists = vec![
            String::from("null"),
            String::from("{}"),
            String::from("[]"),
            String::from("[null]"),
            format!("[{limit},{limit}]"),
            format!("[{}]", fable_limit(r#""kind":"weekly_all""#)),
            format!("[{}]", fable_limit(r#""group":"session""#)),
            format!(
                "[{}]",
                fable_limit(r#""scope":{"model":{"display_name":"Opus"},"surface":null}"#)
            ),
            format!(
                "[{}]",
                fable_limit(r#""scope":{"model":{"display_name":"Fable"},"surface":"code"}"#)
            ),
            format!("[{}]", fable_limit(r#""scope":{"model":{"display_name":"Fable"}}"#)),
        ];
        for percent in ["null", r#""19""#, "false", "-1", "101"] {
            lists.push(format!("[{}]", fable_limit(&format!(r#""percent":{percent}"#))));
        }
        for resets_at in [r#""tomorrow""#, "1800000000000", r#""2099-02-30T10:00:00Z""#] {
            lists.push(format!("[{}]", fable_limit(&format!(r#""resets_at":{resets_at}"#))));
        }
        for limits in lists {
            let report = report_of(format!(r#"{{"five_hour":{{"utilization":42}},"limits":{limits}}}"#)).await;
            assert_eq!(report.fable, None, "{limits}");
            assert_eq!(report.usage.five_hour.map(|window| window.used_percent), Some(42.0));
        }
    }

    #[tokio::test]
    async fn a_share_that_cant_be_trusted_leaves_out_only_the_share() {
        for shares in [
            "null",
            "{}",
            "[]",
            r#"[{"limit_index":1,"allowance_percent_of_weekly":50}]"#,
            r#"[{"limit_index":"0","allowance_percent_of_weekly":50}]"#,
            r#"[{"limit_index":0,"allowance_percent_of_weekly":50},{"limit_index":0,"allowance_percent_of_weekly":50}]"#,
            r#"[{"limit_index":0}]"#,
            r#"[{"limit_index":0,"allowance_percent_of_weekly":"50"}]"#,
            r#"[{"limit_index":0,"allowance_percent_of_weekly":-1}]"#,
            r#"[{"limit_index":0,"allowance_percent_of_weekly":101}]"#,
        ] {
            let report = report_of(format!(
                r#"{{"limits":[{}],"weekly_scoped_shares":{shares}}}"#,
                fable_limit("")
            ))
            .await;
            assert_eq!(report.fable, Some(fable(19.0, None)), "{shares}");
        }
    }

    #[tokio::test]
    async fn full_and_fable_grants_of_one_type_are_told_apart_by_what_they_give_back_with_labels_kept() {
        let resets = resets_of(
            r#"{"eligible":true,"grants":[
                {"id":"g_full","type":"full","label":"One full limit reset (November 2026)",
                 "clears":["seven_day","five_hour","seven_day_overage_included"],"gives_back_weekly":false,
                 "resets_left":1,"resets_total":1,"paused":false,"starts_at":null,"ends_at":"2099-12-10T22:00:00Z",
                 "usable_now":true},
                {"id":"g_fable","type":"full","label":"New model launch: one Fable reset",
                 "clears":["five_hour","seven_day_overage_included"],"gives_back_weekly":true,
                 "resets_left":2,"resets_total":2,"paused":false,"starts_at":null,"ends_at":null,"usable_now":false}
            ]}"#,
        )
        .await
        .unwrap();
        let held = resets.as_of(None, "2026-11-13T12:00:00Z".parse().unwrap()).held;
        let kinds: Vec<(Kind, Option<&str>, u32)> = held
            .iter()
            .map(|reset| (reset.kind, reset.label.as_deref(), reset.count))
            .collect();
        assert_eq!(
            kinds,
            [
                (Kind::Full, Some("One full limit reset (November 2026)"), 1),
                (Kind::Fable, Some("New model launch: one Fable reset"), 2),
            ]
        );
    }

    /// The banked resets a usage answer with this `cedar_ember` block reads as.
    async fn resets_of(cedar_ember: &'static str) -> Option<Resets> {
        let body: &'static str =
            Box::leak(format!(r#"{{"five_hour":null,"cedar_ember":{cedar_ember}}}"#).into_boxed_str());
        let (base, _seen) = serve(Canned::json(body));
        api(&base).usage(&token()).await.unwrap().resets
    }

    #[tokio::test]
    async fn each_grant_keeps_what_the_service_says_about_it() {
        let resets = resets_of(
            r#"{"eligible":true,"grants":[
                {"id":"g_full","type":"full","label":"full","clears":["five_hour","seven_day"],"resets_left":1,
                 "resets_total":1,"paused":false,"starts_at":null,"ends_at":"2026-12-10T22:00:00Z","usable_now":true,
                 "use_requires_limit":false},
                {"id":"g_fable","type":"full","gives_back_weekly":true,"label":"Fable","clears":["seven_day_overage_included",7],
                 "resets_left":3,"paused":false,"usable_now":false,"unavailable_reason":"cooldown"},
                {"id":"g_held","resets_left":1,"paused":true}
            ]}"#,
        )
        .await;
        let grants = resets.unwrap().grants;
        assert_eq!(
            grants[0],
            Grant {
                id: "g_full".into(),
                service_type: Some("full".into()),
                label: Some("full".into()),
                clears: vec!["five_hour".into(), "seven_day".into()],
                count: 1,
                ends_at: Some("2026-12-10T22:00:00Z".parse().unwrap()),
                usable_now: Some(true),
                use_requires_limit: Some(false),
                ..Grant::default()
            }
        );
        assert_eq!(
            grants[1],
            Grant {
                id: "g_fable".into(),
                service_type: Some("full".into()),
                gives_back_weekly: true,
                label: Some("Fable".into()),
                clears: vec!["seven_day_overage_included".into()],
                count: 3,
                usable_now: Some(false),
                unavailable_reason: Some("cooldown".into()),
                ..Grant::default()
            }
        );
        assert_eq!(
            grants[2],
            Grant {
                id: "g_held".into(),
                count: 1,
                paused: true,
                usable_now: Some(false),
                ..Grant::default()
            }
        );
    }

    #[tokio::test]
    async fn an_eligible_account_without_grants_holds_none() {
        assert_eq!(
            resets_of(r#"{"eligible":true,"grants":[]}"#).await,
            Some(Resets::default())
        );
    }

    #[tokio::test]
    async fn a_missing_ineligible_or_malformed_inventory_is_unknown_and_the_windows_still_read() {
        for cedar_ember in [
            "null",
            r#"{"eligible":false,"grants":[]}"#,
            r#"{"eligible":true}"#,
            r#"{"eligible":true,"grants":[{"resets_left":1,"paused":false}]}"#,
            r#"{"eligible":true,"grants":[{"id":"g","resets_left":-1,"paused":false}]}"#,
            r#"{"eligible":true,"grants":[{"id":"g","resets_left":1.5,"paused":false}]}"#,
            r#"{"eligible":true,"grants":[{"id":"g","resets_left":1}]}"#,
            r#"{"eligible":true,"grants":[{"id":"g","resets_left":1,"paused":false,"ends_at":"2026-02-30T00:00:00Z"}]}"#,
            r#"{"eligible":true,"grants":[{"id":"g","resets_left":1,"paused":false,"starts_at":7}]}"#,
        ] {
            assert_eq!(resets_of(cedar_ember).await, None, "{cedar_ember}");
        }
        let (base, _seen) = serve(Canned::json(
            r#"{"five_hour":{"utilization":5,"resets_at":null},"cedar_ember":"broken"}"#,
        ));
        let report = api(&base).usage(&token()).await.unwrap();
        assert_eq!(report.usage.five_hour.map(|window| window.used_percent), Some(5.0));
        assert_eq!(report.resets, None);
    }

    #[tokio::test]
    async fn a_spend_sends_claude_codes_claim_for_the_grant_under_the_organization() {
        let (base, seen) = serve(Canned::json(
            r#"{"result":"reset","resets_left":2,"cleared":["five_hour"]}"#,
        ));
        let answer = api(&base).spend_reset(&token(), "org-1", "g_1").await.unwrap();
        assert_eq!(
            answer,
            SpendAnswer::Spent {
                cleared: vec!["five_hour".into()],
                windows_reset: None,
            }
        );
        let seen = seen.recv().unwrap();
        assert_eq!(
            (seen.method.as_str(), seen.path.as_str()),
            ("POST", "/api/organizations/org-1/reset_rate_limits")
        );
        assert_eq!(seen.header("authorization"), Some("Bearer sk-ant-oat-1"));
        assert_eq!(seen.header("anthropic-beta"), Some("oauth-2025-04-20"));
        assert_eq!(seen.header("user-agent"), Some("claude-cli/2.1.322 (external, cli)"));
        assert_eq!(seen.header("content-type"), Some("application/json"));
        let body: serde_json::Value = serde_json::from_str(&seen.body).unwrap();
        assert_eq!(body["program"], "cedar_ember");
        assert_eq!(body["grant_id"], "g_1");
        assert_eq!(body["request_id"].as_str().map(str::len), Some(36));
        assert_eq!(body.as_object().map(serde_json::Map::len), Some(3));
    }

    #[tokio::test]
    async fn a_spend_that_resets_nothing_passes_on_the_answer_and_a_failure_is_its_status() {
        let (base, _seen) = serve(Canned::json(
            r#"{"result":"not_limited","reason":"not_limited","resets_left":3}"#,
        ));
        assert_eq!(
            api(&base).spend_reset(&token(), "o", "g").await,
            Ok(SpendAnswer::Refused {
                answer: "not_limited".into(),
                reason: Some("not_limited".into()),
            })
        );
        let (base, _seen) = serve(Canned::status(500, "{}"));
        assert_eq!(
            api(&base).spend_reset(&token(), "o", "g").await,
            Err(CallError::Status(500))
        );
    }

    #[test]
    fn an_organization_is_escaped_as_one_path_segment() {
        assert_eq!(path_segment("0f3c-9a21_x.y~z"), "0f3c-9a21_x.y~z");
        assert_eq!(path_segment("a/b c"), "a%2Fb%20c");
    }

    #[tokio::test]
    async fn renewal_sends_the_refresh_token_client_and_scopes() {
        let (base, seen) = serve(Canned::json(
            r#"{"access_token":"a2","refresh_token":"r2","expires_in":28800,"refresh_token_expires_in":604800,"token_type":"Bearer"}"#,
        ));
        let scopes = ["user:inference".to_owned(), "user:profile".to_owned()];
        let renewed = api(&base).renew(&Secret::new("r1".into()), &scopes).await.unwrap();
        assert_eq!(renewed.access_token.expose(), "a2");
        assert_eq!(renewed.refresh_token.expose(), "r2");
        assert_eq!(renewed.expires_in, Some(jiff::SignedDuration::from_hours(8)));
        assert_eq!(
            renewed.refresh_expires_in,
            Some(jiff::SignedDuration::from_hours(7 * 24))
        );
        let seen = seen.recv().unwrap();
        assert_eq!((seen.method.as_str(), seen.path.as_str()), ("POST", "/v1/oauth/token"));
        assert_eq!(seen.header("content-type"), Some("application/json"));
        let body: serde_json::Value = serde_json::from_str(&seen.body).unwrap();
        assert_eq!(
            body,
            serde_json::json!({
                "grant_type": "refresh_token",
                "refresh_token": "r1",
                "client_id": CLIENT_ID,
                "scope": "user:inference user:profile",
            })
        );
    }

    #[tokio::test]
    async fn a_renewal_without_a_new_refresh_token_keeps_the_old_one() {
        let (base, _seen) = serve(Canned::json(r#"{"access_token":"a2"}"#));
        let renewed = api(&base).renew(&Secret::new("r1".into()), &[]).await.unwrap();
        assert_eq!(renewed.refresh_token.expose(), "r1");
        assert_eq!(renewed.refresh_expires_in, None);
    }

    #[tokio::test]
    async fn a_401_or_403_is_reported_as_its_status() {
        for status in [401, 403] {
            let (base, _seen) = serve(Canned::status(status, r#"{"error":"invalid"}"#));
            assert_eq!(api(&base).usage(&token()).await, Err(CallError::Status(status)));
        }
    }

    #[tokio::test]
    async fn a_429_carries_its_retry_after() {
        let mut canned = Canned::status(429, "{}");
        canned.headers.push(("Retry-After", "300"));
        let (base, _seen) = serve(canned);
        assert_eq!(
            api(&base).usage(&token()).await,
            Err(CallError::RateLimited {
                retry_after: Some(jiff::SignedDuration::from_secs(300))
            })
        );
    }

    #[tokio::test]
    async fn a_429_without_retry_after_has_none() {
        let (base, _seen) = serve(Canned::status(429, "{}"));
        assert_eq!(
            api(&base).usage(&token()).await,
            Err(CallError::RateLimited { retry_after: None })
        );
    }

    #[tokio::test]
    async fn a_server_error_is_reported_as_its_status() {
        let (base, _seen) = serve(Canned::status(503, "busy"));
        assert_eq!(api(&base).profile(&token()).await, Err(CallError::Status(503)));
    }

    #[tokio::test]
    async fn a_malformed_answer_is_reported_without_its_contents() {
        let (base, _seen) = serve(Canned::json(r#"{"access_token": 7, "secret": "sk-ant-leak"}"#));
        let Err(CallError::BadAnswer(message)) = api(&base).renew(&token(), &[]).await else {
            panic!("expected a bad answer");
        };
        assert!(!message.contains("sk-ant"));
    }

    #[tokio::test]
    async fn an_unreachable_host_is_a_network_error() {
        // Port 9 on localhost has nothing listening.
        let result = api("http://127.0.0.1:9").usage(&token()).await;
        assert!(matches!(result, Err(CallError::Network(_))), "{result:?}");
    }

    #[test]
    fn a_slow_answer_times_out() {
        let mut canned = Canned::json("{}");
        canned.delay = Duration::from_secs(3);
        let (base, _seen) = serve(canned);
        let result: Result<UsageAnswer, CallError> = Http::new().get(
            &url(&base, "/api/oauth/usage"),
            &[],
            std::time::Duration::from_millis(300),
        );
        assert_eq!(result.err(), Some(CallError::Timeout));
    }
}
