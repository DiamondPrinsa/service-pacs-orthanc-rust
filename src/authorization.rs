//! Fail-closed, testable authorization interface for protected PACS searches.

use crate::auth::AuthenticatedPrincipal;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    SearchStudies,
    ReadStudy,
    ListSeries,
    ListInstances,
    ReadInstanceMetadata,
    ReadInstanceContent,
}

#[derive(Clone, Eq, PartialEq)]
pub enum Resource {
    StudySearch {
        patient_id: Option<String>,
    },
    Study {
        study_uid: String,
    },
    Series {
        study_uid: String,
    },
    InstancesInSeries {
        study_uid: String,
        series_uid: String,
    },
    InstanceMetadata {
        study_uid: String,
        series_uid: String,
        instance_uid: String,
    },
    InstanceContent {
        study_uid: String,
        series_uid: String,
        instance_uid: String,
    },
}

pub trait Authorizer: Send + Sync {
    fn is_allowed(
        &self,
        principal: Option<&AuthenticatedPrincipal>,
        action: Action,
        resource: &Resource,
    ) -> bool;
}

/// Production default until a trusted identity provider and policy are wired in.
#[derive(Clone, Copy, Debug, Default)]
pub struct DenyAllAuthorizer;

impl Authorizer for DenyAllAuthorizer {
    fn is_allowed(
        &self,
        _principal: Option<&AuthenticatedPrincipal>,
        _action: Action,
        _resource: &Resource,
    ) -> bool {
        false
    }
}

/// A single configured local account may read all PACS resources.
#[derive(Clone, Copy, Debug, Default)]
pub struct LocalAccountAuthorizer;

impl Authorizer for LocalAccountAuthorizer {
    fn is_allowed(
        &self,
        principal: Option<&AuthenticatedPrincipal>,
        action: Action,
        resource: &Resource,
    ) -> bool {
        principal.is_some()
            && matches!(
                (action, resource),
                (Action::SearchStudies, Resource::StudySearch { .. })
                    | (Action::ReadStudy, Resource::Study { .. })
                    | (Action::ListSeries, Resource::Series { .. })
                    | (Action::ListInstances, Resource::InstancesInSeries { .. })
                    | (
                        Action::ReadInstanceMetadata,
                        Resource::InstanceMetadata { .. }
                    )
                    | (
                        Action::ReadInstanceContent,
                        Resource::InstanceContent { .. }
                    )
            )
    }
}

/// Local-only development policy. The router enables this only when a static
/// development token is configured and the API binds to a loopback address.
#[derive(Clone)]
pub struct StaticDevelopmentAuthorizer {
    subject: String,
}

impl StaticDevelopmentAuthorizer {
    pub fn new(subject: String) -> Self {
        Self { subject }
    }
}

impl Authorizer for StaticDevelopmentAuthorizer {
    fn is_allowed(
        &self,
        principal: Option<&AuthenticatedPrincipal>,
        action: Action,
        resource: &Resource,
    ) -> bool {
        let authenticated = principal.is_some_and(|value| value.subject == self.subject);
        let valid_pair = matches!(
            (action, resource),
            (Action::SearchStudies, Resource::StudySearch { .. })
                | (Action::ReadStudy, Resource::Study { .. })
                | (Action::ListSeries, Resource::Series { .. })
                | (Action::ListInstances, Resource::InstancesInSeries { .. })
                | (
                    Action::ReadInstanceMetadata,
                    Resource::InstanceMetadata { .. }
                )
                | (
                    Action::ReadInstanceContent,
                    Resource::InstanceContent { .. }
                )
        );
        authenticated && valid_pair
    }
}
