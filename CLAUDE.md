# spacetaxi

Encrypted file sharing CLI and server. Files are encrypted client-side; the server never sees plaintext.

## Project Structure

```
spacetaxi/
├── cli/              # Rust CLI binary (`spacetaxi`)
│   └── src/
│       ├── main.rs      # Args, encryption, share-link output
│       ├── upload.rs    # Simple upload (<=50MB, one request)
│       └── chunked.rs   # Chunked upload (>50MB, 10MB chunks)
├── server/           # Rust server (Axum)
│   ├── src/
│   │   ├── main.rs      # Routers, config from env, expiry sweeper, admin auth
│   │   ├── access.rs    # Cloudflare Access JWT verification
│   │   ├── routes.rs    # All handlers; download page HTML is inline here
│   │   ├── chunked.rs   # In-memory chunked-upload sessions
│   │   ├── storage.rs   # Blob + chunk files on disk
│   │   └── db.rs        # SQLite (sqlx), schema created at startup
│   ├── assets/       # page.html shell + fonts/ (Young Serif, Courier Prime), embedded
│   └── build.rs      # Builds web/dist/decrypt.js if it is missing
├── web/              # Browser scripts (bundled into the server)
│   ├── src/common.ts    # Crypto helpers shared by both pages (match shared/crypto.rs)
│   ├── src/decrypt.ts   # Download page (public port)
│   ├── src/upload.ts    # Upload page at drop.spacetaxi.cc (admin port)
│   └── build.mjs     # esbuild script
├── shared/           # Crypto + wire types shared by CLI and server
│   └── src/{lib,crypto,types}.rs
├── 000-default.html  # Catch-all page for the reverse proxy's default vhost
├── SPEC.md
├── VOCAB.md          # Project terminology
└── Cargo.toml        # Workspace
```

Notes:
- There are no Askama templates. The page shell is `server/assets/page.html`
  (family top bar, Gruvbox tokens, fonts), filled by `routes::render_page`
  with `{{TITLE}}`, `{{DATA}}`, `{{MAIN}}`. decrypt.js reads values from
  `<body data-*>`; no inline scripts, because the CSP forbids them.
- `build.rs` only builds decrypt.js when the file is missing. After editing
  `web/src`, run `npm run build` in `web/` yourself.
- `/` has no route on purpose; only `/{id}` download pages are browsable.
- Two routers in `main.rs`: public (downloads) and admin (uploads). Never
  add an upload or management route to the public router.
- A download is counted in `download_blob` via `db::claim_download`, not on
  page view (link previewers would burn one-time links).

## Build & Run

```bash
# Build Rust workspace
cargo build --release

# Build web assets
cd web && npm install && npm run build

# Run CLI
./target/release/spacetaxi myfile.txt

# Run server (dev)
cargo run -p spacetaxi-server

# Run tests
cargo test --workspace

# Docker (production)
docker compose up -d
```

## Key Dependencies

- **CLI**: clap, reqwest, chacha20poly1305, argon2, base64, indicatif
- **Server**: axum, tokio, sqlx (SQLite), tower-http (CORS). No rate limiting yet.
- **Shared**: serde, thiserror, chacha20poly1305, argon2
- **Web**: esbuild, typescript, @noble/ciphers, hash-wasm (Argon2id)

## Code Style

- Use `thiserror` for error types, not strings
- Async everywhere in server code
- CLI uses tokio runtime for async uploads
- Run `cargo fmt` and `cargo clippy` before commits

## Crypto Notes

- NEVER log or store decryption keys on server
- URL fragment (#...) is never sent to server - this is intentional
- Use constant-time comparison for any auth tokens
- XChaCha20-Poly1305 chosen for: 192-bit nonce (safe random), AEAD, fast
- Password derivation uses Argon2id with m=64MB, t=3, p=4

## Testing

- Unit tests for crypto round-trips
- Integration tests with test server
- `cargo test -p spacetaxi-shared`
- `cargo test -p spacetaxi`
- `cargo test -p spacetaxi-server`

## Environment Variables

- `SPACETAXI_DATA_DIR`: Data directory for files and database (default: ./data)
- `SPACETAXI_HOST`: Server bind address (default: 127.0.0.1)
- `SPACETAXI_PORT`: Public port, download pages only (default: 3000)
- `SPACETAXI_ADMIN_PORT`: Admin port, uploads; tunnel + Access only (default: 3001)
- `SPACETAXI_UPLOAD_TOKEN`: Bearer token accepted on the admin port
- `SPACETAXI_ACCESS_TEAM` / `SPACETAXI_ACCESS_AUD`: verify Cloudflare Access JWTs (`server/src/access.rs`); the browser upload page depends on this
- `SPACETAXI_PUBLIC_URL`: Base URL for share links (https://spacetaxi.cc)
- CLI: `SPACETAXI_SERVER`, `SPACETAXI_TOKEN`, `CF_ACCESS_CLIENT_ID/SECRET`

`config.example.toml` is NOT read by the server yet; only the env vars above
are. Max file size (5GB) is hard-coded in `server/src/main.rs`.
