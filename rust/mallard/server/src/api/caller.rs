use std::{fmt, sync::Arc};

use axum::{extract::FromRequestParts, http::request::Parts};
use mallard_protocol::journeys::Owner;

use super::{
    ApiError,
    access_token::{AccessTokens, TokenError, Verified},
};
use crate::query::App;

const TAILSCALE_LOGIN: &str = "tailscale-user-login";
const TAILSCALE_CAPABILITIES: &str = "tailscale-app-capabilities";
pub const CAPABILITY: &str = "codestrap.me/cap/mallard";

const INVALID_GRANT: ApiError = ApiError::Unauthenticated(
    "The tailnet grant could not identify this caller. Ask the tailnet admin for one Mallard \
        grant with a caller name and the query scope.",
);
const INVALID_AUTHORIZATION: ApiError = ApiError::Unauthenticated(
    "The Authorization header is invalid. Send one Authorization header with Bearer followed by \
        your access token.",
);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrontDoor {
    Tailnet,
    Cloudflare,
}

#[derive(Clone, Debug)]
pub struct Caller {
    pub identity: Identity,
    scopes: &'static [Scope],
    denied_schemas: Vec<String>,
}

#[derive(Clone, Debug)]
pub enum Identity {
    Tailnet { login: String },
    Granted { name: String },
    MallardApi { user: Option<Verified> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    Read,
    Run,
    Edit,
}

impl Caller {
    fn tailnet(login: String, admins: &[String]) -> Self {
        let scopes: &'static [Scope] = if admins.contains(&login) {
            &[Scope::Read, Scope::Run, Scope::Edit]
        } else {
            &[Scope::Read, Scope::Run]
        };
        Self {
            identity: Identity::Tailnet { login },
            scopes,
            denied_schemas: vec![],
        }
    }

    fn granted(header: &str) -> Result<Self, ApiError> {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields, rename_all = "camelCase")]
        struct Grant {
            caller: String,
            scopes: Vec<GrantScope>,
            #[serde(default)]
            deny_schemas: Vec<String>,
        }
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "lowercase")]
        enum GrantScope {
            Query,
        }

        let mut capabilities: serde_json::Map<String, serde_json::Value> =
            serde_json::from_str(header).map_err(|_| INVALID_GRANT)?;
        let grant = match capabilities.remove(CAPABILITY) {
            Some(serde_json::Value::Array(mut grants)) if grants.len() == 1 => grants.remove(0),
            _ => return Err(INVALID_GRANT),
        };
        let grant: Grant = serde_json::from_value(grant).map_err(|_| INVALID_GRANT)?;
        let name = grant.caller.trim();
        if name.is_empty() || grant.scopes.is_empty() {
            return Err(INVALID_GRANT);
        }
        let scopes: &'static [Scope] = &[Scope::Read];
        Ok(Self {
            identity: Identity::Granted {
                name: name.to_owned(),
            },
            scopes,
            denied_schemas: grant
                .deny_schemas
                .iter()
                .map(|s| s.trim().to_lowercase())
                .collect(),
        })
    }

    fn mallard_api(user: Option<Verified>) -> Self {
        Self {
            identity: Identity::MallardApi { user },
            scopes: &[Scope::Read, Scope::Run],
            denied_schemas: vec![],
        }
    }

    pub fn denied_schemas(&self) -> &[String] {
        &self.denied_schemas
    }

    pub fn user(&self) -> Option<&str> {
        match &self.identity {
            Identity::Tailnet { .. } | Identity::Granted { .. } => None,
            Identity::MallardApi { user } => user.as_ref().map(|u| u.subject.as_str()),
        }
    }

    pub fn journey_owner(&self) -> Result<Owner, ApiError> {
        self.require(Scope::Read)?;
        Ok(match &self.identity {
            Identity::Tailnet { login } => Owner::Tailnet {
                login: login.clone(),
            },
            Identity::Granted { name } => {
                let mut denied_schemas = self.denied_schemas.clone();
                denied_schemas.sort_unstable();
                denied_schemas.dedup();
                Owner::Grant {
                    name: name.clone(),
                    denied_schemas,
                }
            }
            Identity::MallardApi { user: Some(user) } => Owner::Cloudflare {
                issuer: user.issuer.clone(),
                subject: user.subject.clone(),
            },
            Identity::MallardApi { user: None } => {
                return Err(ApiError::Forbidden(
                    "Journeys need an individual owner. Send an Authorization header with Bearer followed by your access token.",
                ));
            }
        })
    }

    pub fn token_expiry(&self) -> Option<u64> {
        match &self.identity {
            Identity::MallardApi { user: Some(user) } => Some(user.expires_at),
            _ => None,
        }
    }

    pub fn require(&self, scope: Scope) -> Result<(), ApiError> {
        if self.scopes.contains(&scope) {
            Ok(())
        } else {
            Err(ApiError::Forbidden(match scope {
                Scope::Read => {
                    "This identity lacks query access. Ask the tailnet admin for the query scope."
                }
                Scope::Run => {
                    "This identity lacks transform run access. Use a signed-in tailnet account or the Cloudflare \
                        listener to run transforms."
                }
                Scope::Edit => {
                    "Editing transforms requires a tailnet admin. Sign in through Tailscale Serve with an \
                        account listed in MALLARD_ADMINS."
                }
            }))
        }
    }
}

impl fmt::Display for Caller {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.identity {
            Identity::Tailnet { login } => write!(f, "tailnet:{login}"),
            Identity::Granted { name } => write!(f, "grant:{name}"),
            Identity::MallardApi { .. } => f.write_str("mallard-api"),
        }
    }
}

impl FromRequestParts<App> for Caller {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self, Self::Rejection> {
        let caller = match parts.extensions.get::<FrontDoor>() {
            Some(FrontDoor::Tailnet) => match header(parts, TAILSCALE_LOGIN) {
                Some(login) => Caller::tailnet(login.to_owned(), &app.config.admins),
                None => {
                    let mut sent = parts.headers.get_all(TAILSCALE_CAPABILITIES).iter();
                    let (Some(value), None) = (sent.next(), sent.next()) else {
                        return Err(ApiError::Unauthenticated(
                            "Tailscale Serve supplied neither a login nor a single Mallard grant. \
                                Sign in through the tailnet or ask its admin to check the grant for \
                                this node.",
                        ));
                    };
                    let value = value.to_str().map_err(|_| INVALID_GRANT)?;
                    Caller::granted(value)?
                }
            },
            Some(FrontDoor::Cloudflare) => {
                let tokens = app.tokens.as_ref().ok_or(ApiError::Unauthenticated(
                    "The Cloudflare listener cannot verify callers. Ask the operator to configure \
                        MALLARD_TOKEN_ISSUERS.",
                ))?;
                Caller::mallard_api(operator(parts, tokens).await?)
            }
            None => {
                return Err(ApiError::Unauthenticated(
                    "Mallard could not identify the request listener. Contact the operator with the traceId.",
                ));
            }
        };
        let span = tracing::Span::current();
        span.record("caller", caller.to_string());
        if let Some(user) = caller.user() {
            span.record("enduser.id", user);
        }
        Ok(caller)
    }
}

fn header<'a>(parts: &'a Parts, name: &str) -> Option<&'a str> {
    parts
        .headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|v| !v.is_empty())
}

async fn operator(parts: &Parts, tokens: &Arc<AccessTokens>) -> Result<Option<Verified>, ApiError> {
    let mut sent = parts.headers.get_all("authorization").iter();
    let Some(value) = sent.next() else {
        return Ok(None);
    };
    if sent.next().is_some() {
        return Err(INVALID_AUTHORIZATION);
    }
    let token = value
        .to_str()
        .ok()
        .and_then(|v| v.trim().split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
        .map(|(_, token)| token.trim())
        .filter(|t| !t.is_empty())
        .ok_or(INVALID_AUTHORIZATION)?;
    match tokens.verify(token).await {
        Ok(verified) => Ok(Some(verified)),
        Err(TokenError::Invalid(reason)) => {
            tracing::info!(reason, "refused an access token");
            Err(ApiError::Unauthenticated(
                "The access token did not verify. Sign in again and retry with the new token.",
            ))
        }
        Err(TokenError::KeysUnavailable(reason)) => {
            tracing::warn!(reason, "could not check an access token");
            Err(ApiError::Unavailable)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grant(body: &str) -> String {
        format!(r#"{{"{CAPABILITY}": [{body}]}}"#)
    }

    #[test]
    fn a_grant_names_a_caller_that_may_only_read() {
        let caller = Caller::granted(&grant(
            r#"{"caller": "codex", "scopes": ["query"], "denySchemas": ["Finance"]}"#,
        ))
        .unwrap();
        assert_eq!(caller.to_string(), "grant:codex");
        assert!(caller.require(Scope::Read).is_ok());
        assert!(caller.require(Scope::Run).is_err());
        assert!(caller.require(Scope::Edit).is_err());
        assert_eq!(caller.denied_schemas(), ["finance"]);
        assert_eq!(caller.user(), None);
    }

    #[test]
    fn anything_but_one_well_formed_grant_is_refused() {
        let two = format!(
            r#"{{"{CAPABILITY}": [{{"caller": "a", "scopes": ["query"]}}, {{"caller": "b", "scopes": ["query"]}}]}}"#
        );
        for header in [
            "not json".to_owned(),
            "{}".to_owned(),
            r#"{"example.com/cap/other": [{"caller": "a", "scopes": ["query"]}]}"#.to_owned(),
            format!(r#"{{"{CAPABILITY}": []}}"#),
            format!(r#"{{"{CAPABILITY}": {{"caller": "a", "scopes": ["query"]}}}}"#),
            two,
            grant(r#"{"caller": "codex", "scopes": ["admin"]}"#),
            grant(r#"{"caller": "codex", "scopes": []}"#),
            grant(r#"{"caller": " ", "scopes": ["query"]}"#),
            grant(r#"{"scopes": ["query"]}"#),
            grant(r#"{"caller": "codex", "scopes": ["query"], "denySchema": ["finance"]}"#),
        ] {
            assert!(
                matches!(Caller::granted(&header), Err(ApiError::Unauthenticated(_))),
                "{header}"
            );
        }
    }
}
