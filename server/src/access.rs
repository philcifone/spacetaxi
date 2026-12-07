//! Cloudflare Access JWT verification.
//!
//! When a request passes Cloudflare Access, Cloudflare adds a signed JWT in
//! the `Cf-Access-Jwt-Assertion` header. Verifying it here (signature,
//! audience, issuer, expiry) means the admin port trusts only requests that
//! really came through Access, even if someone reaches the port directly
//! and sets the header themselves.
//!
//! Docs: developers.cloudflare.com/cloudflare-one/identity/authorization-cookie/validating-json/

use jsonwebtoken::{decode, decode_header, Algorithm, DecodingKey, Validation};
use serde::Deserialize;
use std::collections::HashMap;
use std::time::{Duration, Instant};
use tokio::sync::RwLock;

/// Don't refetch the signing keys more often than this, even when a token
/// names a key we don't know (stops a flood of bad tokens hammering Cloudflare).
const MIN_REFRESH: Duration = Duration::from_secs(60);

pub struct AccessVerifier {
    certs_url: String,
    issuer: String,
    audience: String,
    http: reqwest::Client,
    /// Signing keys by key id, plus when they were last fetched
    keys: RwLock<(HashMap<String, DecodingKey>, Option<Instant>)>,
}

#[derive(Deserialize)]
struct Jwks {
    keys: Vec<Jwk>,
}

#[derive(Deserialize)]
struct Jwk {
    kid: String,
    n: String,
    e: String,
}

/// We only need the token to be valid; the claims themselves aren't used.
#[derive(Deserialize)]
struct Claims {}

impl AccessVerifier {
    /// `team` is the Zero Trust team name (the part before
    /// .cloudflareaccess.com); `audience` is the application's AUD tag.
    pub fn new(team: &str, audience: &str) -> Self {
        let issuer = format!("https://{}.cloudflareaccess.com", team);
        Self {
            certs_url: format!("{}/cdn-cgi/access/certs", issuer),
            issuer,
            audience: audience.to_string(),
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(10))
                .build()
                .expect("HTTP client"),
            keys: RwLock::new((HashMap::new(), None)),
        }
    }

    /// True if `token` is a currently valid Access JWT for our application.
    pub async fn verify(&self, token: &str) -> bool {
        let Ok(header) = decode_header(token) else {
            return false;
        };
        let Some(kid) = header.kid else { return false };

        // Find the key; refresh once if it's unknown (Cloudflare rotates keys)
        if !self.keys.read().await.0.contains_key(&kid) {
            self.refresh().await;
        }
        let keys = self.keys.read().await;
        let Some(key) = keys.0.get(&kid) else {
            return false;
        };

        let mut validation = Validation::new(Algorithm::RS256);
        validation.set_audience(&[&self.audience]);
        validation.set_issuer(&[&self.issuer]);
        match decode::<Claims>(token, key, &validation) {
            Ok(_) => true,
            Err(e) => {
                tracing::warn!("rejected Access token: {}", e);
                false
            }
        }
    }

    async fn refresh(&self) {
        let mut keys = self.keys.write().await;
        if keys.1.is_some_and(|t| t.elapsed() < MIN_REFRESH) {
            return;
        }
        keys.1 = Some(Instant::now());
        match self.fetch().await {
            Ok(fresh) => keys.0 = fresh,
            Err(e) => tracing::error!("fetching Access certs from {}: {}", self.certs_url, e),
        }
    }

    async fn fetch(
        &self,
    ) -> Result<HashMap<String, DecodingKey>, Box<dyn std::error::Error + Send + Sync>> {
        let jwks: Jwks = self
            .http
            .get(&self.certs_url)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let mut map = HashMap::new();
        for k in jwks.keys {
            map.insert(k.kid, DecodingKey::from_rsa_components(&k.n, &k.e)?);
        }
        Ok(map)
    }
}
