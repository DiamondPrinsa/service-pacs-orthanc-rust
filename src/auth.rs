//! Identity boundary for a future trusted authentication integration.
//!
//! No request headers are interpreted as identity in this milestone. A trusted
//! authentication middleware may attach `AuthenticatedPrincipal` later.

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
