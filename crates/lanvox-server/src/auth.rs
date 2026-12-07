use argon2::{
    password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
    Argon2,
};
use axum::{
    extract::{FromRequestParts, Query},
    http::{header, request::Parts},
};
use rand::{rngs::OsRng, RngCore};
use sha2::{Digest, Sha256};

use crate::{error::ApiError, models::Account, state::ServerState};

#[derive(Clone)]
pub(crate) struct Authenticated {
    pub account: Account,
    pub expires_at: u64,
    pub token_digest: [u8; 32],
}

/// Query-string credentials are accepted only by the EventSource endpoint.
/// An explicitly supplied Authorization header always takes precedence.
pub(crate) struct EventAuthenticated(pub Authenticated);

impl FromRequestParts<ServerState> for EventAuthenticated {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &ServerState,
    ) -> Result<Self, Self::Rejection> {
        if parts.headers.contains_key(header::AUTHORIZATION) {
            return Authenticated::from_request_parts(parts, state)
                .await
                .map(Self);
        }
        #[derive(serde::Deserialize)]
        struct Credential {
            token: String,
        }
        let Query(credential) =
            Query::<Credential>::try_from_uri(&parts.uri).map_err(|_| ApiError::unauthorized())?;
        state.authenticate(&credential.token).await.map(Self)
    }
}

impl FromRequestParts<ServerState> for Authenticated {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &ServerState,
    ) -> Result<Self, Self::Rejection> {
        let mut values = parts.headers.get_all(header::AUTHORIZATION).iter();
        let value = values.next().ok_or_else(ApiError::unauthorized)?;
        if values.next().is_some() {
            return Err(ApiError::unauthorized());
        }
        let (scheme, token) = value
            .to_str()
            .ok()
            .and_then(|value| value.split_once(' '))
            .ok_or_else(ApiError::unauthorized)?;
        if !scheme.eq_ignore_ascii_case("Bearer") {
            return Err(ApiError::unauthorized());
        }
        state.authenticate(token).await
    }
}

pub(crate) fn canonical_username(username: &str) -> Result<String, ApiError> {
    let username = username.trim().strip_prefix('@').unwrap_or(username.trim());
    if username.is_empty()
        || username.len() > 32
        || !username
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
    {
        return Err(ApiError::bad_request(
            "Username must contain 1-32 ASCII letters, digits, underscores, hyphens, or dots.",
        ));
    }
    Ok(username.to_ascii_lowercase())
}

pub(crate) fn validate_password(password: &str) -> Result<(), ApiError> {
    if password.trim().chars().count() < 4 || password.len() > 1024 {
        return Err(ApiError::bad_request(
            "Password must contain at least 4 non-padding characters and at most 1024 bytes.",
        ));
    }
    Ok(())
}

// Argon2's defaults use Argon2id v19, 19 MiB memory, two passes, one lane.
// Work is scheduled on bounded blocking workers rather than Tokio's I/O threads.
pub(crate) fn hash_password(password: &str) -> Result<String, ApiError> {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|hash| hash.to_string())
        .map_err(ApiError::internal)
}

pub(crate) fn verify_password(password: &str, encoded: &str) -> Result<bool, ApiError> {
    let hash = PasswordHash::new(encoded).map_err(ApiError::internal)?;
    match Argon2::default().verify_password(password.as_bytes(), &hash) {
        Ok(()) => Ok(true),
        Err(argon2::password_hash::Error::Password) => Ok(false),
        Err(error) => Err(ApiError::internal(error)),
    }
}

pub(crate) fn random_hex<const N: usize>() -> String {
    let mut bytes = [0_u8; N];
    OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

// Keep only the digest in memory, never the actual Bearer credential.
pub(crate) fn token_digest(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}
