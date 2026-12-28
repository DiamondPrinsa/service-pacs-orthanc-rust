//! Server-side, typed QIDO-RS client. It never accepts caller-supplied upstream URLs.

use std::time::Duration;

use http::HeaderMap;
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::config::OrthancConfig;

#[derive(Clone)]
pub struct OrthancDicomwebClient {
    client: reqwest::Client,
    base_url: Url,
    username: String,
    password: String,
    timeout: Duration,
    readiness_timeout: Duration,
    max_response_bytes: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PacsError {
    Timeout,
    UpstreamUnavailable,
    ResponseTooLarge,
    InvalidResponse,
    Cancelled,
    UnsupportedContentType,
}

#[derive(Clone, Default)]
pub struct StudyQuery {
    pub patient_id: Option<String>,
    pub accession_number: Option<String>,
    pub study_date: Option<String>,
    pub modality: Option<String>,
    pub limit: usize,
    pub offset: usize,
}

#[derive(Clone, Deserialize)]
#[serde(transparent)]
pub struct DicomJsonRecord(HashMap<String, DicomJsonElement>);

#[derive(Clone, Deserialize)]
pub struct DicomJsonElement {
    #[serde(rename = "vr")]
    pub _value_representation: String,
    #[serde(rename = "Value", default)]
    pub values: Option<Vec<Value>>,
    #[serde(rename = "BulkDataURI")]
    pub bulk_data_uri: Option<String>,
}

impl DicomJsonRecord {
    pub fn first_string(&self, tag: &str) -> Option<String> {
        self.0
            .get(tag)?
            .values
            .as_ref()?
            .first()?
            .as_str()
            .map(ToOwned::to_owned)
    }

    pub fn first_person_name(&self, tag: &str) -> Option<String> {
        let value = self.0.get(tag)?.values.as_ref()?.first()?;
        let representations = value.as_object()?;
        ["Alphabetic", "Ideographic", "Phonetic"]
            .iter()
            .find_map(|key| {
                representations
                    .get(*key)
                    .and_then(Value::as_str)
                    .filter(|name| !name.is_empty())
            })
            .map(ToOwned::to_owned)
    }

    pub fn strings(&self, tag: &str) -> Vec<String> {
        self.0
            .get(tag)
            .and_then(|element| element.values.as_ref())
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(ToOwned::to_owned)
            .collect()
    }

    pub fn first_u32(&self, tag: &str) -> Option<u32> {
        let value = self.0.get(tag)?.values.as_ref()?.first()?;
        value
            .as_str()
            .and_then(|number| number.parse().ok())
            .or_else(|| value.as_u64().and_then(|number| u32::try_from(number).ok()))
    }

    pub fn bulk_data_uri(&self, tag: &str) -> Option<&str> {
        self.0.get(tag)?.bulk_data_uri.as_deref()
    }

    pub fn has_inline_or_bulk_value(&self, tag: &str) -> bool {
        self.0
            .get(tag)
            .is_some_and(|element| element.bulk_data_uri.is_some() || element.values.is_some())
    }
}

pub struct PacsStream {
    pub response: reqwest::Response,
    pub boundary: String,
    pub expected_part_media_type: &'static str,
    pub max_response_bytes: usize,
    pub expected_content_location: Option<String>,
}

impl OrthancDicomwebClient {
    pub fn new(
        config: &OrthancConfig,
        timeout: Duration,
        readiness_timeout: Duration,
        max_response_bytes: usize,
    ) -> Result<Self, reqwest::Error> {
        Ok(Self {
            // Keep internal PACS traffic and Basic credentials off ambient proxies.
            client: reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
            base_url: config.dicomweb_base_url.clone(),
            username: config.username.clone(),
            password: config.password.clone(),
            timeout,
            readiness_timeout,
            max_response_bytes,
        })
    }

    /// Check that the configured DICOMweb endpoint accepts an authenticated request.
    /// The response body is intentionally ignored so readiness never logs or returns it.
    pub async fn check_connectivity(&self) -> Result<(), PacsError> {
        let url = self.make_url(&["studies"], &[("limit".into(), "1".into())])?;
        let response = self
            .client
            .get(url)
            .basic_auth(&self.username, Some(&self.password))
            .header(reqwest::header::ACCEPT, "application/dicom+json")
            .timeout(self.readiness_timeout)
            .send()
            .await
            .map_err(map_reqwest_error)?;
        if response.status().is_success() {
            Ok(())
        } else {
            Err(PacsError::UpstreamUnavailable)
        }
    }

    pub async fn search_studies(
        &self,
        query: &StudyQuery,
        cancellation: &CancellationToken,
    ) -> Result<Vec<DicomJsonRecord>, PacsError> {
        let mut params = vec![
            ("limit".to_owned(), query.limit.to_string()),
            ("offset".to_owned(), query.offset.to_string()),
        ];
        add_filter(&mut params, "PatientID", query.patient_id.as_deref());
        add_filter(
            &mut params,
            "AccessionNumber",
            query.accession_number.as_deref(),
        );
        add_filter(&mut params, "StudyDate", query.study_date.as_deref());
        add_filter(&mut params, "ModalitiesInStudy", query.modality.as_deref());
        add_fields(
            &mut params,
            &[
                "StudyInstanceUID",
                "PatientName",
                "PatientBirthDate",
                "PatientSex",
                "StudyDate",
                "AccessionNumber",
                "ModalitiesInStudy",
                "StudyDescription",
                "NumberOfStudyRelatedSeries",
                "NumberOfStudyRelatedInstances",
            ],
        );
        self.qido_json(&["studies"], params, cancellation).await
    }

    pub async fn find_study(
        &self,
        study_uid: &str,
        cancellation: &CancellationToken,
    ) -> Result<Vec<DicomJsonRecord>, PacsError> {
        self.qido_json(
            &["studies"],
            vec![
                ("StudyInstanceUID".into(), study_uid.into()),
                ("limit".into(), "2".into()),
                ("offset".into(), "0".into()),
                ("includefield".into(), "StudyInstanceUID".into()),
                ("includefield".into(), "PatientName".into()),
                ("includefield".into(), "PatientBirthDate".into()),
                ("includefield".into(), "PatientSex".into()),
                ("includefield".into(), "StudyDate".into()),
                ("includefield".into(), "AccessionNumber".into()),
                ("includefield".into(), "ModalitiesInStudy".into()),
                ("includefield".into(), "StudyDescription".into()),
                ("includefield".into(), "NumberOfStudyRelatedSeries".into()),
                (
                    "includefield".into(),
                    "NumberOfStudyRelatedInstances".into(),
                ),
            ],
            cancellation,
        )
        .await
    }

    pub async fn list_series(
        &self,
        study_uid: &str,
        limit: usize,
        offset: usize,
        cancellation: &CancellationToken,
    ) -> Result<Vec<DicomJsonRecord>, PacsError> {
        let mut params = vec![
            ("limit".into(), limit.to_string()),
            ("offset".into(), offset.to_string()),
        ];
        add_fields(
            &mut params,
            &[
                "SeriesInstanceUID",
                "Modality",
                "SeriesDescription",
                "SeriesNumber",
                "NumberOfSeriesRelatedInstances",
            ],
        );
        self.qido_json(&["studies", study_uid, "series"], params, cancellation)
            .await
    }

    pub async fn find_instance_metadata(
        &self,
        study_uid: &str,
        series_uid: &str,
        instance_uid: &str,
        cancellation: &CancellationToken,
    ) -> Result<Vec<DicomJsonRecord>, PacsError> {
        self.qido_json(
            &["studies", study_uid, "series", series_uid, "instances"],
            vec![
                ("SOPInstanceUID".into(), instance_uid.into()),
                ("limit".into(), "2".into()),
                ("offset".into(), "0".into()),
                ("includefield".into(), "SOPInstanceUID".into()),
                ("includefield".into(), "SOPClassUID".into()),
                ("includefield".into(), "Modality".into()),
                ("includefield".into(), "InstanceNumber".into()),
                ("includefield".into(), "Rows".into()),
                ("includefield".into(), "Columns".into()),
                ("includefield".into(), "NumberOfFrames".into()),
            ],
            cancellation,
        )
        .await
    }

    pub async fn list_instances(
        &self,
        study_uid: &str,
        series_uid: &str,
        limit: usize,
        offset: usize,
        cancellation: &CancellationToken,
    ) -> Result<Vec<DicomJsonRecord>, PacsError> {
        let mut params = vec![
            ("limit".to_owned(), limit.to_string()),
            ("offset".to_owned(), offset.to_string()),
        ];
        add_fields(
            &mut params,
            &[
                "SOPInstanceUID",
                "SOPClassUID",
                "Modality",
                "InstanceNumber",
                "Rows",
                "Columns",
                "NumberOfFrames",
            ],
        );
        self.qido_json(
            &["studies", study_uid, "series", series_uid, "instances"],
            params,
            cancellation,
        )
        .await
    }

    /// Retrieve one DICOM instance using WADO-RS. The client unwraps the
    /// standards-required multipart envelope while preserving the DICOM part.
    pub async fn retrieve_instance(
        &self,
        study_uid: &str,
        series_uid: &str,
        instance_uid: &str,
        cancellation: &CancellationToken,
    ) -> Result<PacsStream, PacsError> {
        let path = [
            "studies",
            study_uid,
            "series",
            series_uid,
            "instances",
            instance_uid,
        ];
        let response = self
            .send_wado(
                &path,
                "multipart/related; type=\"application/dicom\"",
                cancellation,
            )
            .await?;
        let boundary = multipart_boundary(response.headers(), "application/dicom")?;
        check_content_length(&response, self.max_response_bytes)?;
        Ok(PacsStream {
            response,
            boundary,
            expected_part_media_type: "application/dicom",
            max_response_bytes: self.max_response_bytes,
            expected_content_location: None,
        })
    }

    /// Retrieve only an EncapsulatedDocument whose DICOM metadata declares a
    /// supported PDF or JPEG MIME type. The BulkDataURI is constrained to the
    /// configured DICOMweb origin and root before it is requested.
    pub async fn retrieve_encapsulated_document(
        &self,
        study_uid: &str,
        series_uid: &str,
        instance_uid: &str,
        cancellation: &CancellationToken,
    ) -> Result<(&'static str, PacsStream), PacsError> {
        let metadata = self
            .qido_json(
                &[
                    "studies",
                    study_uid,
                    "series",
                    series_uid,
                    "instances",
                    instance_uid,
                    "metadata",
                ],
                Vec::new(),
                cancellation,
            )
            .await?;
        let [record] = metadata.as_slice() else {
            return Err(PacsError::InvalidResponse);
        };
        if record.first_string("00080018").as_deref() != Some(instance_uid)
            || !record.has_inline_or_bulk_value("00420011")
        {
            return Err(PacsError::UnsupportedContentType);
        }
        let mime_type = record
            .first_string("00420012")
            .ok_or(PacsError::UnsupportedContentType)?;
        let output_type = if mime_type.eq_ignore_ascii_case("application/pdf") {
            "application/pdf"
        } else if mime_type.eq_ignore_ascii_case("image/jpeg") {
            "image/jpeg"
        } else {
            return Err(PacsError::UnsupportedContentType);
        };
        let bulk_data_uri = record
            .bulk_data_uri("00420011")
            .ok_or(PacsError::UnsupportedContentType)?;
        let bulk_url = self.resolve_bulk_data_uri(bulk_data_uri)?;
        let response = self
            .send_url(
                bulk_url,
                "multipart/related; type=\"application/octet-stream\"",
                cancellation,
            )
            .await?;
        let boundary = multipart_boundary(response.headers(), "application/octet-stream")?;
        check_content_length(&response, self.max_response_bytes)?;
        Ok((
            output_type,
            PacsStream {
                response,
                boundary,
                // Orthanc serves EncapsulatedDocument bulk data as an
                // application/octet-stream part. The DICOM metadata above
                // supplies the verified PDF/JPEG type used by our response.
                expected_part_media_type: "application/octet-stream",
                max_response_bytes: self.max_response_bytes,
                // Orthanc does not consistently include Content-Location on
                // its bulk data part; the URI was already origin/root checked.
                expected_content_location: None,
            },
        ))
    }

    async fn send_wado(
        &self,
        path_segments: &[&str],
        accept: &'static str,
        cancellation: &CancellationToken,
    ) -> Result<reqwest::Response, PacsError> {
        self.send_url(self.make_url(path_segments, &[])?, accept, cancellation)
            .await
    }

    async fn send_url(
        &self,
        url: Url,
        accept: &'static str,
        cancellation: &CancellationToken,
    ) -> Result<reqwest::Response, PacsError> {
        let request = self
            .client
            .get(url)
            .basic_auth(&self.username, Some(&self.password))
            .header(reqwest::header::ACCEPT, accept)
            .timeout(self.timeout);
        let response = tokio::select! {
            _ = cancellation.cancelled() => return Err(PacsError::Cancelled),
            response = request.send() => response.map_err(map_reqwest_error)?,
        };
        if response.status().is_success() {
            Ok(response)
        } else {
            Err(PacsError::UpstreamUnavailable)
        }
    }

    fn resolve_bulk_data_uri(&self, bulk_data_uri: &str) -> Result<Url, PacsError> {
        let url = match Url::parse(bulk_data_uri) {
            Ok(url) => url,
            Err(_) => self
                .base_url
                .join(bulk_data_uri)
                .map_err(|_| PacsError::InvalidResponse)?,
        };
        let root = self.base_url.path().trim_end_matches('/');
        if url.origin() != self.base_url.origin()
            || !url.username().is_empty()
            || url.password().is_some()
            || !(url.path() == root || url.path().starts_with(&format!("{root}/")))
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(PacsError::InvalidResponse);
        }
        Ok(url)
    }

    async fn qido_json(
        &self,
        path_segments: &[&str],
        params: Vec<(String, String)>,
        cancellation: &CancellationToken,
    ) -> Result<Vec<DicomJsonRecord>, PacsError> {
        let url = self.make_url(path_segments, &params)?;
        let request = self
            .client
            .get(url)
            .basic_auth(&self.username, Some(&self.password))
            .header(reqwest::header::ACCEPT, "application/dicom+json")
            .timeout(self.timeout);
        let mut response = tokio::select! {
            _ = cancellation.cancelled() => return Err(PacsError::Cancelled),
            response = request.send() => response.map_err(map_reqwest_error)?,
        };

        if !response.status().is_success() {
            return Err(PacsError::UpstreamUnavailable);
        }
        if response
            .content_length()
            .is_some_and(|size| size > self.max_response_bytes as u64)
        {
            return Err(PacsError::ResponseTooLarge);
        }

        let mut body = Vec::new();
        loop {
            let chunk = tokio::select! {
                _ = cancellation.cancelled() => return Err(PacsError::Cancelled),
                chunk = response.chunk() => chunk.map_err(map_reqwest_error)?,
            };
            let Some(chunk) = chunk else {
                break;
            };
            if body.len().saturating_add(chunk.len()) > self.max_response_bytes {
                return Err(PacsError::ResponseTooLarge);
            }
            body.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&body).map_err(|_| PacsError::InvalidResponse)
    }

    fn make_url(
        &self,
        path_segments: &[&str],
        params: &[(String, String)],
    ) -> Result<Url, PacsError> {
        let mut url = self.base_url.clone();
        {
            let mut segments = url
                .path_segments_mut()
                .map_err(|_| PacsError::InvalidResponse)?;
            segments.pop_if_empty();
            for segment in path_segments {
                segments.push(segment);
            }
        }
        if !params.is_empty() {
            url.query_pairs_mut()
                .extend_pairs(params.iter().map(|(k, v)| (k, v)));
        }
        Ok(url)
    }
}

fn multipart_boundary(headers: &HeaderMap, expected_type: &str) -> Result<String, PacsError> {
    let content_type = headers
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .ok_or(PacsError::InvalidResponse)?
        .parse::<mime::Mime>()
        .map_err(|_| PacsError::InvalidResponse)?;
    if content_type.essence_str() != "multipart/related"
        || content_type
            .get_param("type")
            .is_none_or(|value| !value.as_str().eq_ignore_ascii_case(expected_type))
    {
        return Err(PacsError::UnsupportedContentType);
    }
    content_type
        .get_param("boundary")
        .map(|value| value.as_str().to_owned())
        .ok_or(PacsError::InvalidResponse)
}

fn check_content_length(
    response: &reqwest::Response,
    max_response_bytes: usize,
) -> Result<(), PacsError> {
    if response
        .content_length()
        .is_some_and(|length| length > max_response_bytes as u64)
    {
        Err(PacsError::ResponseTooLarge)
    } else {
        Ok(())
    }
}

fn add_filter(params: &mut Vec<(String, String)>, name: &str, value: Option<&str>) {
    if let Some(value) = value {
        params.push((name.to_owned(), value.to_owned()));
    }
}

fn add_fields(params: &mut Vec<(String, String)>, fields: &[&str]) {
    params.extend(
        fields
            .iter()
            .map(|field| ("includefield".to_owned(), (*field).to_owned())),
    );
}

fn map_reqwest_error(error: reqwest::Error) -> PacsError {
    if error.is_timeout() {
        PacsError::Timeout
    } else {
        PacsError::UpstreamUnavailable
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::any;

    #[tokio::test]
    async fn cancellation_token_stops_a_qido_request_before_network_io() {
        let config = OrthancConfig {
            dicomweb_base_url: Url::parse("http://127.0.0.1:9/dicom-web").unwrap(),
            username: "placeholder-user".into(),
            password: "placeholder-password".into(),
        };
        let client = OrthancDicomwebClient::new(
            &config,
            Duration::from_secs(2),
            Duration::from_secs(1),
            1024,
        )
        .unwrap();
        let cancellation = CancellationToken::new();
        cancellation.cancel();
        let result = client
            .search_studies(
                &StudyQuery {
                    limit: 1,
                    ..StudyQuery::default()
                },
                &cancellation,
            )
            .await;
        assert!(matches!(result, Err(PacsError::Cancelled)));
    }

    #[tokio::test]
    async fn qido_request_timeout_is_reported_without_upstream_details() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mock = axum::Router::new().fallback(any(|| async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            "[]"
        }));
        tokio::spawn(async move {
            axum::serve(listener, mock).await.unwrap();
        });
        let config = OrthancConfig {
            dicomweb_base_url: Url::parse(&format!("http://{address}/dicom-web")).unwrap(),
            username: "placeholder-user".into(),
            password: "placeholder-password".into(),
        };
        let client = OrthancDicomwebClient::new(
            &config,
            Duration::from_millis(20),
            Duration::from_millis(20),
            1024,
        )
        .unwrap();
        let result = client
            .search_studies(
                &StudyQuery {
                    limit: 1,
                    ..StudyQuery::default()
                },
                &CancellationToken::new(),
            )
            .await;
        assert!(matches!(result, Err(PacsError::Timeout)));
    }

    #[test]
    fn bulk_data_uri_rejects_userinfo_and_paths_outside_configured_root() {
        let config = OrthancConfig {
            dicomweb_base_url: Url::parse("https://orthanc.internal/dicom-web/").unwrap(),
            username: "placeholder-user".into(),
            password: "placeholder-password".into(),
        };
        let client = OrthancDicomwebClient::new(
            &config,
            Duration::from_secs(2),
            Duration::from_secs(1),
            1024,
        )
        .unwrap();

        assert!(matches!(
            client.resolve_bulk_data_uri(
                "https://attacker@orthanc.internal/dicom-web/studies/1.2.3/bulkdata"
            ),
            Err(PacsError::InvalidResponse)
        ));
        assert!(matches!(
            client.resolve_bulk_data_uri("https://orthanc.internal/private/studies/1.2.3"),
            Err(PacsError::InvalidResponse)
        ));
    }
}
