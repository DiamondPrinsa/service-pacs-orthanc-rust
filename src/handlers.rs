use std::{collections::HashMap, pin::Pin, time::Instant};

use axum::{
    Json,
    body::Body,
    extract::{Extension, Path, RawQuery, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use futures_util::{Stream, StreamExt};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    app::AppState,
    auth::{AuthenticatedPrincipal, DevelopmentAuthConfig, LocalAuthService},
    authorization::{Action, Resource},
    errors::ApiError,
    models::{InstanceMetadata, InstanceSummary, Page, Pagination, SeriesSummary, StudySummary},
    pacs::{DicomJsonRecord, PacsError, PacsStream, StudyQuery},
};

/// Attach a local development principal only when the configured static
/// development bearer token matches. Production has no such configuration.
pub(crate) async fn development_auth(
    State(config): State<Option<DevelopmentAuthConfig>>,
    mut request: Request,
    next: Next,
) -> Response {
    if let Some(config) = config {
        let provided = request
            .headers()
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "));
        if provided.is_some_and(|value| development_token_matches(&config.token, value)) {
            request.extensions_mut().insert(AuthenticatedPrincipal {
                subject: config.subject,
            });
        }
    }
    next.run(request).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LoginRequest {
    username: String,
    password: String,
}

#[derive(Serialize)]
struct SessionResponse {
    authenticated: bool,
    username: Option<String>,
}

fn session_cookie(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::COOKIE)?
        .to_str()
        .ok()?
        .split(';')
        .find_map(|part| {
            let (name, value) = part.trim().split_once('=')?;
            (name == "pacs_session").then_some(value)
        })
}

pub(crate) async fn local_auth(
    State(service): State<Option<LocalAuthService>>,
    mut request: Request,
    next: Next,
) -> Response {
    if let (Some(service), Some(token)) = (service, session_cookie(request.headers())) {
        if service.is_valid_session(token) {
            request.extensions_mut().insert(AuthenticatedPrincipal {
                subject: service.username().to_owned(),
            });
        }
    }
    next.run(request).await
}

pub(crate) async fn login(
    State(state): State<AppState>,
    Json(body): Json<LoginRequest>,
) -> Response {
    let Some(service) = state.local_auth else {
        return (StatusCode::SERVICE_UNAVAILABLE, Json(serde_json::json!({"error":{"code":"auth_unavailable","message":"Local authentication is not configured."}}))).into_response();
    };
    let Some(token) = service.login(&body.username, &body.password) else {
        return (StatusCode::UNAUTHORIZED, Json(serde_json::json!({"error":{"code":"invalid_credentials","message":"Username or password is incorrect."}}))).into_response();
    };
    let mut cookie = format!("pacs_session={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age=28800");
    if state.secure_cookies {
        cookie.push_str("; Secure");
    }
    Response::builder()
        .status(StatusCode::OK)
        .header(header::SET_COOKIE, cookie)
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            serde_json::json!({"authenticated": true, "username": service.username()}).to_string(),
        ))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

pub(crate) async fn session_status(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let authenticated = state
        .local_auth
        .as_ref()
        .zip(session_cookie(&headers))
        .is_some_and(|(service, token)| service.is_valid_session(token));
    let username = authenticated
        .then(|| {
            state
                .local_auth
                .as_ref()
                .map(|service| service.username().to_owned())
        })
        .flatten();
    let mut response = (
        StatusCode::OK,
        Json(SessionResponse {
            authenticated,
            username,
        }),
    )
        .into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

pub(crate) async fn logout(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let (Some(service), Some(token)) = (state.local_auth.as_ref(), session_cookie(&headers)) {
        service.logout(token);
    }
    let cookie = if state.secure_cookies {
        "pacs_session=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0; Secure"
    } else {
        "pacs_session=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0"
    };
    Response::builder()
        .status(StatusCode::NO_CONTENT)
        .header(header::SET_COOKIE, cookie)
        .body(Body::empty())
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

fn development_token_matches(expected: &str, provided: &str) -> bool {
    let expected = expected.as_bytes();
    let provided = provided.as_bytes();
    if expected.len() != provided.len() {
        return false;
    }
    expected
        .iter()
        .zip(provided)
        .fold(0_u8, |difference, (left, right)| {
            difference | (left ^ right)
        })
        == 0
}

#[derive(Serialize)]
pub(crate) struct StatusResponse {
    status: &'static str,
    dependencies: Dependencies,
}

#[derive(Serialize)]
struct Dependencies {
    orthanc: OrthancStatus,
}

#[derive(Serialize)]
struct OrthancStatus {
    status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<&'static str>,
}

#[derive(Clone)]
pub(crate) struct RequestId(String);

impl OrthancStatus {
    fn new(status: &'static str, message: Option<&'static str>) -> Self {
        Self { status, message }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PaginationQuery {
    limit: Option<usize>,
    offset: Option<usize>,
}

struct ValidatedStudySearch {
    filters: StudyQuery,
}

#[derive(Debug, Clone, Copy)]
struct ValidatedPagination {
    limit: usize,
    offset: usize,
}

pub async fn health() -> Json<StatusResponse> {
    Json(StatusResponse {
        status: "ok",
        dependencies: Dependencies {
            orthanc: OrthancStatus::new("not_checked", None),
        },
    })
}

pub async fn readiness(State(state): State<AppState>) -> (StatusCode, Json<StatusResponse>) {
    let Some(pacs) = state.pacs.as_ref() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(StatusResponse {
                status: "not_ready",
                dependencies: Dependencies {
                    orthanc: OrthancStatus::new(
                        "error",
                        Some("Orthanc configuration is missing or invalid."),
                    ),
                },
            }),
        );
    };
    match pacs.check_connectivity().await {
        Ok(()) => (
            StatusCode::OK,
            Json(StatusResponse {
                status: "ready",
                dependencies: Dependencies {
                    orthanc: OrthancStatus::new("ok", None),
                },
            }),
        ),
        Err(error) => {
            tracing::warn!(error = ?error, "Orthanc readiness check failed");
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(StatusResponse {
                    status: "not_ready",
                    dependencies: Dependencies {
                        orthanc: OrthancStatus::new(
                            "error",
                            Some("Orthanc is unreachable or authentication failed."),
                        ),
                    },
                }),
            )
        }
    }
}

pub async fn search_studies(
    State(state): State<AppState>,
    principal: Option<Extension<AuthenticatedPrincipal>>,
    RawQuery(raw_query): RawQuery,
    Extension(cancellation): Extension<CancellationToken>,
    Extension(request_id): Extension<RequestId>,
) -> Result<Json<Page<StudySummary>>, ApiError> {
    let query = parse_study_search(
        raw_query.as_deref(),
        state.max_page_size,
        state.max_page_offset,
    )?;
    let resource = Resource::StudySearch {
        patient_id: query.filters.patient_id.clone(),
    };
    let principal = principal.as_ref().map(|value| &value.0);
    if !state
        .authorizer
        .is_allowed(principal, Action::SearchStudies, &resource)
    {
        return Err(forbidden(principal, request_id));
    }

    let upstream = pacs(&state)?
        .search_studies(&query.filters, &cancellation)
        .await
        .map_err(ApiError::upstream)?;
    let upstream_returned = upstream.len();
    let mut items = Vec::with_capacity(upstream.len());
    for dicom_json in upstream {
        let study = StudySummary::from_dicom_json(&dicom_json)
            .ok_or_else(|| ApiError::upstream(PacsError::InvalidResponse))?;
        if state.authorizer.is_allowed(
            principal,
            Action::ReadStudy,
            &Resource::Study {
                study_uid: study.study_instance_uid.clone(),
            },
        ) {
            items.push(study);
        }
    }
    Ok(Json(Page {
        pagination: Pagination::new(
            query.filters.limit,
            query.filters.offset,
            items.len(),
            upstream_returned,
        ),
        items,
    }))
}

pub async fn study_summary(
    State(state): State<AppState>,
    principal: Option<Extension<AuthenticatedPrincipal>>,
    Path(study_uid): Path<String>,
    Extension(cancellation): Extension<CancellationToken>,
    Extension(request_id): Extension<RequestId>,
) -> Result<Json<StudySummary>, ApiError> {
    validate_uid(&study_uid).map_err(|_| ApiError::bad_request())?;
    let principal = principal.as_ref().map(|value| &value.0);
    let resource = Resource::Study {
        study_uid: study_uid.clone(),
    };
    if !state
        .authorizer
        .is_allowed(principal, Action::ReadStudy, &resource)
    {
        return Err(forbidden(principal, request_id));
    }
    let results = pacs(&state)?
        .find_study(&study_uid, &cancellation)
        .await
        .map_err(ApiError::upstream)?;
    exactly_one(results, StudySummary::from_dicom_json)
}

pub async fn list_series(
    State(state): State<AppState>,
    principal: Option<Extension<AuthenticatedPrincipal>>,
    Path(study_uid): Path<String>,
    RawQuery(raw_query): RawQuery,
    Extension(cancellation): Extension<CancellationToken>,
    Extension(request_id): Extension<RequestId>,
) -> Result<Json<Page<SeriesSummary>>, ApiError> {
    validate_uid(&study_uid).map_err(|_| ApiError::bad_request())?;
    let paging = parse_pagination(
        raw_query.as_deref(),
        state.max_page_size,
        state.max_page_offset,
    )?;
    let principal = principal.as_ref().map(|value| &value.0);
    if !state.authorizer.is_allowed(
        principal,
        Action::ListSeries,
        &Resource::Series {
            study_uid: study_uid.clone(),
        },
    ) {
        return Err(forbidden(principal, request_id));
    }
    let upstream = pacs(&state)?
        .list_series(&study_uid, paging.limit, paging.offset, &cancellation)
        .await
        .map_err(ApiError::upstream)?;
    let upstream_returned = upstream.len();
    let items = upstream
        .iter()
        .map(SeriesSummary::from_dicom_json)
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| ApiError::upstream(PacsError::InvalidResponse))?;
    Ok(Json(Page {
        pagination: Pagination::new(paging.limit, paging.offset, items.len(), upstream_returned),
        items,
    }))
}

pub async fn list_instances(
    State(state): State<AppState>,
    principal: Option<Extension<AuthenticatedPrincipal>>,
    Path((study_uid, series_uid)): Path<(String, String)>,
    RawQuery(raw_query): RawQuery,
    Extension(cancellation): Extension<CancellationToken>,
    Extension(request_id): Extension<RequestId>,
) -> Result<Json<Page<InstanceSummary>>, ApiError> {
    validate_uid(&study_uid).map_err(|_| ApiError::bad_request())?;
    validate_uid(&series_uid).map_err(|_| ApiError::bad_request())?;
    let paging = parse_pagination(
        raw_query.as_deref(),
        state.max_page_size,
        state.max_page_offset,
    )?;
    let principal = principal.as_ref().map(|value| &value.0);
    if !state.authorizer.is_allowed(
        principal,
        Action::ListInstances,
        &Resource::InstancesInSeries {
            study_uid: study_uid.clone(),
            series_uid: series_uid.clone(),
        },
    ) {
        return Err(forbidden(principal, request_id));
    }
    let upstream = pacs(&state)?
        .list_instances(
            &study_uid,
            &series_uid,
            paging.limit,
            paging.offset,
            &cancellation,
        )
        .await
        .map_err(ApiError::upstream)?;
    let upstream_returned = upstream.len();
    let items = upstream
        .iter()
        .map(InstanceSummary::from_dicom_json)
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| ApiError::upstream(PacsError::InvalidResponse))?;
    Ok(Json(Page {
        pagination: Pagination::new(paging.limit, paging.offset, items.len(), upstream_returned),
        items,
    }))
}

pub async fn instance_metadata(
    State(state): State<AppState>,
    principal: Option<Extension<AuthenticatedPrincipal>>,
    Path((study_uid, series_uid, instance_uid)): Path<(String, String, String)>,
    Extension(cancellation): Extension<CancellationToken>,
    Extension(request_id): Extension<RequestId>,
) -> Result<Json<InstanceMetadata>, ApiError> {
    for uid in [&study_uid, &series_uid, &instance_uid] {
        validate_uid(uid).map_err(|_| ApiError::bad_request())?;
    }
    let principal = principal.as_ref().map(|value| &value.0);
    if !state.authorizer.is_allowed(
        principal,
        Action::ReadInstanceMetadata,
        &Resource::InstanceMetadata {
            study_uid: study_uid.clone(),
            series_uid: series_uid.clone(),
            instance_uid: instance_uid.clone(),
        },
    ) {
        return Err(forbidden(principal, request_id));
    }
    let results = pacs(&state)?
        .find_instance_metadata(&study_uid, &series_uid, &instance_uid, &cancellation)
        .await
        .map_err(ApiError::upstream)?;
    exactly_one(results, |item| {
        InstanceMetadata::from_dicom_json(item, study_uid, series_uid)
    })
}

pub async fn retrieve_instance(
    State(state): State<AppState>,
    principal: Option<Extension<AuthenticatedPrincipal>>,
    Path((study_uid, series_uid, instance_uid)): Path<(String, String, String)>,
    Extension(cancellation): Extension<CancellationToken>,
    Extension(request_id): Extension<RequestId>,
) -> Result<Response, ApiError> {
    validate_instance_uids(&study_uid, &series_uid, &instance_uid)?;
    let principal = principal.as_ref().map(|value| &value.0);
    if !state.authorizer.is_allowed(
        principal,
        Action::ReadInstanceContent,
        &Resource::InstanceContent {
            study_uid: study_uid.clone(),
            series_uid: series_uid.clone(),
            instance_uid: instance_uid.clone(),
        },
    ) {
        return Err(forbidden(principal, request_id));
    }
    let stream = pacs(&state)?
        .retrieve_instance(&study_uid, &series_uid, &instance_uid, &cancellation)
        .await
        .map_err(ApiError::upstream)?;
    streamed_content_response(
        stream,
        "application/dicom",
        &format!("instance-{instance_uid}.dcm"),
    )
}

pub async fn retrieve_encapsulated_content(
    State(state): State<AppState>,
    principal: Option<Extension<AuthenticatedPrincipal>>,
    Path((study_uid, series_uid, instance_uid)): Path<(String, String, String)>,
    Extension(cancellation): Extension<CancellationToken>,
    Extension(request_id): Extension<RequestId>,
) -> Result<Response, ApiError> {
    validate_instance_uids(&study_uid, &series_uid, &instance_uid)?;
    let principal = principal.as_ref().map(|value| &value.0);
    if !state.authorizer.is_allowed(
        principal,
        Action::ReadInstanceContent,
        &Resource::InstanceContent {
            study_uid: study_uid.clone(),
            series_uid: series_uid.clone(),
            instance_uid: instance_uid.clone(),
        },
    ) {
        return Err(forbidden(principal, request_id));
    }
    let (media_type, stream) = pacs(&state)?
        .retrieve_encapsulated_document(&study_uid, &series_uid, &instance_uid, &cancellation)
        .await
        .map_err(ApiError::upstream)?;
    let extension = if media_type == "application/pdf" {
        "pdf"
    } else {
        "jpg"
    };
    streamed_content_response(
        stream,
        media_type,
        &format!("document-{instance_uid}.{extension}"),
    )
}

fn validate_instance_uids(
    study_uid: &str,
    series_uid: &str,
    instance_uid: &str,
) -> Result<(), ApiError> {
    for uid in [study_uid, series_uid, instance_uid] {
        validate_uid(uid).map_err(|_| ApiError::bad_request())?;
    }
    Ok(())
}

fn streamed_content_response(
    stream: PacsStream,
    media_type: &'static str,
    filename: &str,
) -> Result<Response, ApiError> {
    let body = stream_multipart_part(stream);
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, media_type)
        .header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{filename}\""),
        )
        .header(header::CACHE_CONTROL, "no-store, private")
        .header(header::PRAGMA, "no-cache")
        .header("x-content-type-options", "nosniff")
        .body(body)
        .map_err(|_| ApiError::upstream(PacsError::InvalidResponse))
}

fn stream_multipart_part(stream: PacsStream) -> Body {
    let boundary = stream.boundary;
    let expected_media_type = stream.expected_part_media_type;
    let expected_location = stream.expected_content_location;
    let max_response_bytes = stream.max_response_bytes;
    let mut upstream = stream.response.bytes_stream();

    let bounded_upstream: Pin<Box<dyn Stream<Item = Result<bytes::Bytes, std::io::Error>> + Send>> =
        Box::pin(async_stream::try_stream! {
            let mut total_bytes = 0_usize;
            while let Some(chunk) = upstream.next().await {
                let chunk = chunk.map_err(|_| std::io::Error::other("PACS stream failed"))?;
                total_bytes = total_bytes.saturating_add(chunk.len());
                if total_bytes > max_response_bytes {
                    Err(std::io::Error::other("PACS stream exceeded configured size limit"))?;
                }
                yield chunk;
            }
        });

    let document_stream: Pin<Box<dyn Stream<Item = Result<bytes::Bytes, std::io::Error>> + Send>> =
        Box::pin(async_stream::try_stream! {
            let mut multipart = multer::Multipart::new(bounded_upstream, boundary);
            let mut matched_parts = 0_u8;
            while let Some(mut field) = multipart
                .next_field()
                .await
                .map_err(|_| std::io::Error::other("Invalid PACS multipart response"))?
            {
                let part_type = field
                    .content_type()
                    .map(|value| value.essence_str().to_owned());
                let location_matches = expected_location.as_ref().is_none_or(|expected| {
                    field
                        .headers()
                        .get("content-location")
                        .and_then(|value| value.to_str().ok())
                        .is_some_and(|location| {
                            content_location_path(location).as_deref() == Some(expected.as_str())
                        })
                });
                let matches_expected = part_type
                    .as_deref()
                    .is_some_and(|value| value.eq_ignore_ascii_case(expected_media_type))
                    && location_matches;
                if matches_expected {
                    matched_parts = matched_parts.saturating_add(1);
                    if matched_parts > 1 {
                        Err(std::io::Error::other("Unexpected duplicate PACS multipart part"))?;
                    }
                    while let Some(chunk) = field
                        .chunk()
                        .await
                        .map_err(|_| std::io::Error::other("PACS content stream failed"))?
                    {
                        yield chunk;
                    }
                } else {
                    while field
                        .chunk()
                        .await
                        .map_err(|_| std::io::Error::other("PACS multipart stream failed"))?
                        .is_some()
                    {}
                }
            }
            if matched_parts != 1 {
                Err(std::io::Error::other("Expected PACS content part was not present"))?;
            }
        });

    Body::from_stream(document_stream)
}

fn content_location_path(location: &str) -> Option<String> {
    if let Ok(url) = url::Url::parse(location) {
        Some(url.path().to_owned())
    } else if location.starts_with('/') {
        Some(location.to_owned())
    } else {
        None
    }
}

pub async fn request_context(request: Request<Body>, next: Next) -> Response {
    let method = request.method().clone();
    let started = Instant::now();
    let cancellation = CancellationToken::new();
    let request_id = Uuid::new_v4().to_string();
    let guard = CancellationGuard(cancellation.clone());
    let mut request = request;
    request.extensions_mut().insert(cancellation);
    request
        .extensions_mut()
        .insert(RequestId(request_id.clone()));
    let mut response = next.run(request).await;
    response.headers_mut().insert(
        "x-request-id",
        HeaderValue::from_str(&request_id).expect("UUID is a valid header value"),
    );
    tracing::info!(
        request_id,
        method = %method,
        status_code = response.status().as_u16(),
        latency_ms = started.elapsed().as_millis() as u64,
        "request completed"
    );
    drop(guard);
    response
}

fn forbidden(principal: Option<&AuthenticatedPrincipal>, request_id: RequestId) -> ApiError {
    let reason = if principal.is_some() {
        "The authenticated caller does not have permission for this resource."
    } else {
        "Authentication is required to access this resource."
    };
    tracing::warn!(request_id = %request_id.0, authenticated = principal.is_some(), "authorization denied");
    ApiError::forbidden(reason, Some(request_id.0))
}

fn pacs(state: &AppState) -> Result<&crate::pacs::OrthancDicomwebClient, ApiError> {
    state
        .pacs
        .as_ref()
        .ok_or_else(|| ApiError::upstream(PacsError::UpstreamUnavailable))
}

struct CancellationGuard(CancellationToken);

impl Drop for CancellationGuard {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

fn exactly_one<T>(
    results: Vec<DicomJsonRecord>,
    map: impl FnOnce(&DicomJsonRecord) -> Option<T>,
) -> Result<Json<T>, ApiError> {
    match results.as_slice() {
        [] => Err(ApiError::not_found()),
        [item] => map(item)
            .map(Json)
            .ok_or_else(|| ApiError::upstream(PacsError::InvalidResponse)),
        _ => Err(ApiError::upstream(PacsError::InvalidResponse)),
    }
}

fn parse_study_search(
    raw: Option<&str>,
    max_page_size: usize,
    max_page_offset: usize,
) -> Result<ValidatedStudySearch, ApiError> {
    let mut values = HashMap::new();
    if let Some(raw) = raw {
        for (key, value) in url::form_urlencoded::parse(raw.as_bytes()) {
            if !matches!(
                key.as_ref(),
                "patientId" | "accessionNumber" | "studyDate" | "modality" | "limit" | "offset"
            ) || values
                .insert(key.into_owned(), value.into_owned())
                .is_some()
            {
                return Err(ApiError::bad_request());
            }
        }
    }
    let limit = values
        .remove("limit")
        .map(|value| value.parse::<usize>().map_err(|_| ApiError::bad_request()))
        .transpose()?
        .unwrap_or(50.min(max_page_size));
    let offset = values
        .remove("offset")
        .map(|value| value.parse::<usize>().map_err(|_| ApiError::bad_request()))
        .transpose()?
        .unwrap_or(0);
    validate_pagination(
        PaginationQuery {
            limit: Some(limit),
            offset: Some(offset),
        },
        max_page_size,
        max_page_offset,
    )?;

    let patient_id = values
        .remove("patientId")
        .map(|v| validate_text(&v, 64))
        .transpose()?;
    let accession_number = values
        .remove("accessionNumber")
        .map(|v| validate_text(&v, 16))
        .transpose()?;
    let study_date = values
        .remove("studyDate")
        .map(|v| validate_study_date(&v))
        .transpose()?;
    let modality = values
        .remove("modality")
        .map(|v| {
            if v.is_empty() || v.len() > 16 || !v.bytes().all(|b| b.is_ascii_alphanumeric()) {
                Err(ApiError::bad_request())
            } else {
                Ok(v.to_ascii_uppercase())
            }
        })
        .transpose()?;

    Ok(ValidatedStudySearch {
        filters: StudyQuery {
            patient_id,
            accession_number,
            study_date,
            modality,
            limit,
            offset,
        },
    })
}

fn validate_pagination(
    query: PaginationQuery,
    max_page_size: usize,
    max_page_offset: usize,
) -> Result<ValidatedPagination, ApiError> {
    let limit = query.limit.unwrap_or(50.min(max_page_size));
    let offset = query.offset.unwrap_or(0);
    if limit == 0 || limit > max_page_size || offset > max_page_offset {
        return Err(ApiError::bad_request());
    }
    Ok(ValidatedPagination { limit, offset })
}

fn parse_pagination(
    raw: Option<&str>,
    max_page_size: usize,
    max_page_offset: usize,
) -> Result<ValidatedPagination, ApiError> {
    let mut values = HashMap::new();
    if let Some(raw) = raw {
        for (key, value) in url::form_urlencoded::parse(raw.as_bytes()) {
            if !matches!(key.as_ref(), "limit" | "offset")
                || values
                    .insert(key.into_owned(), value.into_owned())
                    .is_some()
            {
                return Err(ApiError::bad_request());
            }
        }
    }
    let limit = values
        .remove("limit")
        .map(|value| value.parse::<usize>().map_err(|_| ApiError::bad_request()))
        .transpose()?;
    let offset = values
        .remove("offset")
        .map(|value| value.parse::<usize>().map_err(|_| ApiError::bad_request()))
        .transpose()?;
    validate_pagination(
        PaginationQuery { limit, offset },
        max_page_size,
        max_page_offset,
    )
}

fn validate_uid(value: &str) -> Result<(), ()> {
    if value.is_empty() || value.len() > 64 {
        return Err(());
    }
    let components = value.split('.').collect::<Vec<_>>();
    if components.iter().any(|component| {
        component.is_empty()
            || !component.bytes().all(|byte| byte.is_ascii_digit())
            || (component.len() > 1 && component.starts_with('0'))
    }) {
        return Err(());
    }
    Ok(())
}

fn validate_text(value: &str, max_len: usize) -> Result<String, ApiError> {
    if value.trim().is_empty()
        || value.len() > max_len
        || !value.bytes().all(|byte| (0x20..=0x7e).contains(&byte))
    {
        return Err(ApiError::bad_request());
    }
    Ok(value.to_owned())
}

fn validate_study_date(value: &str) -> Result<String, ApiError> {
    let valid_date = |date: &str| {
        if date.len() != 8 || !date.bytes().all(|byte| byte.is_ascii_digit()) {
            return false;
        }
        let year = date[0..4].parse::<u32>().ok();
        let month = date[4..6].parse::<u32>().ok();
        let day = date[6..8].parse::<u32>().ok();
        let (Some(year), Some(month), Some(day)) = (year, month, day) else {
            return false;
        };
        let days = match month {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
            2 => 28,
            _ => return false,
        };
        (1..=days).contains(&day)
    };
    let valid = if let Some((start, end)) = value.split_once('-') {
        valid_date(start) && valid_date(end) && start <= end
    } else {
        valid_date(value)
    };
    if valid {
        Ok(value.to_owned())
    } else {
        Err(ApiError::bad_request())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_validation_accepts_filters_and_bounds_pagination() {
        let query = parse_study_search(
            Some("patientId=P-123&studyDate=20240229-20240301&modality=ecg&limit=25&offset=5"),
            100,
            1000,
        )
        .unwrap();
        assert_eq!(query.filters.patient_id.as_deref(), Some("P-123"));
        assert_eq!(
            query.filters.study_date.as_deref(),
            Some("20240229-20240301")
        );
        assert_eq!(query.filters.modality.as_deref(), Some("ECG"));
        assert_eq!(query.filters.limit, 25);
        assert_eq!(query.filters.offset, 5);
    }

    #[test]
    fn query_validation_rejects_duplicates_unknowns_bad_dates_and_oversized_pages() {
        for query in [
            "patientId=A&patientId=B",
            "unexpected=x",
            "studyDate=20230229",
            "studyDate=20240302-20240301",
            "limit=101",
            "limit=0",
            "offset=1000001",
            "patientId=%0A",
        ] {
            assert!(
                parse_study_search(Some(query), 100, 1000).is_err(),
                "accepted {query}"
            );
        }
    }

    #[test]
    fn uid_validation_preserves_valid_uid_text_and_rejects_bad_uids() {
        let uid = "1.2.840.10008.5.1.4.1.1.2";
        validate_uid(uid).unwrap();
        assert_eq!(uid, "1.2.840.10008.5.1.4.1.1.2");
        assert!(validate_uid("1..2").is_err());
        assert!(validate_uid("1.02.3").is_err());
    }

    #[test]
    fn upstream_error_mapping_is_generic() {
        let error = ApiError::upstream(PacsError::UpstreamUnavailable);
        assert_eq!(error.status, StatusCode::BAD_GATEWAY);
        assert_eq!(error.message, "The PACS request could not be completed.");
        assert!(!format!("{error:?}").contains("orthanc.internal"));
    }
}
