# Standalone Orthanc API service

This crate provides startup, validated configuration, request IDs, CORS and timeout middleware, plus health and readiness endpoints and read-only PACS search and retrieval routes.

## Run locally

Copy `.env.example` to `.env`, then keep the example placeholders or replace them with local test values. The application loads `.env` when present. Variables set in the process environment override matching values from the file. A missing `.env` file is valid, so deployments can inject environment variables directly.

```powershell
Copy-Item .env.example .env
cargo run
```

Check the service:

```powershell
Invoke-RestMethod http://127.0.0.1:8080/health
Invoke-RestMethod http://127.0.0.1:8080/ready
```

`/health` reports whether the service process is running and does not depend on Orthanc. `/ready` sends an authenticated, lightweight DICOMweb study query to the configured Orthanc endpoint and returns `503` if the dependency cannot be reached or rejects authentication.

## Configuration reference

All variables are optional except the Orthanc URL and credentials. Values shown below are application defaults when a variable is not set. `.env.example` provides safe placeholder values for local development.

| Variable | Default | Allowed values / validation | Secret |
| --- | --- | --- | --- |
| `APP_ENV` | `development` | `development`, `test`, or `production` | No |
| `LOG_LEVEL` | `info` | `trace`, `debug`, `info`, `warn`, or `error` | No |
| `API_BIND_ADDR` | `127.0.0.1:8080` | Socket address with numeric port from 0 to 65535 | No |
| `ORTHANC_DICOMWEB_BASE_URL` | Required for readiness and PACS requests | Absolute `http` or `https` URL with a host; no user info, query, or fragment | Internal URL; treat as sensitive configuration |
| `ORTHANC_USERNAME` | Required for readiness and PACS requests | Non-empty string | Yes |
| `ORTHANC_PASSWORD` | Required for readiness and PACS requests | Non-empty string | Yes |
| `REQUEST_TIMEOUT_SECS` | `30` | Integer from 1 to 300 | No |
| `ORTHANC_READINESS_TIMEOUT_SECS` | `2` | Integer from 1 to 30 | No |
| `ALLOWED_CORS_ORIGINS` | Empty (no origins allowed) | Comma-separated HTTP(S) origins, without path, query, or fragment | No |
| `MAX_PAGE_SIZE` | `100` | Integer from 1 to 1000 | No |
| `MAX_PAGE_OFFSET` | `1000000` | Integer from 1 to 1000000 | No |
| `MAX_UPSTREAM_RESPONSE_BYTES` | `4194304` (4 MiB) | Integer from 1024 bytes to 67108864 bytes (64 MiB) | No |

If Orthanc settings are missing or malformed, the service starts with `/health` available and `/ready` returning `503` with a generic configuration failure. PACS routes fail closed. Do not put real credentials in `.env.example`, source control, logs, or shell history. Deployment systems can inject the same variables as container or process environment settings; `.env` is not required outside local development.

Production mode requires an HTTPS Orthanc URL. The client disables ambient HTTP proxies and does not follow redirects, so internal PACS URLs and Basic credentials are sent only to the configured Orthanc endpoint.

## Read-only API (Milestone 3)

All PACS endpoints are under `/api/v1`. Search query values are validated and encoded as query parameters; callers cannot choose an upstream URL. Search responses use API-owned camelCase models and omit arbitrary DICOM tags, including patient names.

| Endpoint | Query and response |
| --- | --- |
| `GET /api/v1/studies` | Optional `patientId`, `accessionNumber`, `studyDate` (YYYYMMDD or YYYYMMDD-YYYYMMDD), `modality`, `limit`, and `offset`. Returns `items` of study summaries and `pagination` (`limit`, `offset`, `returned`, `nextOffset`). Default limit is the smaller of 50 and `MAX_PAGE_SIZE`; offset is bounded by `MAX_PAGE_OFFSET`. |
| `GET /api/v1/studies/{studyInstanceUid}` | Returns one study summary or a safe `not_found` error. |
| `GET /api/v1/studies/{studyInstanceUid}/series` | Optional `limit` and `offset`; returns normalized series summaries and pagination, with the same configured bounds. |
| `GET /api/v1/studies/{studyInstanceUid}/series/{seriesInstanceUid}/instances/{sopInstanceUid}/metadata` | Returns allowlisted instance identifiers and technical metadata only. |
| `GET /api/v1/studies/{studyInstanceUid}/series/{seriesInstanceUid}/instances/{sopInstanceUid}` | Streams the original DICOM instance as `application/dicom` with an attachment filename. |
| `GET /api/v1/studies/{studyInstanceUid}/series/{seriesInstanceUid}/instances/{sopInstanceUid}/content` | Streams an encapsulated document as `application/pdf` or `image/jpeg`, only when DICOM metadata identifies Encapsulated Document and declares one of those MIME types. |

Study summaries include study UID, date, accession number, modalities, description, and series/instance counts. Series summaries include series UID, modality, description, number, and instance count. Instance metadata includes the study, series, and SOP instance UIDs, SOP class, modality, instance number, rows, columns, and frame count. It also includes capabilities derived from the SOP Class UID. Optional metadata fields are returned as `null` when Orthanc has no value. Retrieval responses use `Cache-Control: no-store, private`, `Pragma: no-cache`, and `X-Content-Type-Options: nosniff`. The API unwraps the WADO-RS multipart response and streams the matching content part with a configured upper bound (`MAX_UPSTREAM_RESPONSE_BYTES`); it does not buffer the full instance in memory. The configured bound applies to the entire upstream multipart envelope, including its headers. A stream error after response headers have been sent terminates the body, since the HTTP status can no longer be changed.

The `/content` route supports only DICOM Encapsulated Document objects whose metadata declares `application/pdf` or `image/jpeg` and supplies the matching bulk data. JPEG pixel data, other document types, and waveform objects are not treated as viewable content. No image conversion or ECG waveform rendering is performed.

### Instance capability detection (Milestone 5)

The instance metadata response reports `sopClassUid`, `capabilities.detectedType`, `originalDicomRetrievalAvailable`, `renderedImageAvailable`, and `ecgWaveformPreviewAvailable`, with reason fields when preview is unavailable. The classifier recognizes 12-lead ECG Waveform Storage (`1.2.840.10008.5.1.4.1.1.9.1.1`), General ECG Waveform Storage (`1.2.840.10008.5.1.4.1.1.9.1.2`), Encapsulated PDF Storage (`1.2.840.10008.5.1.4.1.1.104.1`), Visible Light Photographic Image Storage, Secondary Capture, and selected common CR, DX, mammography, CT, MR, US, and PET image SOP Classes. Unknown UIDs are preserved in `sopClassUid` and labeled `Unknown SOP Class`.

`originalDicomRetrievalAvailable` is true for a resolved instance because the authorized original-instance route exists. `renderedImageAvailable` is currently false for all classes: this API does not retrieve or expose a rendered DICOM representation, and it does not probe whether the configured Orthanc endpoint can render that specific instance. ECG waveform preview is always false; waveform bytes being retrievable does not provide a clinical waveform preview. JPEG commonly identifies an image encoding/transfer syntax rather than a distinct SOP Class. This classifier does not inspect transfer syntax, so it does not claim that an image instance is JPEG encoded. Encapsulated JPEG remains available only through `/content` when the M4 metadata checks confirm its MIME type and bulk data.

Not covered by the allowlist: other ECG variants (including ambulatory and 32-bit general ECG), hemodynamic and electrophysiology waveform classes, ophthalmic/other visible-light classes, video, ultrasound multiframe variants beyond the listed class, structured reports, presentation states, radiotherapy, pathology, and vendor-private SOP Classes. These remain `Unknown SOP Class` until explicitly added and tested. DICOM SOP Class names and UIDs follow the DICOM registry; see [DICOM PS3.4 SOP Classes](https://dicom.nema.org/medical/dicom/current/output/chtml/part04/sect_b.5.html) and the [DICOM UID Registry](https://dicom.nema.org/medical/dicom/current/output/chtml/part06/chapter_a.html).

### Future frontend consumption

A future authenticated frontend can call the API routes with `fetch`, check the HTTP status and `Content-Type`, then consume the response body as a stream or use `response.blob()` when the browser workflow needs a local PDF/JPEG object. The original DICOM route returns DICOM bytes and should be handled by a DICOM-aware client; it is not a browser image URL. The service provides attachment disposition and does not enable direct browser access to Orthanc. The frontend must use the API's trusted authentication mechanism and display an appropriate error if a response stream ends early.

### Authorization integration status

Every PACS endpoint calls the `Authorizer` interface before contacting Orthanc. The service's default `DenyAllAuthorizer` rejects every PACS operation, and no client-supplied header is treated as identity. A trusted authentication integration must attach an `AuthenticatedPrincipal`, and an organization-approved authorizer must make resource-level decisions before the service is exposed to callers. Study search additionally checks access to each returned study. The test router injects a test authorizer only for tests.

For copyable Postman and curl examples, response shapes, validation limits, and the current authentication limitation, see [docs/postman-api-examples.md](docs/postman-api-examples.md). An importable collection is available at [docs/postman-api-collection.json](docs/postman-api-collection.json).
