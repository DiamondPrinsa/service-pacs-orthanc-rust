# Postman API examples

This guide matches the routes currently registered by the service. The examples use `baseUrl = http://localhost:{{SERVICE_PORT}}`; the default `API_BIND_ADDR` is `127.0.0.1:8080`, so set `SERVICE_PORT` to `8080` for a default local run. If `API_BIND_ADDR` is changed, use its port. The bind address affects where the server listens; `baseUrl` must use an address reachable from Postman.

Import `postman-api-collection.json` and set the collection variable `baseUrl` to `http://localhost:8080` (or your service URL). The collection contains GET requests only and no secrets.

## Authentication behavior

`/health` and `/ready` do not require caller authentication. Every `/api/v1/...` PACS route asks the configured `Authorizer` for permission. Without explicit local development auth configuration, the router uses `DenyAllAuthorizer` and PACS calls return `403 Forbidden`. Production does not treat request headers as identity. The local-only static development token is documented in the Rust README; it is not a production credential. A trusted middleware integration must attach an `AuthenticatedPrincipal` and an approved authorizer must allow the requested resource before production PACS calls can succeed.

Orthanc Basic credentials are separate server-side configuration (`ORTHANC_USERNAME` and `ORTHANC_PASSWORD`). They are sent by the service to Orthanc, not by Postman to this API. Keep those credentials out of the collection. `/ready` checks that configured upstream connection; it does not authenticate the Postman caller.

All API requests are GET requests. They have no request body and need no `Content-Type` header. Responses are JSON. The service adds an `x-request-id` response header to requests that reach the application; use its value when correlating logs or an error response.

## Endpoint reference

### Health

- **Purpose:** Report that the service process is responding. Orthanc is not checked.
- **Method and URL:** `GET {{baseUrl}}/health`
- **Headers/authentication:** None required; no body.
- **Parameters:** None.
- **Postman:** Create a GET request with the URL above. Leave Authorization set to **No Auth**.
- **curl:**

```sh
curl --request GET '{{baseUrl}}/health'
```

- **Success:** `200 OK`

```json
{
  "status": "ok",
  "dependencies": { "orthanc": { "status": "not_checked" } }
}
```

### Readiness

- **Purpose:** Check whether the service has valid Orthanc configuration and can make an authenticated lightweight DICOMweb studies query (`limit=1`).
- **Method and URL:** `GET {{baseUrl}}/ready`
- **Headers/authentication:** None required from the caller; no body. The API uses configured Orthanc Basic credentials upstream.
- **Parameters:** None.
- **Postman:** GET, Authorization **No Auth**.
- **curl:**

```sh
curl --request GET '{{baseUrl}}/ready'
```

- **Success:** `200 OK` when the upstream query succeeds.

```json
{
  "status": "ready",
  "dependencies": { "orthanc": { "status": "ok" } }
}
```

- **Common error:** `503 Service Unavailable` if Orthanc configuration is absent/invalid, or the upstream is unreachable, times out, or rejects its configured credentials.

```json
{
  "status": "not_ready",
  "dependencies": {
    "orthanc": {
      "status": "error",
      "message": "Orthanc is unreachable or authentication failed."
    }
  }
}
```

If configuration is missing or invalid, the message is `Orthanc configuration is missing or invalid.` The upstream readiness timeout defaults to 2 seconds (`ORTHANC_READINESS_TIMEOUT_SECS`).

### Search studies

- **Purpose:** Search and return a paged list of normalized study summaries.
- **Method and URL:** `GET {{baseUrl}}/api/v1/studies`
- **Headers/authentication:** No caller header or credential is implemented. Postman Authorization **No Auth** reproduces the current unauthenticated behavior, which is `403 Forbidden`. A trusted auth integration and allowing policy are required for success.
- **Query parameters:** All optional. `patientId` (up to 64 printable ASCII characters), `accessionNumber` (up to 16), `studyDate` (`YYYYMMDD` or inclusive `YYYYMMDD-YYYYMMDD`), `modality` (1–16 ASCII letters/digits; normalized uppercase), `limit` (1 through configured `MAX_PAGE_SIZE`, default max 100), and `offset` (0 through configured `MAX_PAGE_OFFSET`, default max 1,000,000). Defaults: `limit=50` (or lower configured max), `offset=0`. Unknown or duplicate parameters are rejected.
- **Postman Params:** `patientId` = `TEST-001`; `studyDate` = `20250101-20251231`; `modality` = `CT`; `limit` = `20`; `offset` = `0` (all are optional; remove filters you do not need).
- **Example URL:** `{{baseUrl}}/api/v1/studies?patientId=TEST-001&studyDate=20250101-20251231&modality=CT&limit=20&offset=0`
- **curl:**

```sh
curl --request GET '{{baseUrl}}/api/v1/studies?patientId=TEST-001&studyDate=20250101-20251231&modality=CT&limit=20&offset=0'
```

- **Success:** `200 OK` when authorization allows the search and Orthanc responds. `items` contains allowlisted summaries; optional data fields can be `null` and `modalitiesInStudy` is an array.

```json
{
  "items": [
    {
      "studyInstanceUid": "1.2.840.10008.1.2.3.4.5",
      "studyDate": "20250314",
      "accessionNumber": "ACC-TEST-001",
      "modalitiesInStudy": ["CT"],
      "studyDescription": "Example study",
      "numberOfSeries": 2,
      "numberOfInstances": 45
    }
  ],
  "pagination": { "limit": 20, "offset": 0, "returned": 1, "nextOffset": null }
}
```

- **Common errors:** `403` for denied authorization; `400` for invalid, duplicate, or unknown query parameters; `502` for unavailable/invalid/oversized upstream responses; `504` for upstream timeout; `408` if the request is cancelled by the service timeout.

### Get one study

- **Purpose:** Return one normalized study summary.
- **Method and URL:** `GET {{baseUrl}}/api/v1/studies/{{studyInstanceUid}}`
- **Headers/authentication:** No caller authentication mechanism is currently implemented. Use **No Auth** to see the default 403; a trusted integration and allow policy are required for success.
- **Path parameter:** `studyInstanceUid` required; use a DICOM UID composed of dot-separated numeric components (for example `1.2.840.10008.1.2.3.4.5`). Each component must be nonempty, and multi-digit components cannot start with zero; maximum length 64.
- **Query/body:** None; no body.
- **Postman:** Replace `{{studyInstanceUid}}` with a test UID available in Orthanc.
- **curl:**

```sh
curl --request GET '{{baseUrl}}/api/v1/studies/1.2.840.10008.1.2.3.4.5'
```

- **Success:** `200 OK`, same study summary object as in the search response.

```json
{
  "studyInstanceUid": "1.2.840.10008.1.2.3.4.5",
  "studyDate": "20250314",
  "accessionNumber": "ACC-TEST-001",
  "modalitiesInStudy": ["CT"],
  "studyDescription": "Example study",
  "numberOfSeries": 2,
  "numberOfInstances": 45
}
```

- **Common errors:** `403` authorization denied; `400` invalid UID; `404` when no matching study exists; `502`, `504`, or `408` for upstream/service request failures as described above.

### List study series

- **Purpose:** Return a paged list of normalized series summaries for one study.
- **Method and URL:** `GET {{baseUrl}}/api/v1/studies/{{studyInstanceUid}}/series`
- **Headers/authentication:** No caller credential/header is implemented; current default is 403. A trusted auth integration and allowing policy are required for success.
- **Path parameter:** Required `studyInstanceUid`, with the numeric dotted UID format described above.
- **Query parameters:** Optional `limit` (1 through configured `MAX_PAGE_SIZE`, default max 100; default value is 50 or lower configured max) and `offset` (0 through configured `MAX_PAGE_OFFSET`, default 0). Unknown or duplicate parameters are invalid.
- **Postman Params:** `limit` = `20`; `offset` = `0`.
- **Example URL:** `{{baseUrl}}/api/v1/studies/1.2.840.10008.1.2.3.4.5/series?limit=20&offset=0`
- **curl:**

```sh
curl --request GET '{{baseUrl}}/api/v1/studies/1.2.840.10008.1.2.3.4.5/series?limit=20&offset=0'
```

- **Success:** `200 OK`.

```json
{
  "items": [
    {
      "seriesInstanceUid": "1.2.840.10008.1.2.3.4.5.6",
      "modality": "CT",
      "seriesDescription": "Axial series",
      "seriesNumber": 1,
      "numberOfInstances": 45
    }
  ],
  "pagination": { "limit": 20, "offset": 0, "returned": 1, "nextOffset": null }
}
```

- **Common errors:** `403` denied; `400` invalid UID/pagination; `502`, `504`, or `408` for upstream/service request failures. There is no separately implemented “study not found” check on this route; an empty upstream series result is a successful empty page.

### List instances in a series

- **Purpose:** Return a page of SOP Instance UIDs and allowlisted technical summary fields for selecting an instance. No patient names or arbitrary DICOM tags are returned.
- **Method and URL:** `GET {{baseUrl}}/api/v1/studies/{{studyInstanceUid}}/series/{{seriesInstanceUid}}/instances`
- **Headers/authentication:** No caller credential/header is implemented; the default authorizer denies PACS requests with `403`. A trusted auth integration and allowing resource policy are required for success.
- **Path parameters:** Required study and series UIDs; both use the numeric dotted UID format described above.
- **Query parameters:** Optional `limit` and `offset`, with the same configured bounds as the series endpoint.
- **Example URL:** `{{baseUrl}}/api/v1/studies/1.2.840.10008.1.2.3.4.5/series/1.2.840.10008.1.2.3.4.5.6/instances?limit=20&offset=0`
- **Success:** `200 OK`, with `items` and `pagination` (`limit`, `offset`, `returned`, `nextOffset`). Each item contains `sopInstanceUid`, nullable `sopClassUid`, `modality`, `instanceNumber`, `rows`, `columns`, and `numberOfFrames`.
- **Common errors:** `403` denied; `400` invalid UID/pagination; `502`, `504`, or `408` for upstream/service request failures.

### Get instance metadata

- **Purpose:** Return allowlisted identifiers and technical metadata for one DICOM instance. This does not retrieve or render the DICOM file.
- **Method and URL:** `GET {{baseUrl}}/api/v1/studies/{{studyInstanceUid}}/series/{{seriesInstanceUid}}/instances/{{sopInstanceUid}}/metadata`
- **Headers/authentication:** No caller auth header or credential is implemented; current default is 403. A trusted integration and allowing policy are required for success.
- **Path parameters:** Required `studyInstanceUid`, `seriesInstanceUid`, and `sopInstanceUid`; each must be a valid dotted numeric UID as described above.
- **Query/body:** None; no body.
- **Postman:** Replace each placeholder with UIDs from your test PACS.
- **curl:**

```sh
curl --request GET '{{baseUrl}}/api/v1/studies/1.2.840.10008.1.2.3.4.5/series/1.2.840.10008.1.2.3.4.5.6/instances/1.2.840.10008.1.2.3.4.5.6.7/metadata'
```

- **Success:** `200 OK`.

```json
{
  "studyInstanceUid": "1.2.840.10008.1.2.3.4.5",
  "seriesInstanceUid": "1.2.840.10008.1.2.3.4.5.6",
  "sopInstanceUid": "1.2.840.10008.1.2.3.4.5.6.7",
  "sopClassUid": "1.2.840.10008.5.1.4.1.1.2",
  "modality": "CT",
  "instanceNumber": 1,
  "rows": 512,
  "columns": 512,
  "numberOfFrames": null,
  "capabilities": {
    "detectedType": "CT Image Storage",
    "originalDicomRetrievalAvailable": true,
    "renderedImageAvailable": false,
    "renderedImageReason": "This service does not expose rendered DICOM images, and Orthanc rendering availability has not been probed.",
    "ecgWaveformPreviewAvailable": false,
    "ecgWaveformPreviewReason": "This SOP Class is not a supported ECG waveform preview type."
  }
}
```

- **Common errors:** `403` denied; `400` invalid UID; `404` when no matching instance exists; `502`, `504`, or `408` for upstream/service request failures.

### Retrieve original DICOM instance

- **Purpose:** Stream the original DICOM object. This does not render pixels or waveform samples.
- **Method and URL:** `GET {{baseUrl}}/api/v1/studies/{{studyInstanceUid}}/series/{{seriesInstanceUid}}/instances/{{sopInstanceUid}}`
- **Authorization:** Same trusted-principal and per-resource authorization boundary described above; the default remains 403.
- **Success:** `200 OK`, `Content-Type: application/dicom`, attachment `Content-Disposition`, and no-store cache headers. Consume as a stream or save as a DICOM file; it is not an image URL.
- **curl:**

```sh
curl --fail --show-error --output instance.dcm '{{baseUrl}}/api/v1/studies/1.2.840.10008.1.2.3.4.5/series/1.2.840.10008.1.2.3.4.5.6/instances/1.2.840.10008.1.2.3.4.5.6.7'
```

### Retrieve confirmed encapsulated PDF/JPEG

- **Purpose:** Stream the embedded content only after DICOM metadata confirms Encapsulated Document and declares `application/pdf` or `image/jpeg`.
- **Method and URL:** `GET {{baseUrl}}/api/v1/studies/{{studyInstanceUid}}/series/{{seriesInstanceUid}}/instances/{{sopInstanceUid}}/content`
- **Authorization:** Same trusted-principal and per-resource authorization boundary; the default remains 403.
- **Success:** `200 OK` with `application/pdf` or `image/jpeg`, safe attachment disposition, and no-store cache headers. Other document types return `415 unsupported_content_type`.
- **curl:**

```sh
curl --fail --show-error --output document.bin '{{baseUrl}}/api/v1/studies/1.2.840.10008.1.2.3.4.5/series/1.2.840.10008.1.2.3.4.5.6/instances/1.2.840.10008.1.2.3.4.5.6.7/content'
```

The metadata capability object reports 12-lead and General ECG waveform classes, but `ecgWaveformPreviewAvailable` is false. It also reports `renderedImageAvailable` false because the service has no rendered-image route and does not probe Orthanc's renderer. JPEG transfer syntax for ordinary image instances is not detected or converted.

## Shared PACS error examples

Authorization denial (`403 Forbidden`) uses an envelope. The `request_id` is generated per request and varies; it also appears in the response `x-request-id` header.

```json
{
  "error": {
    "code": "forbidden",
    "message": "Access to this resource is not allowed.",
    "details": {
      "reason": "Authentication is required to access this resource.",
      "request_id": "<generated-request-id>"
    }
  }
}
```

An invalid request (`400 Bad Request`) has this shape:

```json
{
  "error": {
    "code": "invalid_request",
    "message": "The request parameters are invalid."
  }
}
```

Other PACS error envelopes use the same `{ "error": { "code", "message" } }` shape. Codes/messages are `not_found` / `The requested resource was not found.` (`404`), `pacs_unavailable` / `The PACS request could not be completed.` (`502`), `upstream_response_too_large` / `The PACS response exceeded the configured limit.` (`502`), `invalid_upstream_response` / `The PACS returned an invalid response.` (`502`), `upstream_timeout` / `The PACS request timed out.` (`504`), and `request_cancelled` / `The PACS request was cancelled.` (`408`). A timeout at the outer request middleware also uses `408`; its response body is provided by the middleware and is not the `ApiError` envelope.

## Not implemented

There are no patient-level routes, series-detail route, arbitrary tag endpoint, image conversion, rendered-image route, or ECG waveform renderer. The instance metadata route returns only its documented allowlist. The service routes are GET-only and define no request bodies.
