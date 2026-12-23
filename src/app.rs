use std::sync::Arc;

use axum::{Router, middleware};
use tower_http::cors::CorsLayer;

use crate::{
    authorization::{Authorizer, DenyAllAuthorizer},
    config::AppConfig,
    handlers,
    pacs::OrthancDicomwebClient,
};

#[derive(Clone)]
pub(crate) struct AppState {
    pub(crate) pacs: Option<OrthancDicomwebClient>,
    pub(crate) authorizer: Arc<dyn Authorizer>,
    pub(crate) max_page_size: usize,
    pub(crate) max_page_offset: usize,
}

pub fn router(config: AppConfig) -> Result<Router, reqwest::Error> {
    router_with_authorizer(config, Arc::new(DenyAllAuthorizer))
}

pub(crate) fn router_with_authorizer(
    config: AppConfig,
    authorizer: Arc<dyn Authorizer>,
) -> Result<Router, reqwest::Error> {
    let pacs = config.orthanc.as_ref().and_then(|orthanc| {
        OrthancDicomwebClient::new(
            orthanc,
            config.request_timeout,
            config.orthanc_readiness_timeout,
            config.max_upstream_response_bytes,
        )
        .ok()
    });
    let state = AppState {
        pacs,
        authorizer,
        max_page_size: config.max_page_size,
        max_page_offset: config.max_page_offset,
    };
    let cors = CorsLayer::new()
        .allow_origin(config.allowed_cors_origins)
        .allow_methods([http::Method::GET])
        .allow_headers([
            http::header::CONTENT_TYPE,
            http::HeaderName::from_static("x-request-id"),
        ])
        .expose_headers([http::HeaderName::from_static("x-request-id")]);

    Ok(Router::new()
        .route("/health", axum::routing::get(handlers::health))
        .route("/ready", axum::routing::get(handlers::readiness))
        .route(
            "/api/v1/studies",
            axum::routing::get(handlers::search_studies),
        )
        .route(
            "/api/v1/studies/{study_uid}",
            axum::routing::get(handlers::study_summary),
        )
        .route(
            "/api/v1/studies/{study_uid}/series",
            axum::routing::get(handlers::list_series),
        )
        .route(
            "/api/v1/studies/{study_uid}/series/{series_uid}/instances/{instance_uid}/metadata",
            axum::routing::get(handlers::instance_metadata),
        )
        .layer(tower_http::timeout::TimeoutLayer::with_status_code(
            http::StatusCode::REQUEST_TIMEOUT,
            config.request_timeout,
        ))
        .layer(cors)
        .layer(middleware::from_fn(handlers::request_context))
        .with_state(state))
}

#[cfg(test)]
mod integration_tests {
    use std::{
        collections::HashMap,
        sync::{Arc, Mutex},
    };

    use axum::{
        body::{Body, to_bytes},
        http::{Request, StatusCode, Uri},
        response::IntoResponse,
        routing::any,
    };
    use tower::ServiceExt;

    use crate::{
        auth::AuthenticatedPrincipal,
        authorization::{Action, Authorizer, Resource},
        config::AppConfig,
    };

    use super::*;

    #[derive(Clone)]
    struct MockState {
        status: StatusCode,
        body: String,
        requests: Arc<Mutex<Vec<Uri>>>,
    }

    async fn mock_qido(
        axum::extract::State(state): axum::extract::State<MockState>,
        request: Request<Body>,
    ) -> impl IntoResponse {
        state.requests.lock().unwrap().push(request.uri().clone());
        (
            state.status,
            [("content-type", "application/dicom+json")],
            state.body,
        )
    }

    #[derive(Clone, Copy)]
    struct AllowAll;

    impl Authorizer for AllowAll {
        fn is_allowed(
            &self,
            principal: Option<&AuthenticatedPrincipal>,
            _action: Action,
            _resource: &Resource,
        ) -> bool {
            principal.is_some()
        }
    }

    async fn setup_mock(status: StatusCode, body: &str) -> (String, Arc<Mutex<Vec<Uri>>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let state = MockState {
            status,
            body: body.into(),
            requests: requests.clone(),
        };
        let mock = axum::Router::new()
            .fallback(any(mock_qido))
            .with_state(state);
        tokio::spawn(async move {
            axum::serve(listener, mock).await.unwrap();
        });
        (format!("http://{address}/dicom-web/"), requests)
    }

    fn config(base_url: String) -> AppConfig {
        AppConfig::from_map(&HashMap::from([
            ("ORTHANC_DICOMWEB_BASE_URL".into(), base_url),
            ("ORTHANC_USERNAME".into(), "placeholder-user".into()),
            ("ORTHANC_PASSWORD".into(), "placeholder-password".into()),
            ("MAX_PAGE_SIZE".into(), "20".into()),
            ("ORTHANC_READINESS_TIMEOUT_SECS".into(), "1".into()),
        ]))
        .unwrap()
    }

    fn request(uri: &str, authenticated: bool) -> Request<Body> {
        let mut request = Request::builder().uri(uri).body(Body::empty()).unwrap();
        if authenticated {
            request.extensions_mut().insert(AuthenticatedPrincipal {
                subject: "test-caller".into(),
            });
        }
        request
    }

    #[tokio::test]
    async fn qido_search_uses_safe_query_and_returns_normalized_page() {
        let dicom_json = r#"[{"0020000D":{"vr":"UI","Value":["1.2.840.10008.5.1.4.1.1.2"]},"00080020":{"vr":"DA","Value":["20250131"]},"00080050":{"vr":"SH","Value":["ACC-7"]},"00080061":{"vr":"CS","Value":["CT"]},"00081030":{"vr":"LO","Value":["Test study"]},"00100010":{"vr":"PN","Value":["SHOULD NOT RETURN"]}}]"#;
        let (base_url, requests) = setup_mock(StatusCode::OK, dicom_json).await;
        let app = router_with_authorizer(config(base_url), Arc::new(AllowAll)).unwrap();
        let response = app
            .oneshot(request(
                "/api/v1/studies?patientId=TEST%26Modality%3DPET&studyDate=20250131&limit=1&offset=2",
                true,
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        let text = String::from_utf8(body.to_vec()).unwrap();
        assert!(text.contains("1.2.840.10008.5.1.4.1.1.2"));
        assert!(text.contains("ACC-7"));
        assert!(!text.contains("SHOULD NOT RETURN"));

        let requests = requests.lock().unwrap();
        let uri = requests.first().unwrap().to_string();
        assert!(uri.starts_with("/dicom-web/studies?"));
        assert!(uri.contains("PatientID=TEST%26Modality%3DPET"));
        assert!(!uri.contains("&Modality=PET"));
        assert!(uri.contains("StudyDate=20250131"));
        assert!(uri.contains("limit=1"));
        assert!(uri.contains("offset=2"));
    }

    #[tokio::test]
    async fn study_summary_lookup_returns_only_normalized_study_fields() {
        let body = r#"[{"0020000D":{"vr":"UI","Value":["1.2.3"]},"00080020":{"vr":"DA","Value":["20250131"]},"00100010":{"vr":"PN","Value":["MUST NOT LEAK"]}}]"#;
        let (base_url, requests) = setup_mock(StatusCode::OK, body).await;
        let app = router_with_authorizer(config(base_url), Arc::new(AllowAll)).unwrap();
        let response = app
            .oneshot(request("/api/v1/studies/1.2.3", true))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        let text = String::from_utf8(body.to_vec()).unwrap();
        assert!(text.contains("\"studyInstanceUid\":\"1.2.3\""));
        assert!(!text.contains("MUST NOT LEAK"));
        assert!(
            requests.lock().unwrap()[0]
                .to_string()
                .contains("StudyInstanceUID=1.2.3")
        );
    }

    #[tokio::test]
    async fn series_and_instance_metadata_endpoints_return_allowlisted_fields() {
        let series_body = r#"[{"0020000E":{"vr":"UI","Value":["1.2.4"]},"00080060":{"vr":"CS","Value":["CT"]},"00100010":{"vr":"PN","Value":["MUST NOT LEAK"]}}]"#;
        let (base_url, _) = setup_mock(StatusCode::OK, series_body).await;
        let app = router_with_authorizer(config(base_url), Arc::new(AllowAll)).unwrap();
        let response = app
            .oneshot(request("/api/v1/studies/1.2.3/series?limit=5", true))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        let text = String::from_utf8(body.to_vec()).unwrap();
        assert!(text.contains("\"seriesInstanceUid\":\"1.2.4\""));
        assert!(text.contains("\"modality\":\"CT\""));
        assert!(!text.contains("MUST NOT LEAK"));

        let instance_body = r#"[{"00080018":{"vr":"UI","Value":["1.2.5"]},"00080016":{"vr":"UI","Value":["1.2.6"]},"00280010":{"vr":"US","Value":[512]},"00280011":{"vr":"US","Value":[512]},"00100010":{"vr":"PN","Value":["MUST NOT LEAK"]}}]"#;
        let (base_url, _) = setup_mock(StatusCode::OK, instance_body).await;
        let app = router_with_authorizer(config(base_url), Arc::new(AllowAll)).unwrap();
        let response = app
            .oneshot(request(
                "/api/v1/studies/1.2.3/series/1.2.4/instances/1.2.5/metadata",
                true,
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        let text = String::from_utf8(body.to_vec()).unwrap();
        assert!(text.contains("\"sopInstanceUid\":\"1.2.5\""));
        assert!(text.contains("\"rows\":512"));
        assert!(!text.contains("MUST NOT LEAK"));
    }

    #[tokio::test]
    async fn invalid_pagination_is_rejected_before_calling_orthanc() {
        let (base_url, requests) = setup_mock(StatusCode::OK, "[]").await;
        let app = router_with_authorizer(config(base_url), Arc::new(AllowAll)).unwrap();
        let response = app
            .oneshot(request("/api/v1/studies?limit=21", true))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert!(requests.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn authorization_denial_is_fail_closed_and_prevents_upstream_request() {
        let (base_url, requests) = setup_mock(StatusCode::OK, "[]").await;
        let app = router_with_authorizer(config(base_url), Arc::new(DenyAllAuthorizer)).unwrap();
        let response = app
            .oneshot(request("/api/v1/studies", false))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        let request_id = response
            .headers()
            .get("x-request-id")
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        assert!(requests.lock().unwrap().is_empty());
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        let body = String::from_utf8(body.to_vec()).unwrap();
        assert!(body.contains("\"code\":\"forbidden\""));
        assert!(body.contains("Authentication is required"));
        assert!(body.contains(&request_id));
        assert!(!body.contains("placeholder-password"));

        let (base_url, _) = setup_mock(StatusCode::OK, "[]").await;
        let app = router_with_authorizer(config(base_url), Arc::new(DenyAllAuthorizer)).unwrap();
        let response = app.oneshot(request("/api/v1/studies", true)).await.unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        let body = String::from_utf8(body.to_vec()).unwrap();
        assert!(body.contains("authenticated caller does not have permission"));
    }

    #[tokio::test]
    async fn readiness_reports_orthanc_success_and_uses_authenticated_dicomweb_endpoint() {
        let (base_url, requests) = setup_mock(StatusCode::OK, "[]").await;
        let app = router_with_authorizer(config(base_url), Arc::new(DenyAllAuthorizer)).unwrap();
        let response = app.oneshot(request("/ready", false)).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        assert!(
            String::from_utf8(body.to_vec())
                .unwrap()
                .contains("\"orthanc\":{\"status\":\"ok\"}")
        );
        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].path(), "/dicom-web/studies");
        assert_eq!(requests[0].query(), Some("limit=1"));
    }

    #[tokio::test]
    async fn readiness_reports_authentication_and_connection_failures_safely() {
        for status in [StatusCode::UNAUTHORIZED, StatusCode::SERVICE_UNAVAILABLE] {
            let (base_url, _) = setup_mock(status, "secret orthanc response").await;
            let app =
                router_with_authorizer(config(base_url), Arc::new(DenyAllAuthorizer)).unwrap();
            let response = app.oneshot(request("/ready", false)).await.unwrap();
            assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
            let body = to_bytes(response.into_body(), 4096).await.unwrap();
            let body = String::from_utf8(body.to_vec()).unwrap();
            assert!(body.contains("Orthanc is unreachable or authentication failed."));
            assert!(!body.contains("secret orthanc response"));
        }

        let app = router_with_authorizer(
            config("http://127.0.0.1:9/dicom-web/".into()),
            Arc::new(DenyAllAuthorizer),
        )
        .unwrap();
        let response = app.oneshot(request("/ready", false)).await.unwrap();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn readiness_timeout_returns_service_unavailable() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mock = axum::Router::new().fallback(any(|| async {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            "[]"
        }));
        tokio::spawn(async move {
            axum::serve(listener, mock).await.unwrap();
        });
        let mut config = config(format!("http://{address}/dicom-web/"));
        config.orthanc_readiness_timeout = std::time::Duration::from_millis(20);
        let app = router_with_authorizer(config, Arc::new(DenyAllAuthorizer)).unwrap();
        let response = app.oneshot(request("/ready", false)).await.unwrap();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn readiness_reports_missing_orthanc_configuration_without_leaking_values() {
        let config = AppConfig::from_map(&HashMap::new()).unwrap();
        let app = router_with_authorizer(config, Arc::new(DenyAllAuthorizer)).unwrap();
        let health_response = app
            .clone()
            .oneshot(request("/health", false))
            .await
            .unwrap();
        assert_eq!(health_response.status(), StatusCode::OK);
        let response = app.oneshot(request("/ready", false)).await.unwrap();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        let body = String::from_utf8(body.to_vec()).unwrap();
        assert!(body.contains("Orthanc configuration is missing or invalid."));
        assert!(!body.contains("password"));
    }

    #[tokio::test]
    async fn upstream_errors_are_mapped_without_forwarding_body_or_url() {
        let (base_url, _) = setup_mock(StatusCode::UNAUTHORIZED, "secret upstream detail").await;
        let app = router_with_authorizer(config(base_url), Arc::new(AllowAll)).unwrap();
        let response = app.oneshot(request("/api/v1/studies", true)).await.unwrap();
        assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        let text = String::from_utf8(body.to_vec()).unwrap();
        assert!(text.contains("pacs_unavailable"));
        assert!(!text.contains("secret upstream detail"));
        assert!(!text.contains("127.0.0.1"));
    }

    #[tokio::test]
    async fn oversized_upstream_response_is_rejected_without_parsing_or_returning_it() {
        let (base_url, _) = setup_mock(StatusCode::OK, &"x".repeat(2048)).await;
        let mut config = config(base_url);
        config.max_upstream_response_bytes = 1024;
        let app = router_with_authorizer(config, Arc::new(AllowAll)).unwrap();
        let response = app.oneshot(request("/api/v1/studies", true)).await.unwrap();
        assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        let text = String::from_utf8(body.to_vec()).unwrap();
        assert!(text.contains("upstream_response_too_large"));
        assert!(!text.contains("xxxx"));
    }

    struct SearchButNoStudyRead;

    impl Authorizer for SearchButNoStudyRead {
        fn is_allowed(
            &self,
            principal: Option<&AuthenticatedPrincipal>,
            action: Action,
            _resource: &Resource,
        ) -> bool {
            principal.is_some() && action == Action::SearchStudies
        }
    }

    #[tokio::test]
    async fn search_filters_results_that_fail_per_study_authorization() {
        let dicom_json = r#"[{"0020000D":{"vr":"UI","Value":["1.2.3"]}}]"#;
        let (base_url, _) = setup_mock(StatusCode::OK, dicom_json).await;
        let app = router_with_authorizer(config(base_url), Arc::new(SearchButNoStudyRead)).unwrap();
        let response = app.oneshot(request("/api/v1/studies", true)).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        let text = String::from_utf8(body.to_vec()).unwrap();
        assert!(text.contains("\"items\":[]"));
        assert!(!text.contains("1.2.3"));
    }
}
