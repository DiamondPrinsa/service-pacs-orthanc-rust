//! Local account authentication and request identity.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier, password_hash::SaltString};

#[derive(Clone)]
pub struct DevelopmentAuthConfig {
    pub token: String,
    pub subject: String,
}

#[derive(Clone)]
pub struct LocalAccountConfig {
    pub username: String,
    pub password: String,
}

impl std::fmt::Debug for LocalAccountConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LocalAccountConfig")
            .field("username", &self.username)
            .field("password", &"[REDACTED]")
            .finish()
    }
}

const SESSION_LIFETIME: Duration = Duration::from_secs(8 * 60 * 60);
const LOGIN_FAILURE_WINDOW: Duration = Duration::from_secs(60);
const LOGIN_BLOCK_DURATION: Duration = Duration::from_secs(60);

#[derive(Clone)]
pub struct LocalAuthService {
    username: String,
    password_hash: String,
    sessions: Arc<Mutex<HashMap<String, Instant>>>,
    login_guard: Arc<Mutex<LoginGuard>>,
}

struct LoginGuard {
    failures: u8,
    window_started: Instant,
    blocked_until: Option<Instant>,
}

impl LocalAuthService {
    pub fn new(config: &LocalAccountConfig) -> Result<Self, argon2::password_hash::Error> {
        let salt = SaltString::encode_b64(&uuid::Uuid::new_v4().into_bytes())?;
        let password_hash = Argon2::default()
            .hash_password(config.password.as_bytes(), &salt)?
            .to_string();
        Ok(Self {
            username: config.username.clone(),
            password_hash,
            sessions: Arc::new(Mutex::new(HashMap::new())),
            login_guard: Arc::new(Mutex::new(LoginGuard {
                failures: 0,
                window_started: Instant::now(),
                blocked_until: None,
            })),
        })
    }

    pub fn login(&self, username: &str, password: &str) -> Option<String> {
        let now = Instant::now();
        let mut guard = self.login_guard.lock().ok()?;
        if guard.blocked_until.is_some_and(|until| until > now) {
            return None;
        }
        if now.duration_since(guard.window_started) > LOGIN_FAILURE_WINDOW {
            guard.failures = 0;
            guard.window_started = now;
            guard.blocked_until = None;
        }
        let parsed = PasswordHash::new(&self.password_hash).ok()?;
        if username != self.username
            || Argon2::default()
                .verify_password(password.as_bytes(), &parsed)
                .is_err()
        {
            guard.failures = guard.failures.saturating_add(1);
            if guard.failures >= 5 {
                guard.blocked_until = Some(now + LOGIN_BLOCK_DURATION);
                guard.failures = 0;
                guard.window_started = now;
            }
            return None;
        }
        guard.failures = 0;
        guard.blocked_until = None;
        drop(guard);
        let token = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let mut sessions = self.sessions.lock().ok()?;
        sessions.retain(|_, expires| *expires > Instant::now());
        sessions.insert(token.clone(), Instant::now() + SESSION_LIFETIME);
        Some(token)
    }

    pub fn is_valid_session(&self, token: &str) -> bool {
        let Ok(mut sessions) = self.sessions.lock() else {
            return false;
        };
        match sessions.get(token).copied() {
            Some(expires) if expires > Instant::now() => true,
            Some(_) => {
                sessions.remove(token);
                false
            }
            None => false,
        }
    }

    pub fn logout(&self, token: &str) {
        if let Ok(mut sessions) = self.sessions.lock() {
            sessions.remove(token);
        }
    }

    pub fn username(&self) -> &str {
        &self.username
    }
}

impl std::fmt::Debug for DevelopmentAuthConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("DevelopmentAuthConfig")
            .field("token", &"[REDACTED]")
            .field("subject", &self.subject)
            .finish()
    }
}

#[derive(Clone)]
pub struct AuthenticatedPrincipal {
    // Populated and consumed by the future trusted identity integration.
    #[allow(dead_code)]
    pub subject: String,
}

impl std::fmt::Debug for AuthenticatedPrincipal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AuthenticatedPrincipal")
            .field("subject", &"[REDACTED]")
            .finish()
    }
}
