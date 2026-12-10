//! First-party NELRoot Image Hub HTTP service backed by S3-compatible object storage.
//!
//! Tigris is configured through NELROOT_HUB_TIGRIS_* environment variables.
//! Public reads are unauthenticated; uploads and manifest publication require
//! the bearer token. Artifacts and metadata are immutable/content-addressed.

use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use nelroot::core::hub::{self, HubCatalog, HubCatalogEntry, HubManifest};
use object_store::{
    ObjectStore, aws::AmazonS3Builder, local::LocalFileSystem, path::Path as ObjectPath,
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    env,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};
use subtle::ConstantTimeEq;
use tokio::{net::TcpListener, sync::Mutex};

const MAX_ARTIFACT_BYTES: usize = 512 * 1024 * 1024;
const MAX_MANIFEST_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone)]
struct AppState {
    store: Arc<dyn ObjectStore>,
    public_url: String,
    publish_token: Arc<String>,
    catalog_lock: Arc<Mutex<()>>,
}

#[derive(Debug)]
struct ApiError(StatusCode, String);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(ErrorResponse { error: self.1 })).into_response()
    }
}

#[derive(Serialize)]
struct ErrorResponse {
    error: String,
}

#[derive(Serialize)]
struct UploadResponse {
    sha256: String,
    size_bytes: usize,
    stored: bool,
}

#[derive(Serialize)]
struct PublishResponse {
    id: String,
    manifest_sha256: String,
    manifest_url: String,
    catalog_entries: usize,
}

type ApiResult<T> = Result<T, ApiError>;

fn api_error(status: StatusCode, message: impl Into<String>) -> ApiError {
    ApiError(status, message.into())
}

fn digest_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn valid_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn artifact_key(digest: &str) -> String {
    format!("artifacts/{digest}.tar.gz")
}

fn manifest_key(digest: &str) -> String {
    format!("manifests/{digest}.json")
}

const CATALOG_KEY: &str = "catalog.json";

fn authorized(headers: &HeaderMap, state: &AppState) -> bool {
    let Some(token) = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
    else {
        return false;
    };

    let supplied = token.as_bytes();
    let expected = state.publish_token.as_bytes();
    supplied.len() == expected.len() && bool::from(supplied.ct_eq(expected))
}

fn require_auth(headers: &HeaderMap, state: &AppState) -> ApiResult<()> {
    if authorized(headers, state) {
        Ok(())
    } else {
        Err(api_error(
            StatusCode::UNAUTHORIZED,
            "valid bearer token required",
        ))
    }
}

fn storage_error(error: object_store::Error, missing_message: &str) -> ApiError {
    match error {
        object_store::Error::NotFound { .. } => api_error(StatusCode::NOT_FOUND, missing_message),
        other => api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Tigris object storage error: {other}"),
        ),
    }
}

async fn read_object(state: &AppState, key: &str, missing_message: &str) -> ApiResult<Bytes> {
    let path = ObjectPath::from(key);
    let result = state
        .store
        .get(&path)
        .await
        .map_err(|error| storage_error(error, missing_message))?;
    result
        .bytes()
        .await
        .map_err(|error| api_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))
}

async fn write_object(state: &AppState, key: &str, bytes: &[u8]) -> ApiResult<()> {
    state
        .store
        .put(&ObjectPath::from(key), bytes.to_vec().into())
        .await
        .map_err(|error| {
            api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("could not write Tigris object: {error}"),
            )
        })?;
    Ok(())
}

async fn load_catalog_file(state: &AppState) -> ApiResult<HubCatalog> {
    let bytes = read_object(state, CATALOG_KEY, "catalog not found").await?;
    if bytes.len() > MAX_MANIFEST_BYTES {
        return Err(api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "stored catalog exceeds the 8 MiB metadata limit",
        ));
    }
    let catalog: HubCatalog = serde_json::from_slice(&bytes)
        .map_err(|error| api_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    hub::validate_catalog(&catalog)
        .map_err(|error| api_error(StatusCode::INTERNAL_SERVER_ERROR, error))?;
    Ok(catalog)
}

async fn verify_artifact(state: &AppState, digest: &str) -> ApiResult<Bytes> {
    if !valid_digest(digest) {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "invalid SHA-256 identifier",
        ));
    }
    let bytes = read_object(state, &artifact_key(digest), "artifact not found").await?;
    if bytes.is_empty() || bytes.len() > MAX_ARTIFACT_BYTES {
        return Err(api_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "stored artifact has an invalid size",
        ));
    }
    if digest_hex(&bytes) != digest {
        return Err(api_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "stored artifact failed SHA-256 verification",
        ));
    }
    Ok(bytes)
}

async fn health() -> Json<serde_json::Value> {
    Json(serde_json::json!({
        "service": "NELRoot Image Hub",
        "status": "ok",
        "storage": "object-store",
        "api_version": 1
    }))
}

async fn get_catalog(State(state): State<AppState>) -> ApiResult<Json<HubCatalog>> {
    Ok(Json(load_catalog_file(&state).await?))
}

async fn get_manifest(
    State(state): State<AppState>,
    Path(digest): Path<String>,
) -> ApiResult<Response> {
    if !valid_digest(&digest) {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "invalid manifest SHA-256",
        ));
    }
    let bytes = read_object(&state, &manifest_key(&digest), "manifest not found").await?;
    if bytes.len() > MAX_MANIFEST_BYTES {
        return Err(api_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "stored manifest exceeds the 8 MiB metadata limit",
        ));
    }
    if digest_hex(&bytes) != digest {
        return Err(api_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "stored manifest failed SHA-256 verification",
        ));
    }
    let manifest: HubManifest = serde_json::from_slice(&bytes)
        .map_err(|error| api_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    hub::validate_manifest(&manifest)
        .map_err(|error| api_error(StatusCode::UNPROCESSABLE_ENTITY, error))?;

    let mut response = Response::new(axum::body::Body::from(bytes));
    *response.status_mut() = StatusCode::OK;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=31536000, immutable"),
    );
    Ok(response)
}

async fn get_artifact(
    State(state): State<AppState>,
    Path(digest): Path<String>,
) -> ApiResult<Response> {
    let bytes = verify_artifact(&state, &digest).await?;
    let mut response = Response::new(axum::body::Body::from(bytes));
    *response.status_mut() = StatusCode::OK;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/gzip"),
    );
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=31536000, immutable"),
    );
    Ok(response)
}

async fn upload_artifact(
    State(state): State<AppState>,
    Path(digest): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<UploadResponse>)> {
    require_auth(&headers, &state)?;
    if !valid_digest(&digest) {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "invalid SHA-256 identifier",
        ));
    }
    if body.is_empty() || body.len() > MAX_ARTIFACT_BYTES {
        return Err(api_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "artifact must be between 1 byte and 512 MiB",
        ));
    }
    if digest_hex(&body) != digest {
        return Err(api_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "uploaded artifact does not match its SHA-256 identifier",
        ));
    }

    let key = artifact_key(&digest);
    let stored = match read_object(&state, &key, "artifact not found").await {
        Ok(existing) => {
            if existing.as_ref() != body.as_ref() {
                return Err(api_error(
                    StatusCode::CONFLICT,
                    "immutable artifact identifier already exists with different content",
                ));
            }
            false
        }
        Err(error) if error.0 == StatusCode::NOT_FOUND => {
            write_object(&state, &key, &body).await?;
            true
        }
        Err(error) => return Err(error),
    };

    Ok((
        if stored {
            StatusCode::CREATED
        } else {
            StatusCode::OK
        },
        Json(UploadResponse {
            sha256: digest,
            size_bytes: body.len(),
            stored,
        }),
    ))
}

async fn publish_manifest(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<PublishResponse>)> {
    require_auth(&headers, &state)?;
    if body.is_empty() || body.len() > MAX_MANIFEST_BYTES {
        return Err(api_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "manifest must be between 1 byte and 8 MiB",
        ));
    }

    let mut manifest: HubManifest = serde_json::from_slice(&body)
        .map_err(|error| api_error(StatusCode::BAD_REQUEST, error.to_string()))?;
    hub::validate_manifest(&manifest)
        .map_err(|error| api_error(StatusCode::UNPROCESSABLE_ENTITY, error))?;

    let _guard = state.catalog_lock.lock().await;
    let artifact_digest = manifest.image.rootfs.sha256.to_ascii_lowercase();
    manifest.image.rootfs.sha256 = artifact_digest.clone();

    let artifact = verify_artifact(&state, &artifact_digest).await?;
    if artifact.len() as u64 != manifest.image.rootfs.size_bytes {
        return Err(api_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "manifest rootfs size_bytes does not match the stored artifact",
        ));
    }
    manifest.image.rootfs.download_url =
        format!("{}/v1/artifacts/{artifact_digest}", state.public_url);
    hub::validate_manifest(&manifest)
        .map_err(|error| api_error(StatusCode::UNPROCESSABLE_ENTITY, error))?;

    let mut catalog = load_catalog_file(&state).await?;
    if catalog.images.iter().any(|entry| {
        entry.id == manifest.image.id && entry.architecture == manifest.image.architecture
    }) {
        return Err(api_error(
            StatusCode::CONFLICT,
            "image ID already exists for this architecture; published image variants are immutable",
        ));
    }

    let manifest_bytes = serde_json::to_vec_pretty(&manifest)
        .map_err(|error| api_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    let manifest_digest = digest_hex(&manifest_bytes);
    let manifest_url = format!("{}/v1/manifests/{manifest_digest}", state.public_url);
    let entry = HubCatalogEntry {
        id: manifest.image.id.clone(),
        name: manifest.image.name.clone(),
        version: manifest.image.version.clone(),
        distribution: manifest.image.distribution.clone(),
        architecture: manifest.image.architecture.clone(),
        description: manifest.image.description.clone(),
        manifest_url: manifest_url.clone(),
        manifest_sha256: manifest_digest.clone(),
        tags: manifest.image.tags.clone(),
    };

    write_object(&state, &manifest_key(&manifest_digest), &manifest_bytes).await?;
    catalog.images.push(entry);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| api_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
        .as_secs();
    catalog.generated_at = format!("unix:{now}");
    hub::validate_catalog(&catalog)
        .map_err(|error| api_error(StatusCode::INTERNAL_SERVER_ERROR, error))?;
    let catalog_bytes = serde_json::to_vec_pretty(&catalog)
        .map_err(|error| api_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    write_object(&state, CATALOG_KEY, &catalog_bytes).await?;

    Ok((
        StatusCode::CREATED,
        Json(PublishResponse {
            id: manifest.image.id,
            manifest_sha256: manifest_digest,
            manifest_url,
            catalog_entries: catalog.images.len(),
        }),
    ))
}

fn required_env(name: &str) -> Result<String, Box<dyn std::error::Error>> {
    env::var(name).map_err(|_| format!("required environment variable {name} is not set").into())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let public_url = required_env("NELROOT_HUB_PUBLIC_URL")?
        .trim_end_matches('/')
        .to_string();
    let parsed_url = reqwest::Url::parse(&public_url)?;
    if parsed_url.scheme() != "https"
        || parsed_url.host_str().is_none()
        || !parsed_url.username().is_empty()
        || parsed_url.password().is_some()
    {
        return Err("NELROOT_HUB_PUBLIC_URL must be an HTTPS URL without credentials".into());
    }

    let backend = env::var("NELROOT_HUB_STORAGE_BACKEND").unwrap_or_else(|_| "tigris".into());
    let store: Arc<dyn ObjectStore> = match backend.as_str() {
        "tigris" => {
            let endpoint = env::var("NELROOT_HUB_TIGRIS_ENDPOINT")
                .unwrap_or_else(|_| "https://t3.storage.dev".into());
            let parsed_endpoint = reqwest::Url::parse(&endpoint)?;
            if !matches!(parsed_endpoint.scheme(), "https" | "http")
                || parsed_endpoint.host_str().is_none()
                || !parsed_endpoint.username().is_empty()
                || parsed_endpoint.password().is_some()
                || parsed_endpoint.query().is_some()
                || parsed_endpoint.fragment().is_some()
            {
                return Err("NELROOT_HUB_TIGRIS_ENDPOINT must be an HTTP(S) endpoint URL without credentials, query or fragment".into());
            }
            if parsed_endpoint.scheme() == "http"
                && env::var("NELROOT_HUB_TIGRIS_ALLOW_HTTP").as_deref() != Ok("true")
            {
                return Err("HTTP Tigris-compatible endpoints require NELROOT_HUB_TIGRIS_ALLOW_HTTP=true; use HTTPS in production".into());
            }
            Arc::new(
                AmazonS3Builder::new()
                    .with_bucket_name(required_env("NELROOT_HUB_TIGRIS_BUCKET")?)
                    .with_region(
                        env::var("NELROOT_HUB_TIGRIS_REGION").unwrap_or_else(|_| "auto".into()),
                    )
                    .with_endpoint(endpoint)
                    .with_access_key_id(required_env("NELROOT_HUB_TIGRIS_ACCESS_KEY_ID")?)
                    .with_secret_access_key(required_env("NELROOT_HUB_TIGRIS_SECRET_ACCESS_KEY")?)
                    .with_allow_http(parsed_endpoint.scheme() == "http")
                    .build()?,
            )
        }
        "local" => {
            let local_dir = required_env("NELROOT_HUB_LOCAL_DIR")?;
            std::fs::create_dir_all(&local_dir)?;
            Arc::new(LocalFileSystem::new_with_prefix(local_dir)?)
        }
        _ => return Err("NELROOT_HUB_STORAGE_BACKEND must be 'tigris' or 'local'".into()),
    };

    let publish_token = required_env("NELROOT_HUB_PUBLISH_TOKEN")?;
    if publish_token.len() < 32 {
        return Err("NELROOT_HUB_PUBLISH_TOKEN must contain at least 32 bytes".into());
    }
    let bind = env::var("NELROOT_HUB_BIND").unwrap_or_else(|_| "0.0.0.0:8787".into());

    let initial_catalog = HubCatalog {
        schema_version: 1,
        generated_at: "unix:0".into(),
        images: Vec::new(),
    };
    match store.get(&ObjectPath::from(CATALOG_KEY)).await {
        Ok(_) => {}
        Err(object_store::Error::NotFound { .. }) => {
            store
                .put(
                    &ObjectPath::from(CATALOG_KEY),
                    serde_json::to_vec_pretty(&initial_catalog)?.into(),
                )
                .await?;
        }
        Err(error) => return Err(error.into()),
    }

    let state = AppState {
        store,
        public_url,
        publish_token: Arc::new(publish_token),
        catalog_lock: Arc::new(Mutex::new(())),
    };

    // Validate the persisted catalog before accepting traffic.
    load_catalog_file(&state).await.map_err(|error| {
        format!(
            "could not load NELRoot Hub catalog from object storage: {}",
            error.1
        )
    })?;

    let app = Router::new()
        .route("/healthz", get(health))
        .route("/v1/catalog", get(get_catalog))
        .route("/v1/manifests/{digest}", get(get_manifest))
        .route(
            "/v1/artifacts/{digest}",
            get(get_artifact).post(upload_artifact),
        )
        .route("/v1/manifests", post(publish_manifest))
        .layer(DefaultBodyLimit::max(MAX_ARTIFACT_BYTES))
        .with_state(state);

    let listener = TcpListener::bind(&bind).await?;
    println!("NELRoot Image Hub listening on http://{bind}");
    println!("Public URL configured as {parsed_url}");
    println!("Object storage backend: {backend}");
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}
