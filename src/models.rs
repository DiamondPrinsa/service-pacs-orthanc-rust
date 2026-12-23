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
}

impl StudySummary {
    pub(crate) fn from_dicom_json(item: &DicomJsonRecord) -> Option<Self> {
        Some(Self {
            study_instance_uid: item.first_string("0020000D")?,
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

impl InstanceMetadata {
    pub(crate) fn from_dicom_json(
        item: &DicomJsonRecord,
        study_instance_uid: String,
        series_instance_uid: String,
    ) -> Option<Self> {
        Some(Self {
            study_instance_uid,
            series_instance_uid,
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
