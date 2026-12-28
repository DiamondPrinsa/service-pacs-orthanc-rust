//! Stable, allowlisted API response models. They intentionally omit arbitrary DICOM tags.

use serde::Serialize;

use crate::pacs::DicomJsonRecord;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Page<T> {
    pub items: Vec<T>,
    pub pagination: Pagination,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Pagination {
    pub limit: usize,
    pub offset: usize,
    pub returned: usize,
    pub next_offset: Option<usize>,
}

impl Pagination {
    pub fn new(limit: usize, offset: usize, returned: usize, upstream_returned: usize) -> Self {
        let has_more = upstream_returned == limit;
        Self {
            limit,
            offset,
            returned,
            next_offset: has_more.then(|| offset.saturating_add(upstream_returned)),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StudySummary {
    pub study_instance_uid: String,
    pub patient_name: Option<String>,
    pub patient_birth_date: Option<String>,
    pub patient_sex: Option<String>,
    pub study_date: Option<String>,
    pub accession_number: Option<String>,
    pub modalities_in_study: Vec<String>,
    pub study_description: Option<String>,
    pub number_of_series: Option<u32>,
    pub number_of_instances: Option<u32>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SeriesSummary {
    pub series_instance_uid: String,
    pub modality: Option<String>,
    pub series_description: Option<String>,
    pub series_number: Option<u32>,
    pub number_of_instances: Option<u32>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstanceSummary {
    pub sop_instance_uid: String,
    pub sop_class_uid: Option<String>,
    pub modality: Option<String>,
    pub instance_number: Option<u32>,
    pub rows: Option<u32>,
    pub columns: Option<u32>,
    pub number_of_frames: Option<u32>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstanceMetadata {
    pub study_instance_uid: String,
    pub series_instance_uid: String,
    pub sop_instance_uid: String,
    pub sop_class_uid: Option<String>,
    pub modality: Option<String>,
    pub instance_number: Option<u32>,
    pub rows: Option<u32>,
    pub columns: Option<u32>,
    pub number_of_frames: Option<u32>,
    pub capabilities: InstanceCapabilities,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstanceCapabilities {
    pub detected_type: &'static str,
    pub original_dicom_retrieval_available: bool,
    pub rendered_image_available: bool,
    pub rendered_image_reason: Option<&'static str>,
    pub ecg_waveform_preview_available: bool,
    pub ecg_waveform_preview_reason: Option<&'static str>,
}

impl StudySummary {
    pub(crate) fn from_dicom_json(item: &DicomJsonRecord) -> Option<Self> {
        Some(Self {
            study_instance_uid: item.first_string("0020000D")?,
            patient_name: item.first_person_name("00100010"),
            patient_birth_date: item.first_string("00100030"),
            patient_sex: item.first_string("00100040"),
            study_date: item.first_string("00080020"),
            accession_number: item.first_string("00080050"),
            modalities_in_study: item.strings("00080061"),
            study_description: item.first_string("00081030"),
            number_of_series: item.first_u32("00201206"),
            number_of_instances: item.first_u32("00201208"),
        })
    }
}

impl SeriesSummary {
    pub(crate) fn from_dicom_json(item: &DicomJsonRecord) -> Option<Self> {
        Some(Self {
            series_instance_uid: item.first_string("0020000E")?,
            modality: item.first_string("00080060"),
            series_description: item.first_string("0008103E"),
            series_number: item.first_u32("00200011"),
            number_of_instances: item.first_u32("00201209"),
        })
    }
}

impl InstanceSummary {
    pub(crate) fn from_dicom_json(item: &DicomJsonRecord) -> Option<Self> {
        Some(Self {
            sop_instance_uid: item.first_string("00080018")?,
            sop_class_uid: item.first_string("00080016"),
            modality: item.first_string("00080060"),
            instance_number: item.first_u32("00200013"),
            rows: item.first_u32("00280010"),
            columns: item.first_u32("00280011"),
            number_of_frames: item.first_u32("00280008"),
        })
    }
}

impl InstanceMetadata {
    pub(crate) fn from_dicom_json(
        item: &DicomJsonRecord,
        study_instance_uid: String,
        series_instance_uid: String,
    ) -> Option<Self> {
        let sop_class_uid = item.first_string("00080016");
        let detected_type = detect_sop_class(sop_class_uid.as_deref());
        Some(Self {
            study_instance_uid,
            series_instance_uid,
            sop_instance_uid: item.first_string("00080018")?,
            sop_class_uid,
            modality: item.first_string("00080060"),
            instance_number: item.first_u32("00200013"),
            rows: item.first_u32("00280010"),
            columns: item.first_u32("00280011"),
            number_of_frames: item.first_u32("00280008"),
            capabilities: InstanceCapabilities {
                detected_type,
                original_dicom_retrieval_available: true,
                rendered_image_available: false,
                rendered_image_reason: Some(rendered_image_unavailable_reason(detected_type)),
                ecg_waveform_preview_available: false,
                ecg_waveform_preview_reason: Some(ecg_preview_unavailable_reason(detected_type)),
            },
        })
    }
}

fn detect_sop_class(sop_class_uid: Option<&str>) -> &'static str {
    match sop_class_uid {
        Some("1.2.840.10008.5.1.4.1.1.9.1.1") => "12-lead ECG Waveform Storage",
        Some("1.2.840.10008.5.1.4.1.1.9.1.2") => "General ECG Waveform Storage",
        Some("1.2.840.10008.5.1.4.1.1.104.1") => "Encapsulated PDF Storage",
        Some("1.2.840.10008.5.1.4.1.1.77.1.4") => "Visible Light Photographic Image Storage",
        Some("1.2.840.10008.5.1.4.1.1.7.1") => "Secondary Capture Image Storage",
        Some("1.2.840.10008.5.1.4.1.1.1") => "Computed Radiography Image Storage",
        Some("1.2.840.10008.5.1.4.1.1.1.1") => "Digital X-Ray Image Storage - For Presentation",
        Some("1.2.840.10008.5.1.4.1.1.1.1.1") => "Digital X-Ray Image Storage - For Processing",
        Some("1.2.840.10008.5.1.4.1.1.1.2") => {
            "Digital Mammography X-Ray Image Storage - For Presentation"
        }
        Some("1.2.840.10008.5.1.4.1.1.1.2.1") => {
            "Digital Mammography X-Ray Image Storage - For Processing"
        }
        Some("1.2.840.10008.5.1.4.1.1.2") => "CT Image Storage",
        Some("1.2.840.10008.5.1.4.1.1.4") => "MR Image Storage",
        Some("1.2.840.10008.5.1.4.1.1.4.1") => "Enhanced MR Image Storage",
        Some("1.2.840.10008.5.1.4.1.1.6.1") => "Ultrasound Image Storage",
        Some("1.2.840.10008.5.1.4.1.1.6.2") => "Enhanced US Volume Storage",
        Some("1.2.840.10008.5.1.4.1.1.128") => "Positron Emission Tomography Image Storage",
        Some("1.2.840.10008.5.1.4.1.1.130") => "Enhanced PET Image Storage",
        _ => "Unknown SOP Class",
    }
}

fn rendered_image_unavailable_reason(detected_type: &str) -> &'static str {
    if detected_type.contains("ECG Waveform") {
        "This DICOM object is a waveform, not a raster image; rendered image retrieval is not implemented."
    } else if detected_type == "Encapsulated PDF Storage" {
        "This DICOM object is a document; rendered image retrieval is not implemented."
    } else {
        "This service does not expose rendered DICOM images, and Orthanc rendering availability has not been probed."
    }
}

fn ecg_preview_unavailable_reason(detected_type: &str) -> &'static str {
    if detected_type.contains("ECG Waveform") {
        "ECG waveform preview rendering is not implemented."
    } else {
        "This SOP Class is not a supported ECG waveform preview type."
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn metadata_for(sop_class_uid: &str) -> InstanceMetadata {
        let record = serde_json::from_value(json!({
            "00080016": { "vr": "UI", "Value": [sop_class_uid] },
            "00080018": { "vr": "UI", "Value": ["1.2.3.4"] },
            "00080060": { "vr": "CS", "Value": ["ECG"] }
        }))
        .unwrap();
        InstanceMetadata::from_dicom_json(&record, "1.2.3".into(), "1.2.3.4.5".into()).unwrap()
    }

    #[test]
    fn detects_requested_waveform_document_and_image_sop_classes() {
        let cases = [
            (
                "1.2.840.10008.5.1.4.1.1.9.1.1",
                "12-lead ECG Waveform Storage",
            ),
            (
                "1.2.840.10008.5.1.4.1.1.9.1.2",
                "General ECG Waveform Storage",
            ),
            ("1.2.840.10008.5.1.4.1.1.104.1", "Encapsulated PDF Storage"),
            (
                "1.2.840.10008.5.1.4.1.1.77.1.4",
                "Visible Light Photographic Image Storage",
            ),
            ("1.2.840.10008.5.1.4.1.1.2", "CT Image Storage"),
            ("1.2.840.10008.5.1.4.1.1.4", "MR Image Storage"),
            ("1.2.840.10008.5.1.4.1.1.6.1", "Ultrasound Image Storage"),
        ];
        for (uid, expected_type) in cases {
            let metadata = metadata_for(uid);
            assert_eq!(metadata.sop_class_uid.as_deref(), Some(uid));
            assert_eq!(metadata.capabilities.detected_type, expected_type);
        }
    }

    #[test]
    fn capabilities_do_not_equate_retrieval_with_image_or_waveform_preview() {
        let metadata = metadata_for("1.2.840.10008.5.1.4.1.1.9.1.1");
        assert!(metadata.capabilities.original_dicom_retrieval_available);
        assert!(!metadata.capabilities.rendered_image_available);
        assert!(!metadata.capabilities.ecg_waveform_preview_available);
        assert!(
            metadata
                .capabilities
                .rendered_image_reason
                .unwrap()
                .contains("waveform")
        );
        assert!(
            metadata
                .capabilities
                .ecg_waveform_preview_reason
                .unwrap()
                .contains("not implemented")
        );
    }

    #[test]
    fn capability_response_serializes_with_stable_camel_case_fields() {
        let metadata = metadata_for("1.2.840.10008.5.1.4.1.1.9.1.2");
        let value = serde_json::to_value(metadata).unwrap();
        assert_eq!(
            value["capabilities"]["detectedType"],
            "General ECG Waveform Storage"
        );
        assert_eq!(
            value["capabilities"]["originalDicomRetrievalAvailable"],
            true
        );
        assert_eq!(value["capabilities"]["renderedImageAvailable"], false);
        assert_eq!(value["capabilities"]["ecgWaveformPreviewAvailable"], false);
    }
}
