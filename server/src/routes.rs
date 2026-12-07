use crate::{chunked::ChunkedUpload, db::FileRecord, AppState};
use axum::{
    body::Body,
    extract::{Multipart, Path, State},
    http::{header, HeaderMap, StatusCode},
    response::{Html, IntoResponse, Response},
    Json,
};
use spacetaxi_shared::{
    ChunkUploadResponse, ChunkedUploadInitRequest, ChunkedUploadInitResponse, ChunkedUploadStatus,
    FileMeta, UploadResponse, CHUNK_SIZE, NONCE_SIZE, TAG_SIZE,
};
use std::sync::Arc;

// Include the decrypt.js at compile time
const DECRYPT_JS: &str = include_str!("../../web/dist/decrypt.js");

// The upload page's script (admin port only)
const UPLOAD_JS: &str = include_str!("../../web/dist/upload.js");

// The page shell, filled in by render_page
const PAGE_HTML: &str = include_str!("../assets/page.html");

// Fonts (SIL Open Font License, from Fontsource), embedded at compile time
const COURIER_PRIME_WOFF2: &[u8] =
    include_bytes!("../assets/fonts/courier-prime-latin-400-normal.woff2");
const YOUNG_SERIF_WOFF2: &[u8] =
    include_bytes!("../../server/assets/fonts/young-serif-latin-400-normal.woff2");

fn generate_id() -> String {
    use rand::Rng;
    let chars: Vec<char> = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789"
        .chars()
        .collect();
    let mut rng = rand::thread_rng();
    (0..8)
        .map(|_| chars[rng.gen_range(0..chars.len())])
        .collect()
}

fn generate_token() -> String {
    uuid::Uuid::new_v4().to_string()
}

fn parse_headers(headers: &HeaderMap) -> (bool, Option<u32>, Option<i64>, bool, String) {
    let one_time = headers
        .get("X-One-Time")
        .and_then(|v| v.to_str().ok())
        .map(|v| v == "true")
        .unwrap_or(false);

    let max_downloads = headers
        .get("X-Max-Downloads")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok());

    let expires_at = headers
        .get("X-Expires")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok());

    let has_password = headers
        .get("X-Has-Password")
        .and_then(|v| v.to_str().ok())
        .map(|v| v == "true")
        .unwrap_or(false);

    let filename = headers
        .get("X-Filename")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| {
            base64::Engine::decode(&base64::engine::general_purpose::STANDARD, v)
                .ok()
                .and_then(|bytes| String::from_utf8(bytes).ok())
        })
        .unwrap_or_else(|| "file".to_string());

    (one_time, max_downloads, expires_at, has_password, filename)
}

/// POST /upload - Simple file upload
pub async fn upload(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> Result<Json<UploadResponse>, (StatusCode, String)> {
    let (one_time, max_downloads, expires_at, has_password, filename) = parse_headers(&headers);

    // Get the file from multipart
    let field = multipart
        .next_field()
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?
        .ok_or((StatusCode::BAD_REQUEST, "No file provided".to_string()))?;

    let data = field
        .bytes()
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;

    // Check file size
    if data.len() as u64 > state.config.max_file_size {
        return Err((StatusCode::PAYLOAD_TOO_LARGE, "File too large".to_string()));
    }

    let id = generate_id();
    let delete_token = generate_token();

    // Save file
    state
        .storage
        .save(&id, &data)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    // Save metadata
    let record = FileRecord {
        id: id.clone(),
        filename,
        file_size: data.len() as i64,
        created_at: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64,
        expires_at,
        download_count: 0,
        max_downloads: max_downloads.map(|m| m as i32),
        one_time,
        has_password,
        delete_token: delete_token.clone(),
        is_chunked: false,
        chunk_count: None,
    };

    state
        .db
        .insert_file(&record)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    tracing::info!("Uploaded file: {} ({} bytes)", id, data.len());

    Ok(Json(UploadResponse {
        id,
        delete_token,
        public_url: state.config.public_url.clone(),
    }))
}

/// POST /upload/init - Initialize chunked upload
pub async fn chunked_init(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<ChunkedUploadInitRequest>,
) -> Result<Json<ChunkedUploadInitResponse>, (StatusCode, String)> {
    let (one_time, max_downloads, expires_at, has_password, _) = parse_headers(&headers);

    // Check file size
    if req.size > state.config.max_file_size {
        return Err((StatusCode::PAYLOAD_TOO_LARGE, "File too large".to_string()));
    }
    if req.size == 0 {
        return Err((StatusCode::BAD_REQUEST, "Empty file".to_string()));
    }
    // The browser decrypter assumes this exact chunk size, and a chunk size
    // of 0 would divide by zero when counting chunks.
    if req.chunk_size != CHUNK_SIZE as u64 {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("chunk_size must be {}", CHUNK_SIZE),
        ));
    }

    let upload_id = generate_token();
    let chunks_dir = state.config.data_dir.join("chunks");

    let upload = ChunkedUpload::new(
        upload_id.clone(),
        req.filename,
        req.size,
        req.chunk_size,
        chunks_dir,
        one_time,
        max_downloads,
        expires_at,
        has_password,
    );

    // Create chunk directory
    upload
        .storage
        .create_upload_dir(&upload_id)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    state
        .chunked_uploads
        .write()
        .await
        .insert(upload_id.clone(), upload);

    tracing::info!("Initialized chunked upload: {}", upload_id);

    Ok(Json(ChunkedUploadInitResponse { upload_id }))
}

/// PUT /upload/{upload_id}/chunk/{chunk_num}
pub async fn chunked_upload_chunk(
    State(state): State<Arc<AppState>>,
    Path((upload_id, chunk_num)): Path<(String, u64)>,
    body: axum::body::Bytes,
) -> Result<Json<ChunkUploadResponse>, (StatusCode, String)> {
    let mut uploads = state.chunked_uploads.write().await;
    let upload = uploads
        .get_mut(&upload_id)
        .ok_or((StatusCode::NOT_FOUND, "Upload not found".to_string()))?;

    if chunk_num >= upload.total_chunks {
        return Err((StatusCode::BAD_REQUEST, "Invalid chunk number".to_string()));
    }
    // An encrypted chunk is nonce + up to CHUNK_SIZE of ciphertext + tag
    if body.len() > NONCE_SIZE + CHUNK_SIZE + TAG_SIZE {
        return Err((StatusCode::PAYLOAD_TOO_LARGE, "Chunk too large".to_string()));
    }

    upload
        .save_chunk(chunk_num, &body)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    tracing::debug!("Received chunk {} for upload {}", chunk_num, upload_id);

    Ok(Json(ChunkUploadResponse {
        received: body.len() as u64,
    }))
}

/// GET /upload/{upload_id}/status
pub async fn chunked_status(
    State(state): State<Arc<AppState>>,
    Path(upload_id): Path<String>,
) -> Result<Json<ChunkedUploadStatus>, (StatusCode, String)> {
    let uploads = state.chunked_uploads.read().await;
    let upload = uploads
        .get(&upload_id)
        .ok_or((StatusCode::NOT_FOUND, "Upload not found".to_string()))?;

    Ok(Json(ChunkedUploadStatus {
        chunks_received: upload.get_received_chunks(),
        total_chunks: upload.total_chunks,
    }))
}

/// DELETE /upload/{upload_id} - cancel an in-progress chunked upload
/// and delete the chunks received so far
pub async fn chunked_cancel(
    State(state): State<Arc<AppState>>,
    Path(upload_id): Path<String>,
) -> StatusCode {
    let removed = state.chunked_uploads.write().await.remove(&upload_id);
    match removed {
        Some(upload) => {
            let _ = upload.cleanup().await;
            tracing::info!("Cancelled chunked upload: {}", upload_id);
            StatusCode::NO_CONTENT
        }
        None => StatusCode::NOT_FOUND,
    }
}

/// POST /upload/{upload_id}/complete
pub async fn chunked_complete(
    State(state): State<Arc<AppState>>,
    Path(upload_id): Path<String>,
) -> Result<Json<UploadResponse>, (StatusCode, String)> {
    let mut uploads = state.chunked_uploads.write().await;
    let upload = uploads
        .remove(&upload_id)
        .ok_or((StatusCode::NOT_FOUND, "Upload not found".to_string()))?;

    if !upload.is_complete() {
        uploads.insert(upload_id.clone(), upload);
        return Err((StatusCode::BAD_REQUEST, "Upload incomplete".to_string()));
    }

    let id = generate_id();
    let delete_token = generate_token();

    // Assemble chunks into final file
    let file_size = upload
        .storage
        .assemble_chunks(&upload_id, upload.total_chunks, &state.storage, &id)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    // Cleanup chunks
    let _ = upload.cleanup().await;

    // Save metadata
    let record = FileRecord {
        id: id.clone(),
        filename: upload.filename,
        file_size: file_size as i64,
        created_at: upload.created_at,
        expires_at: upload.expires_at,
        download_count: 0,
        max_downloads: upload.max_downloads.map(|m| m as i32),
        one_time: upload.one_time,
        has_password: upload.has_password,
        delete_token: delete_token.clone(),
        is_chunked: true,
        chunk_count: Some(upload.total_chunks as i32),
    };

    state
        .db
        .insert_file(&record)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    tracing::info!(
        "Completed chunked upload: {} -> {} ({} bytes)",
        upload_id,
        id,
        file_size
    );

    Ok(Json(UploadResponse {
        id,
        delete_token,
        public_url: state.config.public_url.clone(),
    }))
}

/// GET /{id} - Download page
///
/// Renders the page; decrypt.js does the rest in the browser. Expired and
/// unknown links get a styled page (with the right status code) instead of
/// plain text, since the person opening them is usually not technical.
pub async fn download_page(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    let record = match state.db.check_file_valid(&id).await {
        Ok(r) => r,
        Err(crate::db::DbError::NotFound) => {
            return render_page(
                StatusCode::NOT_FOUND,
                "Not found",
                "",
                "    <h1>Nothing here</h1>\n    <p class=\"lead\">This link doesn't point to a file. Check that it was copied in full.</p>",
            )
        }
        Err(crate::db::DbError::Expired) => {
            return render_page(
                StatusCode::GONE,
                "Link expired",
                "",
                "    <h1>This link has expired</h1>\n    <p class=\"lead\">It reached its download limit or its time ran out. Ask the sender for a new one.</p>",
            )
        }
        Err(e) => {
            tracing::error!("download page for {}: {}", id, e);
            return render_page(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Error",
                "",
                "    <h1>Something went wrong</h1>\n    <p class=\"lead\">Try again in a minute.</p>",
            );
        }
    };

    // Note: viewing the page does NOT count as a download. Link previewers
    // (Gmail, iMessage, Slack) fetch this page, and counting here would burn
    // one-time links before the recipient opens them. The count happens
    // when the encrypted blob is fetched (download_blob).

    let filename = html_escape(&record.filename);
    // Values for decrypt.js, read from <body data-*>. Data attributes instead
    // of an inline <script>, so the CSP can forbid inline scripts.
    let data = format!(
        r#" data-file-id="{}" data-filename="{}" data-file-size="{}" data-has-password="{}""#,
        html_escape(&id),
        filename,
        record.file_size,
        record.has_password,
    );
    let main = format!(
        r#"    <h1>{filename}</h1>
    <p class="meta">{size}</p>
    <form class="password-form" id="passwordForm">
      <label for="password">This file is password protected.</label>
      <input type="password" id="password" placeholder="Password" autocomplete="off" required>
      <button type="submit">Unlock</button>
    </form>
    <div class="progress-container" id="progressContainer"><div class="progress" id="progress"></div></div>
    <p class="status" id="status" role="status" aria-live="polite">Preparing&hellip;</p>
    <p class="error" id="error" role="alert"></p>
    <button type="button" id="downloadBtn">Download</button>
    <p class="note">Decrypted in your browser. The server never sees the file.</p>
    <script src="/assets/decrypt.js"></script>"#,
        size = format_size(record.file_size as u64),
    );

    render_page(StatusCode::OK, &filename, &data, &main)
}

/// GET / on the admin port - the upload page (drop.spacetaxi.cc)
///
/// Only reachable through the admin router, so it sits behind the same
/// token / Cloudflare Access check as the upload API it calls.
pub async fn upload_page() -> Response {
    let main = r#"    <form id="sendForm" class="send">
      <label class="drop" id="drop">
        <input type="file" id="file" hidden>
        <span class="drop-name" id="dropText">Drop a file or tap to choose</span>
        <span class="meta" id="fileMeta"></span>
      </label>
      <div class="row">
        <span class="row-label" id="expLabel">Expires</span>
        <div class="seg" role="radiogroup" aria-labelledby="expLabel">
          <input type="radio" name="exp" id="exp1h" value="3600"><label for="exp1h">1h</label>
          <input type="radio" name="exp" id="exp24h" value="86400" checked><label for="exp24h">24h</label>
          <input type="radio" name="exp" id="exp7d" value="604800"><label for="exp7d">7d</label>
        </div>
      </div>
      <div class="row">
        <label class="row-label" for="onetime">One-time</label>
        <input type="checkbox" id="onetime" class="switch" role="switch">
      </div>
      <div class="row" id="maxRow">
        <label class="row-label" for="max">Max downloads</label>
        <input type="number" id="max" min="1" max="1000" inputmode="numeric" placeholder="no limit">
      </div>
      <div class="row">
        <label class="row-label" for="pw">Password</label>
        <input type="password" id="pw" placeholder="optional" autocomplete="new-password">
      </div>
      <button type="submit" id="send" disabled>Send</button>
    </form>
    <div class="progress-container" id="progressContainer"><div class="progress" id="progress"></div></div>
    <p class="status" id="status" role="status" aria-live="polite"></p>
    <p class="error" id="error" role="alert"></p>
    <div id="result" hidden>
      <h1>Ready to share</h1>
      <p class="meta" id="summary"></p>
      <div class="link" id="link"></div>
      <button type="button" id="copy">Copy link</button>
      <button type="button" id="again" class="secondary">Send another</button>
    </div>
    <script src="/assets/upload.js"></script>"#;
    render_page(StatusCode::OK, "Send a file", "", main)
}

/// Fill the page shell (assets/page.html). `title`, `data` and `main` must
/// already be HTML-safe.
fn render_page(status: StatusCode, title: &str, data: &str, main: &str) -> Response {
    let html = PAGE_HTML
        .replace("{{TITLE}}", title)
        .replace("{{DATA}}", data)
        .replace("{{MAIN}}", main);
    (
        status,
        [
            // Scripts only from this origin; 'wasm-unsafe-eval' lets hash-wasm
            // run Argon2 for passwords. No inline scripts, no framing.
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; style-src 'unsafe-inline'; \
                 font-src 'self'; connect-src 'self'; img-src 'self' data: blob:; \
                 base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
            ),
            (header::REFERRER_POLICY, "no-referrer"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        Html(html),
    )
        .into_response()
}

/// GET /{id}/blob - Download raw encrypted blob
///
/// This is where a download is counted. The claim is atomic, so a one-time
/// link can only ever be fetched once. The file is streamed from disk
/// rather than read into memory, so large files don't exhaust RAM.
pub async fn download_blob(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Response, (StatusCode, String)> {
    state.db.claim_download(&id).await.map_err(|e| match e {
        crate::db::DbError::NotFound => (StatusCode::NOT_FOUND, "File not found".to_string()),
        crate::db::DbError::Expired => (
            StatusCode::GONE,
            "File expired or download limit reached".to_string(),
        ),
        _ => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    })?;

    let path = state.storage.file_path(&id);
    let file = tokio::fs::File::open(&path)
        .await
        .map_err(|_| (StatusCode::NOT_FOUND, "File not found".to_string()))?;
    let len = file
        .metadata()
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .len();

    let stream = tokio_util::io::ReaderStream::new(file);

    Ok(Response::builder()
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(header::CONTENT_LENGTH, len)
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from_stream(stream))
        .unwrap())
}

/// GET /{id}/meta - Get file metadata
pub async fn download_meta(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<FileMeta>, (StatusCode, String)> {
    let record = state.db.get_file(&id).await.map_err(|e| match e {
        crate::db::DbError::NotFound => (StatusCode::NOT_FOUND, "File not found".to_string()),
        _ => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    })?;

    Ok(Json(FileMeta {
        filename: record.filename,
        size: record.file_size as u64,
        has_password: record.has_password,
        is_chunked: record.is_chunked,
        chunk_count: record.chunk_count.map(|c| c as u32),
    }))
}

/// DELETE /{id}
pub async fn delete_file(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode, (StatusCode, String)> {
    let token = headers
        .get("X-Delete-Token")
        .and_then(|v| v.to_str().ok())
        .ok_or((StatusCode::UNAUTHORIZED, "Missing delete token".to_string()))?;

    let valid = state
        .db
        .verify_delete_token(&id, token)
        .await
        .map_err(|e| match e {
            crate::db::DbError::NotFound => (StatusCode::NOT_FOUND, "File not found".to_string()),
            _ => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        })?;

    if !valid {
        return Err((StatusCode::FORBIDDEN, "Invalid delete token".to_string()));
    }

    state
        .storage
        .delete(&id)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    state
        .db
        .delete_file(&id)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    tracing::info!("Deleted file: {}", id);

    Ok(StatusCode::NO_CONTENT)
}

/// GET /assets/decrypt.js
pub async fn serve_decrypt_js() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "application/javascript")],
        DECRYPT_JS,
    )
}

/// GET /assets/upload.js (admin port)
pub async fn serve_upload_js() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "application/javascript")],
        UPLOAD_JS,
    )
}

/// GET /assets/fonts/{name} - the self-hosted fonts
pub async fn serve_font(Path(name): Path<String>) -> Response {
    let bytes: &'static [u8] = match name.as_str() {
        "young-serif-latin-400-normal.woff2" => YOUNG_SERIF_WOFF2,
        "courier-prime-latin-400-normal.woff2" => COURIER_PRIME_WOFF2,
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    (
        [
            (header::CONTENT_TYPE, "font/woff2"),
            (header::CACHE_CONTROL, "public, max-age=31536000, immutable"),
        ],
        bytes,
    )
        .into_response()
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#x27;")
}

fn format_size(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = KB * 1024;
    const GB: u64 = MB * 1024;

    if bytes >= GB {
        format!("{:.2} GB", bytes as f64 / GB as f64)
    } else if bytes >= MB {
        format!("{:.2} MB", bytes as f64 / MB as f64)
    } else if bytes >= KB {
        format!("{:.2} KB", bytes as f64 / KB as f64)
    } else {
        format!("{} bytes", bytes)
    }
}
