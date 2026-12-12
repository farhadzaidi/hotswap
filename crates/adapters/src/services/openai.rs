//! OpenAI's endpoints for Codex: ChatGPT usage with the reset credits, spending a credit, token renewal,
//! and reading a token's claims.

use std::time::Duration;

use base64::Engine as _;
use base64::alphabet::URL_SAFE;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use hotswap_core::secret::Secret;
use hotswap_core::service::CallError;
use hotswap_core::settings::Endpoints;
use hotswap_core::usage::resets::{Grant, Resets, SpendAnswer};
use hotswap_core::usage::{Usage, UsageReport, Window};
use hotswap_engine::ports::{OpenAi, RenewedTokens};
use jiff::Timestamp;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::json;
use crate::services::http::{
    API_TIMEOUT, AUTHORIZATION, Http, JSON_MEDIA_TYPE, REFRESH_GRANT, TOKEN_TIMEOUT, TokenAnswer, bearer, call,
    request_id, url,
};

/// The time the credit list gets, as Codex gives it.
const CREDITS_TIMEOUT: Duration = Duration::from_secs(5);
const ACCEPT: (&str, &str) = ("accept", JSON_MEDIA_TYPE);
/// The header that names the ChatGPT workspace a call is for.
const WORKSPACE: &str = "chatgpt-account-id";

const CHATGPT: &str = "https://chatgpt.com";
const TOKEN: &str = "https://auth.openai.com";
/// The Codex CLI's OAuth client, which issued the tokens being renewed.
const CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
const SCOPE: &str = "openid profile email";
/// A window this long or shorter is the 5-hour window; any longer one is the weekly window.
const DAY_SECONDS: i64 = 24 * 60 * 60;

/// JWT segments are URL-safe base64, normally unpadded.
const JWT_BASE64: GeneralPurpose = GeneralPurpose::new(
    &URL_SAFE,
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

pub struct OpenAiApi {
    http: Http,
    usage_url: String,
    credits_url: String,
    consume_url: String,
    token_url: String,
}

impl OpenAiApi {
    /// The real hosts, unless `endpoints` replaces them.
    pub(crate) fn new(endpoints: &Endpoints) -> Self {
        let chatgpt = endpoints.chatgpt.as_deref().unwrap_or(CHATGPT);
        Self {
            http: Http::new(),
            usage_url: url(chatgpt, "/backend-api/wham/usage"),
            credits_url: url(chatgpt, "/backend-api/wham/rate-limit-reset-credits"),
            consume_url: url(chatgpt, "/backend-api/wham/rate-limit-reset-credits/consume"),
            token_url: url(endpoints.openai_token.as_deref().unwrap_or(TOKEN), "/oauth/token"),
        }
    }

    /// GETs a ChatGPT backend URL with the login's token and workspace, as Codex does.
    async fn get<T: DeserializeOwned + Send + 'static>(
        &self,
        url: &str,
        access_token: &Secret<String>,
        workspace: &str,
        timeout: Duration,
    ) -> Result<T, CallError> {
        let (http, url, authorization, workspace) = (
            self.http.clone(),
            url.to_owned(),
            bearer(access_token),
            workspace.to_owned(),
        );
        call(move || {
            let headers = [
                (AUTHORIZATION, authorization.expose().as_str()),
                (WORKSPACE, workspace.as_str()),
                ACCEPT,
            ];
            http.get(&url, &headers, timeout)
        })
        .await
    }

    /// The account's credits from Codex's list, or `None` when the list can't be read: an unknown inventory
    /// is never read as an empty one.
    async fn credits(&self, access_token: &Secret<String>, workspace: &str) -> Option<Vec<Grant>> {
        let list: Value = self
            .get(&self.credits_url, access_token, workspace, CREDITS_TIMEOUT)
            .await
            .ok()?;
        let mut grants = Vec::new();
        for credit in list["credits"].as_array()? {
            let (id, reset_type, status) = (
                credit["id"].as_str()?,
                credit["reset_type"].as_str()?,
                credit["status"].as_str()?,
            );
            let expires_at = match &credit["expires_at"] {
                Value::Null => None,
                Value::String(text) => Some(text.parse::<Timestamp>().ok()?),
                _ => return None,
            };
            if status != "available" {
                continue;
            }
            grants.push(Grant {
                id: id.to_owned(),
                service_type: Some(reset_type.to_owned()),
                label: credit["title"]
                    .as_str()
                    .filter(|title| !title.is_empty())
                    .map(str::to_owned),
                count: 1,
                ends_at: expires_at,
                ..Grant::default()
            });
        }
        Some(grants)
    }
}

impl OpenAi for OpenAiApi {
    async fn usage(&self, access_token: &Secret<String>, workspace: &str) -> Result<UsageReport, CallError> {
        let answer: UsageAnswer = self.get(&self.usage_url, access_token, workspace, API_TIMEOUT).await?;
        let held = answer
            .rate_limit_reset_credits
            .as_ref()
            .and_then(|credits| count(&credits["available_count"]));
        // The credits are listed only for an account that holds some, which saves a call for the others.
        let resets = match held {
            None => None,
            Some(0) => Some(Vec::new()),
            Some(_) => self.credits(access_token, workspace).await,
        }
        .map(|grants| Resets {
            grants,
            usable_count: answer
                .rate_limit_reset_credits
                .as_ref()
                .and_then(|credits| count(&credits["applicable_available_count"])),
        });
        // A count whose credits couldn't be listed is still the count.
        let unlisted_resets = held.filter(|_| resets.is_none());
        let mut usage = Usage::default();
        let limits = answer.rate_limit.unwrap_or_default();
        for answer in [limits.primary_window, limits.secondary_window].into_iter().flatten() {
            let slot = if answer
                .limit_window_seconds
                .is_some_and(|seconds| seconds <= DAY_SECONDS)
            {
                &mut usage.five_hour
            } else {
                &mut usage.weekly
            };
            slot.get_or_insert(Window {
                used_percent: answer.used_percent,
                resets_at: answer.reset_at.and_then(|at| Timestamp::from_second(at).ok()),
            });
        }
        let plan = answer
            .plan_type
            .as_ref()
            .and_then(Value::as_str)
            .filter(|plan| !plan.is_empty())
            .map(str::to_owned);
        Ok(UsageReport {
            usage,
            fable: None,
            plan,
            resets,
            unlisted_resets,
        })
    }

    async fn spend_reset(
        &self,
        access_token: &Secret<String>,
        workspace: &str,
        credit: &str,
    ) -> Result<SpendAnswer, CallError> {
        let body = json::to_bytes(&ConsumeRequest {
            redeem_request_id: request_id()?,
            credit_id: credit,
        });
        let (http, url, authorization, workspace) = (
            self.http.clone(),
            self.consume_url.clone(),
            bearer(access_token),
            workspace.to_owned(),
        );
        let answer: ConsumeAnswer = call(move || {
            let headers = [
                (AUTHORIZATION, authorization.expose().as_str()),
                (WORKSPACE, workspace.as_str()),
                ACCEPT,
            ];
            http.post(&url, &headers, &body, API_TIMEOUT)
        })
        .await?;
        Ok(match answer.code.as_deref() {
            Some("reset") => SpendAnswer::Spent {
                cleared: Vec::new(),
                windows_reset: answer.windows_reset,
            },
            other => SpendAnswer::Refused {
                answer: other.unwrap_or("unknown").to_owned(),
                reason: None,
            },
        })
    }

    async fn renew(&self, refresh_token: &Secret<String>) -> Result<RenewedTokens, CallError> {
        let body = Secret::new(json::to_bytes(&RenewRequest {
            client_id: CLIENT_ID,
            grant_type: REFRESH_GRANT,
            refresh_token: refresh_token.expose(),
            scope: SCOPE,
        }));
        let (http, url, old) = (self.http.clone(), self.token_url.clone(), refresh_token.clone());
        let answer: TokenAnswer = call(move || http.post_json(&url, &body, TOKEN_TIMEOUT)).await?;
        Ok(answer.renewed(old))
    }

    fn claims(&self, token: &Secret<String>) -> Option<serde_json::Value> {
        let mut segments = token.expose().split('.');
        let (Some(_header), Some(payload), Some(_signature)) = (segments.next(), segments.next(), segments.next())
        else {
            return None;
        };
        let payload = JWT_BASE64.decode(payload).ok()?;
        serde_json::from_slice(&payload)
            .ok()
            .filter(serde_json::Value::is_object)
    }
}

#[derive(Serialize)]
struct RenewRequest<'a> {
    client_id: &'static str,
    grant_type: &'static str,
    refresh_token: &'a str,
    scope: &'static str,
}

#[derive(Deserialize)]
struct UsageAnswer {
    rate_limit: Option<RateLimit>,
    /// Read apart from the windows, so a malformed count leaves them readable.
    rate_limit_reset_credits: Option<Value>,
    /// Read apart from the windows too, so a plan of another shape leaves them readable.
    plan_type: Option<Value>,
}

#[derive(Serialize)]
struct ConsumeRequest<'a> {
    redeem_request_id: String,
    credit_id: &'a str,
}

#[derive(Deserialize)]
struct ConsumeAnswer {
    code: Option<String>,
    windows_reset: Option<u32>,
}

/// A count of 0 or more, or `None` when the value isn't one.
fn count(value: &Value) -> Option<u32> {
    value.as_u64().and_then(|count| u32::try_from(count).ok())
}

#[derive(Default, Deserialize)]
struct RateLimit {
    primary_window: Option<WindowAnswer>,
    secondary_window: Option<WindowAnswer>,
}

#[derive(Deserialize)]
struct WindowAnswer {
    used_percent: f64,
    /// Seconds since the epoch.
    reset_at: Option<i64>,
    limit_window_seconds: Option<i64>,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::services::http::tests::{Canned, serve, serve_each};

    fn api(base: &str) -> OpenAiApi {
        OpenAiApi::new(&Endpoints {
            chatgpt: Some(base.to_owned()),
            openai_token: Some(base.to_owned()),
            ..Endpoints::default()
        })
    }

    fn token() -> Secret<String> {
        Secret::new("eyJ.access.sig".into())
    }

    #[tokio::test]
    async fn usage_sorts_windows_by_their_length() {
        let (base, seen) = serve(Canned::json(
            r#"{"plan_type":"plus","rate_limit":{
                "primary_window":{"used_percent":12,"limit_window_seconds":604800,"reset_at":1794067200},
                "secondary_window":{"used_percent":55.5,"limit_window_seconds":18000,"reset_at":1793998800}}}"#,
        ));
        let usage = api(&base).usage(&token(), "ws-1").await.unwrap().usage;
        assert_eq!(
            usage.five_hour,
            Some(Window {
                used_percent: 55.5,
                resets_at: Some(Timestamp::from_second(1_793_998_800).unwrap()),
            })
        );
        assert_eq!(usage.weekly.unwrap().used_percent, 12.0);
        let seen = seen.recv().unwrap();
        assert_eq!(
            (seen.method.as_str(), seen.path.as_str()),
            ("GET", "/backend-api/wham/usage")
        );
        assert_eq!(seen.header("authorization"), Some("Bearer eyJ.access.sig"));
        assert_eq!(seen.header("chatgpt-account-id"), Some("ws-1"));
    }

    #[tokio::test]
    async fn a_plan_with_only_a_weekly_window_has_no_five_hour_window() {
        let (base, _seen) = serve(Canned::json(
            r#"{"rate_limit":{"primary_window":{"used_percent":3,"limit_window_seconds":604800},"secondary_window":null}}"#,
        ));
        let report = api(&base).usage(&token(), "ws").await.unwrap();
        assert_eq!(report.usage.five_hour, None);
        assert_eq!(report.usage.weekly.unwrap().resets_at, None);
        assert_eq!(report.resets, None, "no count means the credits are unknown");
        assert_eq!(report.plan, None);
    }

    #[tokio::test]
    async fn the_plan_is_read_as_the_service_names_it_and_one_of_another_shape_is_left_out() {
        let plan_of = async |plan: &str| {
            let (base, _seen) = serve(Canned::json(Box::leak(
                format!(r#"{{{WEEKLY},"plan_type":{plan}}}"#).into_boxed_str(),
            )));
            api(&base).usage(&token(), "ws").await.unwrap()
        };
        let named = plan_of(r#""self_serve_business_prolite""#).await;
        assert_eq!(named.plan.as_deref(), Some("self_serve_business_prolite"));
        assert!(named.usage.weekly.is_some());
        for odd in ["7", r#""""#, "null"] {
            let report = plan_of(odd).await;
            assert_eq!(report.plan, None, "{odd}");
            assert!(report.usage.weekly.is_some(), "{odd}");
        }
    }

    const WEEKLY: &str = r#""rate_limit":{"primary_window":{"used_percent":3,"limit_window_seconds":604800}}"#;

    fn usage_with_credits(credits: &str) -> &'static str {
        Box::leak(format!(r#"{{{WEEKLY},"plan_type":"plus","rate_limit_reset_credits":{credits}}}"#).into_boxed_str())
    }

    #[tokio::test]
    async fn an_account_with_credits_has_them_listed_from_codexs_reset_list() {
        let (base, seen) = serve_each(vec![
            Canned::json(usage_with_credits(
                r#"{"available_count":2,"applicable_available_count":1}"#,
            )),
            Canned::json(
                r#"{"available_count":2,"credits":[
                    {"id":"c1","reset_type":"codex_rate_limits","status":"available","granted_at":"2026-11-01T00:00:00Z","expires_at":"2026-12-10T22:00:00Z","title":"Rate limit reset","description":null},
                    {"id":"c2","reset_type":"codex_rate_limits","status":"available","expires_at":null,"title":""},
                    {"id":"c3","reset_type":"codex_rate_limits","status":"redeemed","expires_at":null}]}"#,
            ),
        ]);
        let resets = api(&base).usage(&token(), "ws-1").await.unwrap().resets.unwrap();
        let credit = |id: &str, label: Option<&str>, ends_at: Option<&str>| Grant {
            id: id.into(),
            service_type: Some("codex_rate_limits".into()),
            label: label.map(str::to_owned),
            count: 1,
            ends_at: ends_at.map(|at| at.parse().unwrap()),
            ..Grant::default()
        };
        assert_eq!(
            resets,
            Resets {
                grants: vec![
                    credit("c1", Some("Rate limit reset"), Some("2026-12-10T22:00:00Z")),
                    credit("c2", None, None),
                ],
                usable_count: Some(1),
            }
        );
        assert_eq!(seen.recv().unwrap().path, "/backend-api/wham/usage");
        let list = seen.recv().unwrap();
        assert_eq!(
            (list.method.as_str(), list.path.as_str()),
            ("GET", "/backend-api/wham/rate-limit-reset-credits")
        );
        assert_eq!(list.header("chatgpt-account-id"), Some("ws-1"));
        assert_eq!(list.header("authorization"), Some("Bearer eyJ.access.sig"));
    }

    #[tokio::test]
    async fn an_account_without_credits_holds_none_without_another_call() {
        let (base, seen) = serve_each(vec![Canned::json(usage_with_credits(r#"{"available_count":0}"#))]);
        let resets = api(&base).usage(&token(), "ws").await.unwrap().resets;
        assert_eq!(resets, Some(Resets::default()));
        assert!(seen.recv().is_ok());
        assert!(seen.try_recv().is_err());
    }

    #[tokio::test]
    async fn a_bad_count_or_an_unreadable_list_leaves_the_credits_unknown_keeping_a_good_count() {
        for credits in [
            "null",
            r#"{"available_count":-1}"#,
            r#"{"available_count":1.5}"#,
            r#"{"available_count":"2"}"#,
        ] {
            let (base, _seen) = serve(Canned::json(usage_with_credits(credits)));
            let report = api(&base).usage(&token(), "ws").await.unwrap();
            assert_eq!((report.resets, report.unlisted_resets), (None, None), "{credits}");
            assert!(report.usage.weekly.is_some());
        }
        for list in [
            Canned::status(500, "{}"),
            Canned::json(r#"{"credits":"none"}"#),
            Canned::json(r#"{"credits":[{"id":"c1","status":"available"}]}"#),
            Canned::json(r#"{"credits":[{"id":"c1","reset_type":"x","status":"available","expires_at":"soon"}]}"#),
        ] {
            let (base, _seen) = serve_each(vec![Canned::json(usage_with_credits(r#"{"available_count":2}"#)), list]);
            let report = api(&base).usage(&token(), "ws").await.unwrap();
            assert_eq!((report.resets, report.unlisted_resets), (None, Some(2)));
        }
    }

    #[tokio::test]
    async fn a_spend_sends_codexs_consume_request_for_the_credit() {
        let (base, seen) = serve(Canned::json(r#"{"code":"reset","windows_reset":2}"#));
        assert_eq!(
            api(&base).spend_reset(&token(), "ws-1", "c1").await,
            Ok(SpendAnswer::Spent {
                cleared: vec![],
                windows_reset: Some(2),
            })
        );
        let seen = seen.recv().unwrap();
        assert_eq!(
            (seen.method.as_str(), seen.path.as_str()),
            ("POST", "/backend-api/wham/rate-limit-reset-credits/consume")
        );
        assert_eq!(seen.header("chatgpt-account-id"), Some("ws-1"));
        assert_eq!(seen.header("content-type"), Some("application/json"));
        assert_eq!(seen.header("accept"), Some("application/json"));
        let body: serde_json::Value = serde_json::from_str(&seen.body).unwrap();
        assert_eq!(body["credit_id"], "c1");
        assert_eq!(body["redeem_request_id"].as_str().map(str::len), Some(36));
    }

    #[tokio::test]
    async fn a_spend_that_resets_nothing_passes_on_codexs_answer() {
        let (base, _seen) = serve(Canned::json(r#"{"code":"nothing_to_reset"}"#));
        assert_eq!(
            api(&base).spend_reset(&token(), "ws", "c1").await,
            Ok(SpendAnswer::Refused {
                answer: "nothing_to_reset".into(),
                reason: None,
            })
        );
    }

    #[tokio::test]
    async fn renewal_sends_the_codex_client_and_scope() {
        let (base, seen) = serve(Canned::json(
            r#"{"id_token":"i2","access_token":"a2","refresh_token":"r2"}"#,
        ));
        let renewed = api(&base).renew(&Secret::new("r1".into())).await.unwrap();
        assert_eq!(renewed.access_token.expose(), "a2");
        assert_eq!(renewed.refresh_token.expose(), "r2");
        assert_eq!(renewed.id_token.unwrap().expose(), "i2");
        assert_eq!(renewed.expires_in, None);
        let seen = seen.recv().unwrap();
        assert_eq!((seen.method.as_str(), seen.path.as_str()), ("POST", "/oauth/token"));
        let body: serde_json::Value = serde_json::from_str(&seen.body).unwrap();
        assert_eq!(
            body,
            json!({"client_id": CLIENT_ID, "grant_type": "refresh_token", "refresh_token": "r1", "scope": "openid profile email"})
        );
    }

    #[tokio::test]
    async fn a_rejected_renewal_is_reported_as_its_status() {
        let (base, _seen) = serve(Canned::status(400, r#"{"error":"invalid_grant"}"#));
        assert_eq!(api(&base).renew(&token()).await.err(), Some(CallError::Status(400)));
    }

    #[tokio::test]
    async fn a_429_on_usage_carries_its_retry_after() {
        let mut canned = Canned::status(429, "");
        canned.headers.push(("Retry-After", "60"));
        let (base, _seen) = serve(canned);
        assert_eq!(
            api(&base).usage(&token(), "ws").await,
            Err(CallError::RateLimited {
                retry_after: Some(jiff::SignedDuration::from_secs(60))
            })
        );
    }

    fn jwt(claims: &serde_json::Value) -> Secret<String> {
        let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(serde_json::to_vec(claims).unwrap());
        Secret::new(format!("eyJhbGciOiJSUzI1NiJ9.{payload}.c2ln"))
    }

    #[test]
    fn a_tokens_claims_are_read_without_checking_its_signature() {
        let claims =
            json!({"sub": "user-1", "email": "w@x.com", "https://api.openai.com/auth": {"chatgpt_account_id": "ws"}});
        assert_eq!(api("http://unused").claims(&jwt(&claims)), Some(claims));
    }

    #[test]
    fn something_that_is_not_a_token_has_no_claims() {
        let api = api("http://unused");
        for text in ["", "abc", "a.!!!.c", "a.bm90IGpzb24.c"] {
            assert_eq!(api.claims(&Secret::new(text.into())), None, "{text}");
        }
    }
}
