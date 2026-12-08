# spacetaxi

## Project

End-to-end encrypted file sharing, self-hosted. Files are encrypted on the
sender's device before upload; the server never sees plaintext data or
decryption keys. Send from the command line or from a private web page;
recipients open a link and decrypt in their browser.

| Upload page (private) | Download page (what recipients see) |
|---|---|
| <img src="docs/images/upload-phone.webp" width="280" alt="spacetaxi upload page on a phone: a drop zone, expiry 1h/24h/7d, one-time switch, max downloads, password, and a Send button"> | <img src="docs/images/download-phone.webp" width="280" alt="spacetaxi download page on a phone asking for the password of IMG_3725.jpeg, with an Unlock button"> |

<img src="docs/images/download-desktop.webp" alt="spacetaxi download page on a computer: the file name, its size and a large green Download button">

## Features

- **Zero-knowledge encryption**: Files encrypted locally with XChaCha20-Poly1305 before upload
- **No server-side keys**: Decryption key lives only in the URL fragment, never sent to server
- **Password protection**: Optional Argon2id-derived encryption for additional security
- **Expiring links**: Configurable expiration time and download limits
- **One-time downloads**: Option to delete file after first download
- **Large file support**: Chunked uploads for files over 50MB (up to 5GB)
- **Browser decryption**: Recipients decrypt files directly in browser, no CLI needed
- **Web upload page**: A private page (behind Cloudflare Access) to send a file from any device, with the same options as the CLI and a Cancel button
- **Private uploads**: Uploads live on a separate admin port, accepted only with an upload token or a verified Cloudflare Access login
- **Link-preview safe**: A download counts only when the file is fetched, so mail and chat previews don't use up one-time links
- **Tamper checks**: The browser detects reordered or truncated files

## Installation

### From source

Requires Rust 1.70+ and Node.js 18+.

```bash
# Clone repository
git clone https://github.com/philcifone/spacetaxi.git
cd spacetaxi

# Build CLI and server
cargo build --release

# Build web assets
cd web && npm install && npm run build && cd ..

# Install CLI
sudo cp target/release/spacetaxi /usr/local/bin/

# Install server
sudo cp target/release/spacetaxi-server /usr/local/bin/
```

### Pre-built binaries

Check the releases page for pre-built binaries for your platform.

## CLI Usage

```bash
# Basic upload
spacetaxi myfile.txt

# Password-protected upload (prompts, keeps the password out of shell history)
spacetaxi myfile.txt -p

# One-time download (deleted after first access)
spacetaxi -1 myfile.txt

# Set expiration and download limit
spacetaxi -e 7d -m 10 myfile.txt

# Use custom server
spacetaxi -s https://myserver.example.com myfile.txt
```

### Options

| Flag | Short | Description | Default |
|------|-------|-------------|---------|
| `--one-time` | `-1` | Delete after first download | false |
| `--password [pass]` | `-p` | Require password; with no value, prompts | none |
| `--max-downloads <n>` | `-m` | Max download count before deletion | unlimited |
| `--expires <duration>` | `-e` | Expiration time (e.g., "1h", "7d") | 24h |
| `--server <url>` | `-s` | Upload server (env `SPACETAXI_SERVER`) | drop.spacetaxi.cc |

### Output

After upload, the CLI outputs a URL like:

```
https://spacetaxi.cc/abc123#<base64-key>
```

The portion after `#` is the decryption key. It is never sent to the server.

### Authentication

Uploads are private. The CLI reads its credentials from the environment:

| Variable | Purpose |
|----------|---------|
| `SPACETAXI_TOKEN` | The server's `SPACETAXI_UPLOAD_TOKEN` |
| `CF_ACCESS_CLIENT_ID` / `CF_ACCESS_CLIENT_SECRET` | Cloudflare Access service token, if the upload host is behind Access |

Put them in a file only you can read (`chmod 600`) and source it from your
shell profile.

## Server Deployment

### Native / LXC container

This is the simplest deployment method, suitable for bare metal, VMs, or LXC containers.

1. Build the server:

```bash
cargo build --release -p spacetaxi-server
```

2. Build web assets:

```bash
cd web && npm install && npm run build && cd ..
```

3. Create the data directory and the settings file. All settings live in
   one file, `/etc/spacetaxi.env`, one `NAME=value` per line (no `export`,
   no quotes needed). It is `chmod 600` because it holds the upload token.

```bash
mkdir -p /var/lib/spacetaxi   # or use an existing data dir
# The service's User= must own it: chown -R user:user /var/lib/spacetaxi
install -m 600 /dev/null /etc/spacetaxi.env
cat >> /etc/spacetaxi.env <<EOF
SPACETAXI_UPLOAD_TOKEN=$(openssl rand -base64 32)
SPACETAXI_DATA_DIR=/var/lib/spacetaxi
SPACETAXI_PUBLIC_URL=https://spacetaxi.cc
SPACETAXI_ACCESS_TEAM=<your-team>
SPACETAXI_ACCESS_AUD=<application-aud-tag>
# 0.0.0.0 if cloudflared runs outside this container (e.g. on the host);
# 127.0.0.1 if it runs inside it.
SPACETAXI_HOST=0.0.0.0
EOF
```

   Ports default to 3000 (downloads) and 3001 (uploads); add
   `SPACETAXI_PORT` / `SPACETAXI_ADMIN_PORT` lines only to change them.

4. Create a systemd service. The unit itself holds no settings; it just
   loads the file:

```ini
# /etc/systemd/system/spacetaxi.service
[Unit]
Description=spacetaxi encrypted file sharing
After=network.target

[Service]
Type=simple
ExecStart=/usr/local/bin/spacetaxi-server
EnvironmentFile=/etc/spacetaxi.env
Restart=on-failure

[Install]
WantedBy=multi-user.target
```

```bash
sudo cp target/release/spacetaxi-server /usr/local/bin/
sudo systemctl daemon-reload && sudo systemctl enable --now spacetaxi
```

### Updating an existing install

Phil's server: an LXC container, systemd unit `spacetaxi`, code checked
out at `/opt/spacetaxi` (a git clone of this repo), settings in
`/etc/spacetaxi.env`, data in `/opt/spacetaxi/data`.

```bash
cd /opt/spacetaxi
git pull
cd web && npm install && npm run build && cd ..
cargo build --release -p spacetaxi-server
sudo systemctl restart spacetaxi
sudo journalctl -u spacetaxi -n 10 --no-pager
```

It worked if the log shows both "Public (downloads) listening on ...:3000"
and "Admin (uploads) listening on ...:3001".

Pitfalls met on 2026-12-07:
- **Still the old server** (log says "Starting spacetaxi server on"): the
  build didn't pick up new code. Check `git log -1` in `/opt/spacetaxi`.
- **`SPACETAXI_DATA_DIR` must point at the existing data**, or old links
  look gone and the server starts a fresh, empty database.
- **Permission denied at startup**: the service's `User=` must own the data
  directory: `sudo chown -R <user>:<user> /opt/spacetaxi/data`, then
  `sudo systemctl reset-failed spacetaxi && sudo systemctl restart spacetaxi`.
- **Upload page refused** with Access working: `SPACETAXI_ACCESS_TEAM` /
  `_AUD` missing or wrong. The log names the reason ("rejected Access token: ...").

### Docker

A Dockerfile and docker-compose.yml are provided if you prefer containerized deployment:

```bash
# Build web assets first
cd web && npm install && npm run build && cd ..

# Start server
docker compose up -d
```

Docker Compose needs the upload token in a `.env` file next to
`docker-compose.yml` (gitignored; compose refuses to start without it):

```bash
echo "SPACETAXI_UPLOAD_TOKEN=$(openssl rand -base64 32)" > .env && chmod 600 .env
```

The server will be available at `http://localhost:3000`. Data is persisted in a Docker volume.

### Configuration

The server is configured only with environment variables. (There is a
`config.example.toml`, but the server does not read it; ignore it.) Where
you set them depends on how you run it:

- **systemd:** everything in `/etc/spacetaxi.env`, loaded by the unit's
  `EnvironmentFile=` line. After editing it, `sudo systemctl restart spacetaxi`.
- **Docker:** `docker-compose.yml`, with the token in `.env`.
- **Dev:** export them in your shell.

| Variable | Description | Default |
|----------|-------------|---------|
| `SPACETAXI_DATA_DIR` | Data directory | ./data |
| `SPACETAXI_HOST` | Bind address | 127.0.0.1 |
| `SPACETAXI_PORT` | Public port: download pages only | 3000 |
| `SPACETAXI_ADMIN_PORT` | Admin port: uploads. Never expose publicly | 3001 |
| `SPACETAXI_UPLOAD_TOKEN` | Bearer token accepted on the admin port (CLI) | unset |
| `SPACETAXI_ACCESS_TEAM` | Zero Trust team name (`<team>.cloudflareaccess.com`) | unset |
| `SPACETAXI_ACCESS_AUD` | The Access application's Audience (AUD) tag | unset |
| `SPACETAXI_PUBLIC_URL` | Base URL used in share links | upload server URL |
| `RUST_LOG` | Log level | info |

Generate a token with `openssl rand -base64 32`.

The admin port lets a request in if it has a valid upload token **or** a
valid Cloudflare Access login (the signed `Cf-Access-Jwt-Assertion` header,
checked against your team's public keys). The browser upload page relies on
the Access login; the CLI can use either. With neither configured, the
admin port is open and the server logs a warning.

### Upload page

`https://drop.spacetaxi.cc/` (the admin port's `/`) is a web page for
sending files: pick or drop a file, choose expiry (1h / 24h / 7d),
one-time, max downloads and an optional password, then copy the link.
Send turns into Cancel while uploading; cancelling deletes the chunks
already sent.
Files are encrypted in the browser, in the same format as the CLI.

### Two ports, two hostnames

| Hostname | Port | Who reaches it |
|----------|------|----------------|
| `spacetaxi.cc` | 3000 | Anyone with a link. Serves only `/{id}` pages and blobs; `/` is a 404. |
| `drop.spacetaxi.cc` | 3001 | Only you: Cloudflare Tunnel with Access in front. |

### Deploying with Cloudflare Tunnel + Access

The same steps as glitchRx's `docs/hosting.md` section 4, with two public
hostnames on one tunnel:

1. Set `SPACETAXI_UPLOAD_TOKEN` and `SPACETAXI_PUBLIC_URL=https://spacetaxi.cc`
   for the server, and restart it.
2. In Zero Trust -> Networks -> Tunnels, on the existing tunnel add two
   public hostnames: `spacetaxi.cc` -> `http://<host>:3000` and
   `drop.spacetaxi.cc` -> `http://<host>:3001`.
3. **Before step 2 goes live**, in Zero Trust -> Access -> Applications add a
   self-hosted app for `drop.spacetaxi.cc` with an Allow policy for your
   email. Do NOT put Access on `spacetaxi.cc`; recipients must reach it.
   Copy the application's **Audience (AUD) tag** into `SPACETAXI_ACCESS_AUD`
   and your team name into `SPACETAXI_ACCESS_TEAM`, then restart the server.
   The dashboard hides the AUD tag well. Easier: log in at
   `drop.spacetaxi.cc`, copy the `CF_Authorization` cookie from the
   browser's dev tools, and decode it:
   `echo '<cookie>' | cut -d. -f2 | tr '_-' '/+' | base64 -d; echo`.
   `"aud"` is the AUD tag; `"iss"` is `https://<team>.cloudflareaccess.com`.
4. For the CLI: Access -> Service credentials -> create a service token,
   then add a second policy on the same app with action **Service Auth**
   including that token. Put its ID and secret in `CF_ACCESS_CLIENT_ID` /
   `CF_ACCESS_CLIENT_SECRET`.
5. Check: `curl -I https://drop.spacetaxi.cc/upload` from a phone off your
   network should redirect to the Cloudflare login; `spacetaxi test.txt`
   should print a `https://spacetaxi.cc/...` link that opens.

Note: Cloudflare's free plan caps a request body at 100MB. Chunks are
10MB and simple uploads at most 50MB, so this is fine.

### Reverse proxy

For production, run behind a reverse proxy with TLS. Example nginx configuration:

```nginx
server {
    listen 443 ssl http2;
    server_name spacetaxi.example.com;

    ssl_certificate /path/to/cert.pem;
    ssl_certificate_key /path/to/key.pem;


    location / {
        proxy_pass http://127.0.0.1:3000;  # public port only
        proxy_set_header Host $host;
        proxy_set_header X-Real-IP $remote_addr;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;

        # For chunked uploads
        proxy_request_buffering off;
        proxy_http_version 1.1;
    }
}
```

## Security

- **URL fragment security**: The decryption key in the URL fragment (`#...`) is never sent to the server per the HTTP specification. This is the core security property.
- **Encryption**: XChaCha20-Poly1305 with 192-bit nonces (safe for random generation) and authenticated encryption.
- **Password derivation**: Argon2id with m=64MB, t=3, p=4 for password-protected files.
- **Delete tokens**: Each upload receives a token for owner-controlled deletion.
- **Private uploads**: uploads exist only on the admin port, behind a token (and ideally Cloudflare Access).
- **Download limits**: a download is counted, atomically, when the encrypted blob is fetched, not when the page is viewed, so link previews don't burn one-time links.
- **Integrity**: the browser checks each chunk's nonce against its position and the total size against the size in the link, so a server can't reorder or truncate a file unnoticed.
- **No logging of keys**: The server never has access to encryption keys and cannot decrypt files.

## Development

```bash
# Run server in dev mode
cargo run -p spacetaxi-server

# Run tests
cargo test --workspace

# Format and lint
cargo fmt
cargo clippy
```

## License

GPL-3.0
