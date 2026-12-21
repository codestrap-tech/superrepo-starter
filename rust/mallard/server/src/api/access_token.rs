use std::{
    collections::HashMap,
    sync::RwLock,
    time::{Duration, Instant},
};

use jsonwebtoken::{
    Algorithm, DecodingKey, Validation,
    jwk::{AlgorithmParameters, Jwk, KeyAlgorithm, PublicKeyUse},
};
use serde::Deserialize;
use tokio::sync::Mutex;

use crate::config::TokenIssuer;

const LEEWAY: Duration = Duration::from_secs(30);
const FRESH_FOR: Duration = Duration::from_secs(600);
const STALE_FOR: Duration = Duration::from_secs(24 * 3600);
const FETCH_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_JWKS_BYTES: usize = 256 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum TokenError {
    #[error("{0}")]
    Invalid(String),
    #[error("the token issuer's keys are unavailable: {0}")]
    KeysUnavailable(String),
}

#[derive(Clone, Debug)]
pub struct Verified {
    pub subject: String,
    pub issuer: String,
    pub expires_at: u64,
}

pub struct AccessTokens {
    issuers: Vec<TokenIssuer>,
    http: reqwest::Client,
    refetch_after: Duration,
    key_sets: HashMap<String, KeySource>,
}

#[derive(Default)]
struct KeySource {
    set: RwLock<KeySet>,
    fetching: Mutex<()>,
}

#[derive(Default)]
struct KeySet {
    keys: HashMap<String, DecodingKey>,
    fetched_at: Option<Instant>,
    tried_at: Option<Instant>,
    failure: Option<String>,
}

impl KeySet {
    fn fresh(&self, kid: &str, now: Instant) -> Option<DecodingKey> {
        self.fetched_at
            .filter(|t| now.saturating_duration_since(*t) < FRESH_FOR)
            .and_then(|_| self.keys.get(kid).cloned())
    }

    fn fetch_due(&self, now: Instant, refetch_after: Duration) -> bool {
        self.tried_at
            .is_none_or(|t| now.saturating_duration_since(t) >= refetch_after)
    }

    fn lookup(&self, kid: &str, now: Instant) -> Result<DecodingKey, TokenError> {
        let usable = self
            .fetched_at
            .is_some_and(|t| now.saturating_duration_since(t) < STALE_FOR);
        match (usable.then(|| self.keys.get(kid)).flatten(), &self.failure) {
            (Some(key), _) => Ok(key.clone()),
            (None, Some(failure)) => Err(TokenError::KeysUnavailable(failure.clone())),
            (None, None) if usable => Err(TokenError::Invalid(format!("unknown key {kid}"))),
            (None, None) => Err(TokenError::KeysUnavailable("no keys fetched yet".into())),
        }
    }
}

#[derive(Deserialize)]
struct Claimed {
    iss: String,
}

#[derive(Deserialize)]
struct Claims {
    sub: String,
    exp: f64,
}

fn invalid(what: &str, err: impl std::fmt::Display) -> TokenError {
    TokenError::Invalid(format!("{what}: {err}"))
}

impl AccessTokens {
    pub fn new(issuers: Vec<TokenIssuer>, refetch_after: Duration) -> anyhow::Result<Self> {
        let http = reqwest::Client::builder()
            .timeout(FETCH_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        let key_sets = issuers
            .iter()
            .map(|i| (i.jwks.clone(), KeySource::default()))
            .collect();
        Ok(Self {
            issuers,
            http,
            refetch_after,
            key_sets,
        })
    }

    pub async fn verify(&self, token: &str) -> Result<Verified, TokenError> {
        let header = jsonwebtoken::decode_header(token).map_err(|e| invalid("header", e))?;
        if header.alg != Algorithm::RS256 {
            return Err(TokenError::Invalid(format!(
                "algorithm {:?} is not accepted",
                header.alg
            )));
        }
        let kid = header
            .kid
            .ok_or_else(|| TokenError::Invalid("no key ID".into()))?;
        let claimed: Claimed = jsonwebtoken::dangerous::insecure_decode_claims(token)
            .map_err(|e| invalid("claims", e))?;
        let issuer = self
            .issuers
            .iter()
            .find(|i| i.issuer == claimed.iss)
            .ok_or_else(|| {
                TokenError::Invalid(format!("issuer {} is not accepted", claimed.iss))
            })?;
        let key = self.key(&issuer.jwks, &kid).await?;

        let mut validation = Validation::new(Algorithm::RS256);
        validation.leeway = LEEWAY.as_secs();
        validation.validate_nbf = true;
        validation.set_issuer(&[&issuer.issuer]);
        if issuer.audiences.is_empty() {
            validation.set_required_spec_claims(&["exp", "iss", "sub"]);
            validation.validate_aud = false;
        } else {
            validation.set_required_spec_claims(&["exp", "iss", "sub", "aud"]);
            validation.set_audience(&issuer.audiences);
        }
        let claims = jsonwebtoken::decode::<Claims>(token, &key, &validation)
            .map_err(|e| invalid("token", e))?
            .claims;
        if claims.sub.is_empty() {
            return Err(TokenError::Invalid("empty subject".into()));
        }
        Ok(Verified {
            subject: claims.sub,
            issuer: issuer.issuer.clone(),
            expires_at: claims.exp.round() as u64,
        })
    }

    async fn key(&self, url: &str, kid: &str) -> Result<DecodingKey, TokenError> {
        self.key_at(url, kid, Instant::now).await
    }

    async fn key_at(
        &self,
        url: &str,
        kid: &str,
        now: impl Fn() -> Instant,
    ) -> Result<DecodingKey, TokenError> {
        let source = self
            .key_sets
            .get(url)
            .ok_or_else(|| TokenError::KeysUnavailable(format!("no key source for {url}")))?;
        let read = || source.set.read().unwrap_or_else(|e| e.into_inner());
        if let Some(key) = read().fresh(kid, now()) {
            return Ok(key);
        }
        let _fetching = source.fetching.lock().await;
        let due = {
            let set = read();
            if let Some(key) = set.fresh(kid, now()) {
                return Ok(key);
            }
            set.fetch_due(now(), self.refetch_after)
        };
        if due {
            let fetched = self.fetch(url).await;
            let mut set = source.set.write().unwrap_or_else(|e| e.into_inner());
            set.tried_at = Some(now());
            match fetched {
                Ok(keys) => {
                    set.keys = keys;
                    set.fetched_at = set.tried_at;
                    set.failure = None;
                }
                Err(err) => {
                    let err = format!("{err:#}");
                    tracing::warn!(jwks = url, error = %err, "could not fetch the token keys");
                    set.failure = Some(err);
                }
            }
        }
        read().lookup(kid, now())
    }

    async fn fetch(&self, url: &str) -> anyhow::Result<HashMap<String, DecodingKey>> {
        #[derive(Deserialize)]
        struct RawSet {
            keys: Vec<serde_json::Value>,
        }
        let mut response = self.http.get(url).send().await?.error_for_status()?;
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            body.extend_from_slice(&chunk);
            anyhow::ensure!(
                body.len() <= MAX_JWKS_BYTES,
                "the key set is over {MAX_JWKS_BYTES} bytes"
            );
        }
        let raw: RawSet = serde_json::from_slice(&body)?;
        let mut keys = HashMap::new();
        for value in raw.keys {
            let Ok(jwk) = serde_json::from_value::<Jwk>(value) else {
                continue;
            };
            let signing = jwk
                .common
                .public_key_use
                .as_ref()
                .is_none_or(|u| *u == PublicKeyUse::Signature);
            let rs256 = jwk
                .common
                .key_algorithm
                .is_none_or(|a| a == KeyAlgorithm::RS256);
            let rsa = matches!(jwk.algorithm, AlgorithmParameters::RSA(_));
            let (true, true, true, Some(kid)) = (signing, rs256, rsa, &jwk.common.key_id) else {
                continue;
            };
            match DecodingKey::from_jwk(&jwk) {
                Ok(key) => {
                    keys.insert(kid.clone(), key);
                }
                Err(err) => tracing::warn!(jwks = url, kid, error = %err, "skipped a key"),
            }
        }
        Ok(keys)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOWN: &str = "http://127.0.0.1:9/jwks";

    fn tokens(set: KeySet) -> AccessTokens {
        let tokens = AccessTokens::new(
            vec![TokenIssuer {
                issuer: "https://issuer.test".into(),
                jwks: DOWN.into(),
                audiences: vec![],
            }],
            crate::config::DEFAULT_JWKS_REFETCH_AFTER,
        )
        .unwrap();
        *tokens.key_sets[DOWN].set.write().unwrap() = set;
        tokens
    }

    fn fetched(at: Instant) -> KeySet {
        let key = DecodingKey::from_rsa_components("AQAB", "AQAB").unwrap();
        KeySet {
            keys: HashMap::from([("a".to_owned(), key)]),
            fetched_at: Some(at),
            tried_at: Some(at),
            failure: None,
        }
    }

    fn unavailable(result: Result<DecodingKey, TokenError>) -> bool {
        matches!(result, Err(TokenError::KeysUnavailable(_)))
    }

    #[tokio::test]
    async fn keys_from_the_last_day_verify_while_the_issuer_is_down() {
        let t0 = Instant::now();
        let tokens = tokens(fetched(t0));
        let later = || t0 + Duration::from_secs(2 * 3600);
        assert!(tokens.key_at(DOWN, "a", later).await.is_ok());
        let failure = tokens.key_sets[DOWN].set.read().unwrap().failure.clone();
        assert!(
            failure.is_some(),
            "the stale key was used after a failed fetch"
        );
        assert!(unavailable(tokens.key_at(DOWN, "b", later).await));
        let next_day = || t0 + Duration::from_secs(25 * 3600);
        assert!(unavailable(tokens.key_at(DOWN, "a", next_day).await));
    }

    #[tokio::test]
    async fn fresh_keys_need_no_fetch_and_unknown_keys_refetch_at_most_every_ten_seconds() {
        let t0 = Instant::now();
        let tokens = tokens(fetched(t0));
        let soon = || t0 + Duration::from_secs(5);
        assert!(tokens.key_at(DOWN, "a", soon).await.is_ok());
        assert!(matches!(
            tokens.key_at(DOWN, "b", soon).await,
            Err(TokenError::Invalid(_))
        ));
        assert_eq!(tokens.key_sets[DOWN].set.read().unwrap().tried_at, Some(t0));
        let later = || t0 + Duration::from_secs(11);
        assert!(unavailable(tokens.key_at(DOWN, "b", later).await));
        let stale = || t0 + Duration::from_secs(700);
        assert!(tokens.key_at(DOWN, "a", stale).await.is_ok());
        assert_eq!(
            tokens.key_sets[DOWN].set.read().unwrap().tried_at,
            Some(stale())
        );
    }
}
