mod access;
mod chunked;
mod db;
mod routes;
mod storage;

use axum::{
    extract::{DefaultBodyLimit, Request, State},
    http::StatusCode,
    middleware::{self, Next},
    response::Response,
    routing::{get, post, put},
    Router,
};
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::sync::RwLock;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

pub struct AppState {
    pub db: db::Database,
    pub storage: storage::Storage,
    pub chunked_uploads: RwLock<std::collections::HashMap<String, chunked::ChunkedUpload>>,
    pub config: Config,
    /// Set when SPACETAXI_ACCESS_TEAM and SPACETAXI_ACCESS_AUD are
    pub access: Option<access::AccessVerifier>,
}

#[derive(Clone)]
pub struct Config {
    pub max_file_size: u64,
    pub data_dir: std::path::PathBuf,
    pub host: String,
    /// Public listener: download pages only. Exposed to the internet.
    pub port: u16,
    /// Admin listener: uploads (and later the web GUI). Reach it only
    /// through the Cloudflare Tunnel with Access in front.
    pub admin_port: u16,
    /// Optional shared secret. When set, every admin request must carry
    /// `Authorization: Bearer <token>`. Second lock behind Cloudflare Access.
    pub upload_token: Option<String>,
    /// Base URL put in share links, e.g. https://spacetaxi.cc
    pub public_url: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            max_file_size: 5 * 1024 * 1024 * 1024, // 5GB
            data_dir: std::path::PathBuf::from("./data"),
            host: "127.0.0.1".to_string(),
            port: 3000,
            admin_port: 3001,
            upload_token: None,
            public_url: None,
        }
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Initialize tracing
    tracing_subscriber::registry()
        .with(tracing_subscriber::EnvFilter::new(
            std::env::var("RUST_LOG")
                .unwrap_or_else(|_| "spacetaxi_server=debug,tower_http=debug".into()),
        ))
        .with(tracing_subscriber::fmt::layer())
        .init();

    // Load config from environment
    let config = Config {
        data_dir: std::env::var("SPACETAXI_DATA_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|_| std::path::PathBuf::from("./data")),
        host: std::env::var("SPACETAXI_HOST").unwrap_or_else(|_| "127.0.0.1".to_string()),
        port: std::env::var("SPACETAXI_PORT")
            .ok()
            .and_then(|p| p.parse().ok())
            .unwrap_or(3000),
        admin_port: std::env::var("SPACETAXI_ADMIN_PORT")
            .ok()
            .and_then(|p| p.parse().ok())
            .unwrap_or(3001),
        upload_token: std::env::var("SPACETAXI_UPLOAD_TOKEN")
            .ok()
            .filter(|t| !t.is_empty()),
        public_url: std::env::var("SPACETAXI_PUBLIC_URL")
            .ok()
            .map(|u| u.trim_end_matches('/').to_string())
            .filter(|u| !u.is_empty()),
        ..Default::default()
    };

    // Ensure data directory exists
    // Errors here name the path: a bare "Permission denied" at startup
    // gives no clue which directory the service user can't write.
    let with_path = |what: &str, path: &std::path::Path, e: std::io::Error| {
        format!(
            "{} {}: {} (does the service user own the data directory?)",
            what,
            path.display(),
            e
        )
    };
    std::fs::create_dir_all(&config.data_dir)
        .map_err(|e| with_path("creating", &config.data_dir, e))?;
    let files_dir = config.data_dir.join("files");
    std::fs::create_dir_all(&files_dir).map_err(|e| with_path("creating", &files_dir, e))?;
    // Chunked-upload sessions live in memory, so any chunks on disk at
    // startup belong to sessions lost in a restart. Clear them out.
    let chunks_dir = config.data_dir.join("chunks");
    if chunks_dir.exists() {
        std::fs::remove_dir_all(&chunks_dir).map_err(|e| with_path("clearing", &chunks_dir, e))?;
    }
    std::fs::create_dir_all(&chunks_dir).map_err(|e| with_path("creating", &chunks_dir, e))?;

    // Initialize database
    let db_path = config.data_dir.join("spacetaxi.db");
    let db = db::Database::new(&db_path).await?;

    // Initialize storage
    let storage = storage::Storage::new(config.data_dir.join("files"));

    // Create app state
    let state = Arc::new(AppState {
        db,
        storage,
        chunked_uploads: RwLock::new(std::collections::HashMap::new()),
        config: config.clone(),
        access: match (
            std::env::var("SPACETAXI_ACCESS_TEAM")
                .ok()
                .filter(|v| !v.is_empty()),
            std::env::var("SPACETAXI_ACCESS_AUD")
                .ok()
                .filter(|v| !v.is_empty()),
        ) {
            (Some(team), Some(aud)) => Some(access::AccessVerifier::new(&team, &aud)),
            _ => None,
        },
    });

    // Start background cleanup task
    let cleanup_state = Arc::clone(&state);
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(tokio::time::Duration::from_secs(60)).await;
            if let Err(e) = cleanup_expired(&cleanup_state).await {
                tracing::error!("Cleanup error: {}", e);
            }
        }
    });

    if config.upload_token.is_none() && state.access.is_none() {
        tracing::warn!(
            "Neither SPACETAXI_UPLOAD_TOKEN nor SPACETAXI_ACCESS_TEAM/AUD is set: \
             the admin port accepts uploads from anyone who can reach it"
        );
    }

    // Public router: what recipients of a link can reach. No upload routes,
    // and no route at "/" on purpose.
    let public = Router::new()
        .route(
            "/{id}",
            get(routes::download_page).delete(routes::delete_file),
        )
        .route("/{id}/blob", get(routes::download_blob))
        .route("/{id}/meta", get(routes::download_meta))
        .route("/assets/decrypt.js", get(routes::serve_decrypt_js))
        .route("/assets/fonts/{name}", get(routes::serve_font))
        .with_state(Arc::clone(&state));

    // Admin router: uploads. Only reachable through the tunnel + Access.
    let admin = Router::new()
        .route("/", get(routes::upload_page))
        .route("/assets/upload.js", get(routes::serve_upload_js))
        .route("/assets/fonts/{name}", get(routes::serve_font))
        .route("/upload", post(routes::upload))
        .route("/upload/init", post(routes::chunked_init))
        .route(
            "/upload/{upload_id}/chunk/{chunk_num}",
            put(routes::chunked_upload_chunk),
        )
        .route(
            "/upload/{upload_id}",
            axum::routing::delete(routes::chunked_cancel),
        )
        .route("/upload/{upload_id}/status", get(routes::chunked_status))
        .route(
            "/upload/{upload_id}/complete",
            post(routes::chunked_complete),
        )
        .layer(middleware::from_fn_with_state(
            Arc::clone(&state),
            require_upload_token,
        ))
        // Chunks are 10MB; simple uploads are capped at 50MB by the CLI.
        // Allow a little headroom for nonces, tags and multipart framing.
        .layer(DefaultBodyLimit::max(64 * 1024 * 1024))
        .with_state(Arc::clone(&state));

    let public_addr: SocketAddr = format!("{}:{}", config.host, config.port).parse()?;
    let admin_addr: SocketAddr = format!("{}:{}", config.host, config.admin_port).parse()?;
    tracing::info!("Public (downloads) listening on {}", public_addr);
    tracing::info!("Admin (uploads) listening on {}", admin_addr);

    let public_listener = tokio::net::TcpListener::bind(public_addr).await?;
    let admin_listener = tokio::net::TcpListener::bind(admin_addr).await?;

    // Run both; if either stops, the process exits and Docker restarts it.
    tokio::try_join!(
        axum::serve(public_listener, public),
        axum::serve(admin_listener, admin),
    )?;

    Ok(())
}

async fn cleanup_expired(
    state: &Arc<AppState>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let expired = state.db.get_expired_files().await?;
    for id in expired {
        tracing::info!("Cleaning up expired file: {}", id);
        state.storage.delete(&id).await?;
        state.db.delete_file(&id).await?;
    }

    // Drop chunked uploads that were started but never finished
    let stale: Vec<chunked::ChunkedUpload> = {
        let mut uploads = state.chunked_uploads.write().await;
        let ids: Vec<String> = uploads
            .iter()
            .filter(|(_, u)| u.is_stale())
            .map(|(id, _)| id.clone())
            .collect();
        ids.iter().filter_map(|id| uploads.remove(id)).collect()
    };
    for upload in stale {
        tracing::info!("Removing abandoned chunked upload: {}", upload.upload_id);
        upload.cleanup().await?;
    }
    Ok(())
}

/// Middleware for the admin router. A request is let in if it carries
/// either a valid upload token (`Authorization: Bearer`, compared in
/// constant time; the CLI) or a valid Cloudflare Access JWT (the browser,
/// and the CLI when it uses a service token). If neither is configured,
/// everything is let in (a warning is logged at startup).
async fn require_upload_token(
    State(state): State<Arc<AppState>>,
    request: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    let token_cfg = state.config.upload_token.as_deref();
    if token_cfg.is_none() && state.access.is_none() {
        return Ok(next.run(request).await);
    }

    let headers = request.headers();
    if let Some(expected) = token_cfg {
        let supplied = headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "));
        if let Some(supplied) = supplied {
            if db::constant_time_eq(supplied.as_bytes(), expected.as_bytes()) {
                return Ok(next.run(request).await);
            }
        }
    }
    if let Some(verifier) = &state.access {
        let jwt = headers
            .get("cf-access-jwt-assertion")
            .and_then(|v| v.to_str().ok());
        if let Some(jwt) = jwt {
            if verifier.verify(jwt).await {
                return Ok(next.run(request).await);
            }
        }
    }
    Err(StatusCode::UNAUTHORIZED)
}
