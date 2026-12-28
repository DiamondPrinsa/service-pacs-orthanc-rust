//! Identity boundary for a future trusted authentication integration.
//!
//! Production request headers are not interpreted as identity. A verified
//! identity middleware may attach `AuthenticatedPrincipal`; local development
//! also has an explicitly gated static bearer-token adapter.

#[derive(Clone)]
pub struct DevelopmentAuthConfig {
    pub token: String,
    pub subject: String,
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
