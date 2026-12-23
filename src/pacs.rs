//! Server-side, typed QIDO-RS client. It never accepts caller-supplied upstream URLs.

use std::time::Duration;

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
}
