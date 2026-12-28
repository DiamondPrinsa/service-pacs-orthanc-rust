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

All variables are optional for process startup. The Orthanc URL and credentials are required for readiness and PACS access. Values shown below are application defaults when a variable is not set. [`.env.example`](.env.example) provides safe placeholder values for local development; it contains no working credentials.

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

## Implemented read-only API

All PACS endpoints are under `/api/v1`. Search query values are validated and encoded as query parameters; callers cannot choose an upstream URL. Search responses use API-owned camelCase models and omit arbitrary DICOM tags, including patient names.

| Endpoint | Query and response |
| --- | --- |
| `GET /api/v1/studies` | Optional `patientId`, `accessionNumber`, `studyDate` (YYYYMMDD or YYYYMMDD-YYYYMMDD), `modality`, `limit`, and `offset`. Returns `items` of study summaries and `pagination` (`limit`, `offset`, `returned`, `nextOffset`). Default limit is the smaller of 50 and `MAX_PAGE_SIZE`; offset is bounded by `MAX_PAGE_OFFSET`. |
| `GET /api/v1/studies/{studyInstanceUid}` | Returns one study summary or a safe `not_found` error. |
| `GET /api/v1/studies/{studyInstanceUid}/series` | Optional `limit` and `offset`; returns normalized series summaries and pagination, with the same configured bounds. |
| `GET /api/v1/studies/{studyInstanceUid}/series/{seriesInstanceUid}/instances` | Optional `limit` and `offset`; returns paginated SOP Instance UIDs and allowlisted technical summary fields. Patient names and arbitrary DICOM tags are not returned. |
| `GET /api/v1/studies/{studyInstanceUid}/series/{seriesInstanceUid}/instances/{sopInstanceUid}/metadata` | Returns allowlisted instance identifiers and technical metadata only. |
| `GET /api/v1/studies/{studyInstanceUid}/series/{seriesInstanceUid}/instances/{sopInstanceUid}` | Streams the original DICOM instance as `application/dicom` with an attachment filename. |
| `GET /api/v1/studies/{studyInstanceUid}/series/{seriesInstanceUid}/instances/{sopInstanceUid}/content` | Streams an encapsulated document as `application/pdf` or `image/jpeg`, only when DICOM metadata identifies Encapsulated Document and declares one of those MIME types. |

Study summaries include study UID, date, accession number, modalities, description, and series/instance counts. Series summaries include series UID, modality, description, number, and instance count. Instance list summaries include SOP Instance UID, SOP class, modality, instance number, rows, columns, and frame count. Instance metadata includes the study, series, and SOP instance UIDs, SOP class, modality, instance number, rows, columns, and frame count, plus capabilities derived from the SOP Class UID. Optional metadata fields are returned as `null` when Orthanc has no value. Retrieval responses use `Cache-Control: no-store, private`, `Pragma: no-cache`, and `X-Content-Type-Options: nosniff`. The API unwraps the WADO-RS multipart response and streams the matching content part with a configured upper bound (`MAX_UPSTREAM_RESPONSE_BYTES`); it does not buffer the full instance in memory. The configured bound applies to the entire upstream multipart envelope, including its headers. A stream error after response headers have been sent terminates the body, since the HTTP status can no longer be changed.

The `/content` route supports only DICOM Encapsulated Document objects whose metadata declares `application/pdf` or `image/jpeg` and supplies the matching bulk data. JPEG pixel data, other document types, and waveform objects are not treated as viewable content. No image conversion or ECG waveform rendering is performed.

### Instance capability detection (Milestone 5)

The instance metadata response reports `sopClassUid`, `capabilities.detectedType`, `originalDicomRetrievalAvailable`, `renderedImageAvailable`, and `ecgWaveformPreviewAvailable`, with reason fields when preview is unavailable. The classifier recognizes 12-lead ECG Waveform Storage (`1.2.840.10008.5.1.4.1.1.9.1.1`), General ECG Waveform Storage (`1.2.840.10008.5.1.4.1.1.9.1.2`), Encapsulated PDF Storage (`1.2.840.10008.5.1.4.1.1.104.1`), Visible Light Photographic Image Storage, Secondary Capture, and selected common CR, DX, mammography, CT, MR, US, and PET image SOP Classes. Unknown UIDs are preserved in `sopClassUid` and labeled `Unknown SOP Class`.

`originalDicomRetrievalAvailable` is true for a resolved instance because the authorized original-instance route exists. `renderedImageAvailable` is currently false for all classes: this API does not retrieve or expose a rendered DICOM representation, and it does not probe whether the configured Orthanc endpoint can render that specific instance. ECG waveform preview is always false; waveform bytes being retrievable does not provide a clinical waveform preview. JPEG commonly identifies an image encoding/transfer syntax rather than a distinct SOP Class. This classifier does not inspect transfer syntax, so it does not claim that an image instance is JPEG encoded. Encapsulated JPEG remains available only through `/content` when the M4 metadata checks confirm its MIME type and bulk data.

Not covered by the allowlist: other ECG variants (including ambulatory and 32-bit general ECG), hemodynamic and electrophysiology waveform classes, ophthalmic/other visible-light classes, video, ultrasound multiframe variants beyond the listed class, structured reports, presentation states, radiotherapy, pathology, and vendor-private SOP Classes. These remain `Unknown SOP Class` until explicitly added and tested. DICOM SOP Class names and UIDs follow the DICOM registry; see [DICOM PS3.4 SOP Classes](https://dicom.nema.org/medical/dicom/current/output/chtml/part04/sect_b.5.html) and the [DICOM UID Registry](https://dicom.nema.org/medical/dicom/current/output/chtml/part06/chapter_a.html).

### Future frontend consumption

A future authenticated frontend can call the API routes with `fetch`, check the HTTP status and `Content-Type`, then consume the response body as a stream or use `response.blob()` when the browser workflow needs a local PDF/JPEG object. The original DICOM route returns DICOM bytes and should be handled by a DICOM-aware client; it is not a browser image URL. The service provides attachment disposition and does not enable direct browser access to Orthanc. The frontend must use the API's trusted authentication mechanism and display an appropriate error if a response stream ends early.

### Authorization integration status

Every PACS endpoint calls the `Authorizer` interface before contacting Orthanc. Outside the explicitly gated local development mode below, the service's default `DenyAllAuthorizer` rejects every PACS operation. Production does not treat client-supplied headers as identity. A trusted authentication integration must attach an `AuthenticatedPrincipal`, and an organization-approved authorizer must make resource-level decisions before the service is exposed to callers. Study search additionally checks access to each returned study. The test router injects a test authorizer only for tests.

### Local-only static development identity

For local UI work only, configure matching `PACS_DEV_AUTH_TOKEN` values in the Rust and Angular `.env` files, set `PACS_DEV_AUTH_SUBJECT=local-preview-developer`, and set `PACS_DEV_AUTH_ALLOW_ALL_STUDIES=true` in the Rust `.env`. The Rust process refuses this mode outside `APP_ENV=development` or when `API_BIND_ADDR` is not loopback. The token is sent by the browser and visible in its bundle; it is a mock local identity, not a production credential. Remove the token and disable the allow-all setting when local preview work is finished. Without the opt-in settings, the router keeps `DenyAllAuthorizer`.

The OpenAPI 3.1 contract for implemented routes is [docs/openapi.yaml](docs/openapi.yaml). For copyable Postman and curl examples, response shapes, validation limits, and the current authentication limitation, see [docs/postman-api-examples.md](docs/postman-api-examples.md). An importable collection is available at [docs/postman-api-collection.json](docs/postman-api-collection.json).

## Compatibility matrix

| DICOM object | Classification | Original DICOM route | Plain content / rendered image | ECG waveform preview |
| --- | --- | --- | --- | --- |
| Common image instances (selected CR, DX, mammography, CT, MR, US, PET, Secondary Capture, Visible Light Photographic) | Selected SOP Classes have names; other image classes are `Unknown SOP Class` | Available through the authorized original-instance route | No rendered-image route; Orthanc rendering is not probed. JPEG transfer syntax is not inspected. | Not applicable |
| 12-lead ECG Waveform Storage | Detected by SOP Class UID `1.2.840.10008.5.1.4.1.1.9.1.1` | Available as original DICOM bytes | No rendered image | Not available; no clinical waveform renderer is implemented |
| General ECG Waveform Storage | Detected by SOP Class UID `1.2.840.10008.5.1.4.1.1.9.1.2` | Available as original DICOM bytes | No rendered image | Not available; no clinical waveform renderer is implemented |
| Encapsulated PDF Storage | Detected by SOP Class UID `1.2.840.10008.5.1.4.1.1.104.1` | Available as original DICOM bytes | `/content` streams PDF only when metadata confirms `application/pdf` and matching bulk data | Not applicable |
| Encapsulated JPEG content | Content MIME is checked from Encapsulated Document metadata; no separate JPEG SOP Class is assumed | Available as original DICOM bytes | `/content` streams JPEG only when metadata confirms `image/jpeg` and matching bulk data. Ordinary JPEG-compressed DICOM pixel data is not extracted or converted. | Not applicable |

The MIME-type checks on `/content` do not mean all objects of a broad SOP Class are supported. Unknown SOP Classes stay unknown. The response reports `renderedImageAvailable: false` for every class because this API does not expose a rendered DICOM representation and does not check instance-specific rendering at Orthanc.

## Docker and local deployment

The multi-stage [Dockerfile](Dockerfile) builds a release binary and runs it as a non-root user. The local [Compose file](compose.yaml) requires a local `.env` copied from `.env.example`, binds the API port to host loopback, runs the container read-only, drops Linux capabilities, and enables `no-new-privileges`.

```powershell
Copy-Item .env.example .env
docker compose up --build
Invoke-RestMethod http://127.0.0.1:8080/health
```

For production, inject every `ORTHANC_*` credential and other settings through the deployment platform's secret and environment mechanisms. Do not mount `.env` into a production container. Set `API_BIND_ADDR=0.0.0.0:8080` inside a container and publish or route the port only on a private interface. Set the Orthanc DICOMweb URL to a private DNS name reachable from the API container; the Compose file intentionally does not start or expose Orthanc.

## Network, proxy, TLS, and CORS guidance

- Place the API and Orthanc on private, access-controlled networks. Permit API egress only to the configured Orthanc host and DICOMweb TLS port; permit inbound API traffic only from the trusted reverse proxy or approved callers. Orthanc must not be directly reachable from browsers or public networks.
- Use HTTPS for Orthanc in production; configuration validation rejects an HTTP Orthanc URL in production mode. Install the issuing private CA in the container trust store when using an internal certificate authority. Do not disable certificate verification.
- Terminate public TLS at a maintained reverse proxy or load balancer. Forward only the required API paths and health/readiness paths, set request and idle timeouts compatible with bounded streaming, and preserve the API response headers. The proxy must not inject identity headers that this service treats as authentication: no trusted identity middleware is implemented here.
- The production router currently uses `DenyAllAuthorizer`. TLS and a reverse proxy do not replace the missing trusted authentication and authorization integration. Keep PACS routes inaccessible to application users until that integration is deployed and reviewed.
- Configure `ALLOWED_CORS_ORIGINS` with exact trusted `http(s)://host[:port]` origins. The default is empty. CORS is a browser policy, not authentication; it does not prevent non-browser clients from reaching an exposed API.
- Keep Orthanc credentials and the internal DICOMweb URL server-side. Do not include them in frontend configuration, browser requests, logs, proxy access logs, or support examples.

## Security review checklist

- [x] Request logs include request ID, method, response status, and handler latency; they do not log query parameters, UIDs, patient data, or bodies.
- [x] Upstream and configuration errors returned by the API are generic and do not include PACS response bodies, credentials, or internal URLs. Orthanc config debug output is redacted.
- [x] Upstream requests use a configured base URL and fixed DICOMweb route segments. Redirects and ambient proxies are disabled. BulkDataURI is restricted to the configured origin/root and rejects URL user information, query, and fragment.
- [x] PACS handlers validate UIDs and call the `Authorizer` before upstream access. The default authorizer denies all operations; identity-provider integration is still required.
- [x] QIDO JSON is bounded by `MAX_UPSTREAM_RESPONSE_BYTES`; WADO multipart streams are incrementally parsed and bounded by the same limit, including multipart overhead. Implemented handlers do not consume request bodies.
- [x] Patient-content retrieval responses set `no-store, private`, `Pragma: no-cache`, and `nosniff`.
- [x] CORS uses exact configured origins, allows only GET, and has no wildcard or credential allowance by default.
- [x] Unsupported encapsulated types return 415. ECG waveform preview and rendered DICOM image capability remain false; retrieval is not represented as preview support.
- [ ] Add and review trusted authentication, resource policy, audit requirements, and production identity propagation before enabling PACS access.
- [ ] Validate TLS certificates, private routing, proxy buffering/timeouts, firewall policy, secret injection, and Orthanc DICOMweb compatibility in the deployment environment.
