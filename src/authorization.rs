//! Fail-closed, testable authorization interface for protected PACS searches.

use crate::auth::AuthenticatedPrincipal;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    SearchStudies,
    ReadStudy,
    ListSeries,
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
