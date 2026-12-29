use std::sync::Arc;

use axum::{Router, middleware};
use tower_http::cors::CorsLayer;

use crate::{
    auth::{DevelopmentAuthConfig, LocalAuthService},
    authorization::{
        Authorizer, DenyAllAuthorizer, LocalAccountAuthorizer, StaticDevelopmentAuthorizer,
    },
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
    pub(crate) development_auth: Option<DevelopmentAuthConfig>,
    pub(crate) local_auth: Option<LocalAuthService>,
    pub(crate) secure_cookies: bool,
}

pub fn router(config: AppConfig) -> Result<Router, reqwest::Error> {
    let authorizer: Arc<dyn Authorizer> = match (
        config.development_auth.as_ref(),
        config.local_account.as_ref(),
    ) {
        (Some(dev_auth), _) => Arc::new(StaticDevelopmentAuthorizer::new(dev_auth.subject.clone())),
        (None, Some(_)) => Arc::new(LocalAccountAuthorizer),
        (None, None) => Arc::new(DenyAllAuthorizer),
    };
    router_with_authorizer(config, authorizer)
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
    let local_auth = config
        .local_account
        .as_ref()
        .map(LocalAuthService::new)
        .transpose()
        .expect("validated local account credentials must be hashable");
    let secure_cookies = config.environment == crate::config::AppEnvironment::Production;
    let state = AppState {
        pacs,
        authorizer,
        max_page_size: config.max_page_size,
        max_page_offset: config.max_page_offset,
        development_auth: config.development_auth,
        local_auth: local_auth.clone(),
        secure_cookies,
    };
    let cors = CorsLayer::new()
        .allow_origin(config.allowed_cors_origins)
        .allow_methods([http::Method::GET])
        .allow_headers([
            http::header::AUTHORIZATION,
            http::header::CONTENT_TYPE,
            http::HeaderName::from_static("x-request-id"),
        ])
        .expose_headers([http::HeaderName::from_static("x-request-id")])
        .allow_credentials(true);

    Ok(Router::new()
        .route("/api/v1/auth/login", axum::routing::post(handlers::login))
        .route(
            "/api/v1/auth/session",
            axum::routing::get(handlers::session_status),
        )
        .route("/api/v1/auth/logout", axum::routing::post(handlers::logout))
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
            "/api/v1/studies/{study_uid}/series/{series_uid}/instances",
            axum::routing::get(handlers::list_instances),
        )
        .route(
            "/api/v1/studies/{study_uid}/series/{series_uid}/instances/{instance_uid}/metadata",
            axum::routing::get(handlers::instance_metadata),
        )
        .route(
            "/api/v1/studies/{study_uid}/series/{series_uid}/instances/{instance_uid}",
            axum::routing::get(handlers::retrieve_instance),
        )
        .route(
            "/api/v1/studies/{study_uid}/series/{series_uid}/instances/{instance_uid}/content",
            axum::routing::get(handlers::retrieve_encapsulated_content),
        )
        .layer(tower_http::timeout::TimeoutLayer::with_status_code(
            http::StatusCode::REQUEST_TIMEOUT,
            config.request_timeout,
        ))
        .layer(cors)
        .layer(middleware::from_fn(handlers::request_context))
        .layer(middleware::from_fn_with_state(
            state.development_auth.clone(),
            handlers::development_auth,
        ))
        .layer(middleware::from_fn_with_state(
            local_auth,
            handlers::local_auth,
        ))
        .with_state(state))
}

#[cfg(test)]
mod integration_tests {
    use std::{
        collections::HashMap,
        convert::Infallible,
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, Ordering},
        },
    };

    use axum::{
        body::{Body, to_bytes},
        http::{Request, StatusCode, Uri},
        response::IntoResponse,
        routing::any,
    };
    use tower::ServiceExt;

    use crate::{
        auth::{AuthenticatedPrincipal, DevelopmentAuthConfig},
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

    #[derive(Clone)]
    struct StreamMockState {
        metadata_body: String,
        bulk_status: StatusCode,
        bulk_body: String,
        bulk_content_type: String,
        dicom_status: StatusCode,
        dicom_body: String,
        dicom_content_type: String,
        requests: Arc<Mutex<Vec<(Uri, String)>>>,
    }

    async fn mock_streaming_wado(
        axum::extract::State(state): axum::extract::State<StreamMockState>,
        request: Request<Body>,
    ) -> axum::response::Response {
        let uri = request.uri().clone();
        let accept = request
            .headers()
            .get("accept")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        state
            .requests
            .lock()
            .unwrap()
            .push((uri.clone(), accept.clone()));
        let (status, content_type, body) = if uri.path().ends_with("/metadata") {
            (
                StatusCode::OK,
                "application/dicom+json".to_owned(),
                state.metadata_body,
            )
        } else if accept.contains("application/dicom\"") {
            (
                state.dicom_status,
                state.dicom_content_type,
                state.dicom_body,
            )
        } else {
            (state.bulk_status, state.bulk_content_type, state.bulk_body)
        };
        axum::response::Response::builder()
            .status(status)
            .header("content-type", content_type)
            .body(Body::from(body))
            .unwrap()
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

    async fn setup_stream_mock(
        encapsulated_mime: &str,
        bulk_body: &str,
        dicom_status: StatusCode,
    ) -> (String, Arc<Mutex<Vec<(Uri, String)>>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let base_url = format!("http://{address}/dicom-web/");
        let metadata_body = format!(
            r#"[{{"00080018":{{"vr":"UI","Value":["1.2.5"]}},"00420011":{{"vr":"OB","BulkDataURI":"{base_url}studies/1.2.3/series/1.2.4/instances/1.2.5/bulkdata/00420011"}},"00420012":{{"vr":"LO","Value":["{encapsulated_mime}"]}}}}]"#
        );
        let boundary = "bulk-boundary";
        let bulk_multipart = format!(
            "--{boundary}\r\nContent-Type: application/octet-stream\r\n\r\n{bulk_body}\r\n--{boundary}--\r\n"
        );
        let state = StreamMockState {
            metadata_body,
            bulk_status: StatusCode::OK,
            bulk_body: bulk_multipart,
            bulk_content_type: format!(
                "multipart/related; type=\"application/octet-stream\"; boundary={boundary}"
            ),
            dicom_status,
            dicom_body: "--dcm-boundary\r\nContent-Type: application/dicom\r\n\r\nDICOM-ORIGINAL\r\n--dcm-boundary--\r\n".into(),
            dicom_content_type:
                "multipart/related; type=\"application/dicom\"; boundary=dcm-boundary".into(),
            requests: Arc::new(Mutex::new(Vec::new())),
        };
        let requests = state.requests.clone();
        let mock = axum::Router::new()
            .fallback(any(mock_streaming_wado))
            .with_state(state);
        tokio::spawn(async move {
            axum::serve(listener, mock).await.unwrap();
        });
        (base_url, requests)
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

        let instance_body = r#"[{"00080018":{"vr":"UI","Value":["1.2.5"]},"00080016":{"vr":"UI","Value":["1.2.840.10008.5.1.4.1.1.2"]},"00280010":{"vr":"US","Value":[512]},"00280011":{"vr":"US","Value":[512]},"00100010":{"vr":"PN","Value":["MUST NOT LEAK"]}}]"#;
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
        assert!(text.contains("\"detectedType\":\"CT Image Storage\""));
        assert!(text.contains("\"originalDicomRetrievalAvailable\":true"));
        assert!(text.contains("\"renderedImageAvailable\":false"));
        assert!(text.contains("\"ecgWaveformPreviewAvailable\":false"));
        assert!(!text.contains("MUST NOT LEAK"));
    }

    #[tokio::test]
    async fn series_instance_list_is_paginated_and_exposes_only_allowlisted_fields() {
        let body = r#"[{"00080018":{"vr":"UI","Value":["1.2.5"]},"00080016":{"vr":"UI","Value":["1.2.840.10008.5.1.4.1.1.2"]},"00080060":{"vr":"CS","Value":["CT"]},"00200013":{"vr":"IS","Value":[3]},"00280010":{"vr":"US","Value":[512]},"00280011":{"vr":"US","Value":[384]},"00280008":{"vr":"IS","Value":[1]},"00100010":{"vr":"PN","Value":["MUST NOT LEAK"]}}]"#;
        let (base_url, requests) = setup_mock(StatusCode::OK, body).await;
        let app = router_with_authorizer(config(base_url), Arc::new(AllowAll)).unwrap();
        let response = app
            .oneshot(request(
                "/api/v1/studies/1.2.3/series/1.2.4/instances?limit=1&offset=0",
                true,
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        let text = String::from_utf8(body.to_vec()).unwrap();
        assert!(text.contains("\"sopInstanceUid\":\"1.2.5\""));
        assert!(text.contains("\"modality\":\"CT\""));
        assert!(text.contains("\"instanceNumber\":3"));
        assert!(text.contains("\"rows\":512"));
        assert!(text.contains("\"columns\":384"));
        assert!(text.contains("\"nextOffset\":1"));
        assert!(!text.contains("MUST NOT LEAK"));
        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        let uri = requests[0].to_string();
        assert!(uri.contains("/studies/1.2.3/series/1.2.4/instances"));
        assert!(uri.contains("limit=1"));
        assert!(uri.contains("offset=0"));
        assert!(uri.contains("SOPInstanceUID"));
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
    async fn metadata_response_identifies_ecg_without_claiming_preview_support() {
        let body = r#"[{"00080018":{"vr":"UI","Value":["1.2.5"]},"00080016":{"vr":"UI","Value":["1.2.840.10008.5.1.4.1.1.9.1.1"]},"00080060":{"vr":"EC","Value":["ECG"]}}]"#;
        let (base_url, _) = setup_mock(StatusCode::OK, body).await;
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
        let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["sopClassUid"], "1.2.840.10008.5.1.4.1.1.9.1.1");
        assert_eq!(
            value["capabilities"]["detectedType"],
            "12-lead ECG Waveform Storage"
        );
        assert_eq!(
            value["capabilities"]["originalDicomRetrievalAvailable"],
            true
        );
        assert_eq!(value["capabilities"]["renderedImageAvailable"], false);
        assert_eq!(value["capabilities"]["ecgWaveformPreviewAvailable"], false);
        assert!(
            value["capabilities"]["ecgWaveformPreviewReason"]
                .as_str()
                .unwrap()
                .contains("not implemented")
        );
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

        let (base_url, requests) = setup_mock(StatusCode::OK, "[]").await;
        let app = router_with_authorizer(config(base_url), Arc::new(DenyAllAuthorizer)).unwrap();
        let response = app
            .oneshot(request(
                "/api/v1/studies/1.2.3/series/1.2.4/instances",
                true,
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert!(requests.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn static_development_token_is_required_for_local_preview_access() {
        let (base_url, requests) = setup_mock(StatusCode::OK, "[]").await;
        let mut config = config(base_url);
        config
            .allowed_cors_origins
            .push("http://localhost:4200".parse().unwrap());
        config.development_auth = Some(DevelopmentAuthConfig {
            token: "development-token-that-is-long-enough-123456".into(),
            subject: "local-preview-developer".into(),
        });
        let app = router(config).unwrap();

        let denied = app
            .clone()
            .oneshot(request("/api/v1/studies?limit=1", false))
            .await
            .unwrap();
        assert_eq!(denied.status(), StatusCode::FORBIDDEN);
        assert!(requests.lock().unwrap().is_empty());

        let mut authorized = request("/api/v1/studies?limit=1", false);
        authorized.headers_mut().insert(
            http::header::AUTHORIZATION,
            "Bearer development-token-that-is-long-enough-123456"
                .parse()
                .unwrap(),
        );
        authorized.headers_mut().insert(
            http::header::ORIGIN,
            "http://localhost:4200".parse().unwrap(),
        );
        let response = app.oneshot(authorized).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response
                .headers()
                .get("access-control-allow-origin")
                .unwrap(),
            "http://localhost:4200"
        );
        assert_eq!(requests.lock().unwrap().len(), 1);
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

    #[tokio::test]
    async fn original_dicom_is_streamed_with_safe_headers_and_no_store() {
        let (base_url, requests) =
            setup_stream_mock("application/pdf", "%PDF-1.7", StatusCode::OK).await;
        let app = router_with_authorizer(config(base_url), Arc::new(AllowAll)).unwrap();
        let response = app
            .oneshot(request(
                "/api/v1/studies/1.2.3/series/1.2.4/instances/1.2.5",
                true,
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["content-type"], "application/dicom");
        assert_eq!(
            response.headers()["content-disposition"],
            "attachment; filename=\"instance-1.2.5.dcm\""
        );
        assert_eq!(response.headers()["cache-control"], "no-store, private");
        assert_eq!(response.headers()["pragma"], "no-cache");
        assert_eq!(response.headers()["x-content-type-options"], "nosniff");
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        assert_eq!(&body[..], b"DICOM-ORIGINAL");
        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert!(requests[0].1.contains("type=\"application/dicom\""));
    }

    #[tokio::test]
    async fn encapsulated_pdf_and_jpeg_are_streamed_only_after_metadata_confirmation() {
        for (mime_type, raw, extension) in [
            ("application/pdf", "%PDF-1.7\nPDF-CONTENT", "pdf"),
            ("image/jpeg", "\u{fffd}JPEG-CONTENT", "jpg"),
        ] {
            let (base_url, requests) = setup_stream_mock(mime_type, raw, StatusCode::OK).await;
            let app = router_with_authorizer(config(base_url), Arc::new(AllowAll)).unwrap();
            let response = app
                .oneshot(request(
                    "/api/v1/studies/1.2.3/series/1.2.4/instances/1.2.5/content",
                    true,
                ))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.headers()["content-type"], mime_type);
            assert_eq!(
                response.headers()["content-disposition"],
                format!("attachment; filename=\"document-1.2.5.{extension}\"")
            );
            assert_eq!(response.headers()["cache-control"], "no-store, private");
            let body = to_bytes(response.into_body(), 4096).await.unwrap();
            assert_eq!(body, raw.as_bytes());

            let requests = requests.lock().unwrap();
            assert_eq!(requests.len(), 2);
            assert!(requests[0].0.path().ends_with("/instances/1.2.5/metadata"));
            assert_eq!(
                requests[1].0.path(),
                "/dicom-web/studies/1.2.3/series/1.2.4/instances/1.2.5/bulkdata/00420011"
            );
            assert!(requests[1].1.contains("application/octet-stream"));
        }
    }

    #[tokio::test]
    async fn unsupported_encapsulated_type_is_rejected_before_bulk_retrieval() {
        let (base_url, requests) =
            setup_stream_mock("application/zip", "ZIP-CONTENT", StatusCode::OK).await;
        let app = router_with_authorizer(config(base_url), Arc::new(AllowAll)).unwrap();
        let response = app
            .oneshot(request(
                "/api/v1/studies/1.2.3/series/1.2.4/instances/1.2.5/content",
                true,
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
        assert_eq!(requests.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn retrieval_upstream_failure_is_safe_and_authorization_precedes_wado() {
        let (base_url, requests) = setup_stream_mock(
            "application/pdf",
            "%PDF-1.7",
            StatusCode::SERVICE_UNAVAILABLE,
        )
        .await;
        let app = router_with_authorizer(config(base_url), Arc::new(AllowAll)).unwrap();
        let response = app
            .oneshot(request(
                "/api/v1/studies/1.2.3/series/1.2.4/instances/1.2.5",
                true,
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        assert!(
            !String::from_utf8(body.to_vec())
                .unwrap()
                .contains("DICOM-ORIGINAL")
        );
        assert_eq!(requests.lock().unwrap().len(), 1);

        let (base_url, requests) =
            setup_stream_mock("application/pdf", "%PDF-1.7", StatusCode::OK).await;
        let app = router_with_authorizer(config(base_url), Arc::new(DenyAllAuthorizer)).unwrap();
        let response = app
            .oneshot(request(
                "/api/v1/studies/1.2.3/series/1.2.4/instances/1.2.5",
                false,
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert!(requests.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn invalid_uid_is_rejected_before_wado_request() {
        let (base_url, requests) =
            setup_stream_mock("application/pdf", "%PDF-1.7", StatusCode::OK).await;
        let app = router_with_authorizer(config(base_url), Arc::new(AllowAll)).unwrap();
        let response = app
            .oneshot(request(
                "/api/v1/studies/1.2.3/series/1.2.4/instances/1.02.5",
                true,
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert!(requests.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn dropping_client_stream_cancels_upstream_content_stream() {
        struct DropSignal(Arc<AtomicBool>);

        impl Drop for DropSignal {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }

        let upstream_dropped = Arc::new(AtomicBool::new(false));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let signal = upstream_dropped.clone();
        let mock = axum::Router::new().fallback(move || {
            let signal = signal.clone();
            async move {
                let body = Body::from_stream(async_stream::stream! {
                    let _drop_signal = DropSignal(signal);
                    let mut part = b"--cancel-boundary\r\nContent-Type: application/dicom\r\n\r\n".to_vec();
                    part.extend(std::iter::repeat_n(b'D', 32 * 1024));
                    yield Ok::<_, Infallible>(bytes::Bytes::from(part));
                    tokio::time::sleep(std::time::Duration::from_secs(10)).await;
                    yield Ok::<_, Infallible>(bytes::Bytes::from_static(b"\r\n--cancel-boundary--\r\n"));
                });
                axum::response::Response::builder()
                    .header("content-type", "multipart/related; type=\"application/dicom\"; boundary=cancel-boundary")
                    .body(body)
                    .unwrap()
            }
        });
        tokio::spawn(async move {
            axum::serve(listener, mock).await.unwrap();
        });

        let app = router_with_authorizer(
            config(format!("http://{address}/dicom-web/")),
            Arc::new(AllowAll),
        )
        .unwrap();
        let response = app
            .oneshot(request(
                "/api/v1/studies/1.2.3/series/1.2.4/instances/1.2.5",
                true,
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);

        let mut body_stream = response.into_body().into_data_stream();
        let first_chunk = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            futures_util::StreamExt::next(&mut body_stream),
        )
        .await
        .unwrap();
        assert!(first_chunk.is_some());
        drop(body_stream);

        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while !upstream_dropped.load(Ordering::SeqCst) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("dropping the API response should drop the upstream response stream");
    }
}
