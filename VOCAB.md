# spacetaxi vocabulary

Terms used in this project, what they mean here, and where they live.

## Crypto

| Term | Meaning |
|---|---|
| **E2EE / client-side encryption** | The file is encrypted before it leaves the sender's machine. The server only stores ciphertext. |
| **XChaCha20-Poly1305** | The cipher. An **AEAD** (authenticated encryption): it both hides the data and detects tampering. "X" = 192-bit nonce, safe to pick at random. |
| **Nonce** | "Number used once." Must never repeat with the same key. Stored in front of each encrypted chunk. |
| **Auth tag** | 16 bytes Poly1305 appends; decryption fails if anything was altered. |
| **Argon2id** | Password hashing / key derivation function. Turns a password + salt into a key, deliberately slow and memory-hard. |
| **Salt** | Random bytes mixed into the password hash so identical passwords give different keys. Not secret. |
| **URL fragment** | The part after `#`. Browsers never send it to the server, so the key lives there. |
| **Constant-time comparison** | Comparing secrets without leaking, through timing, how many bytes matched. Used for delete tokens. |

## Server / transfer

| Term | Meaning |
|---|---|
| **Blob** | The stored encrypted file (`data/files/<id>.enc`), served at `/{id}/blob`. |
| **File ID** | The 8-character code in the link (`/{id}`). |
| **Delete token** | Secret returned on upload that lets the uploader delete the file. |
| **Simple upload** | One multipart POST; used for files up to 50MB. |
| **Chunked upload** | init -> PUT each 10MB chunk -> complete. Used above 50MB. |
| **Expiry sweeper** | Background task that deletes expired / used-up files every 60s. |
| **Reverse proxy** | nginx / Cloudflare in front of the server, terminating TLS. |
| **Cloudflare Tunnel** | `cloudflared` makes an outbound connection to Cloudflare, so no ports are opened at home. |
| **Cloudflare Access** | Cloudflare's login gate (SSO / email code) in front of a hostname. Issues a signed JWT (`Cf-Access-Jwt-Assertion`) the app can verify. |
| **Service token** | Cloudflare Access credential for non-browser clients (the CLI): a Client ID + Secret sent as headers. |

## Two-way reference (Phil's words -> proper term)

| You might say | Proper term |
|---|---|
| "the page the link sends you to" | download page (`routes::download_page`) |
| "access-locked tunnel site" | a hostname behind Cloudflare Access, reached through a Cloudflare Tunnel |
| "options and flags in the GUI" | upload options: one-time, max downloads, expiry, password |

## Added 2026-12-07

| Term | Meaning |
|---|---|
| **Public port / admin port** | The server listens twice: 3000 for download pages (internet-facing), 3001 for uploads (tunnel + Access only). |
| **Bearer token** | A secret sent as `Authorization: Bearer <token>`. Whoever "bears" it is let in. |
| **Claim (a download)** | One atomic SQL UPDATE that checks the limits and counts the download together, so two requests can't both win a race. |
| **Race condition** | A bug where the result depends on which of two simultaneous requests runs first. |
| **Link preview / unfurl** | When a mail or chat app fetches a URL to show a preview card. Counts as a visit unless the server is careful. |
| **Streaming (a response)** | Sending a file in pieces as it's read from disk, instead of loading it whole into memory first. |
| **Truncation attack** | Cutting the end off encrypted data. Each chunk still decrypts fine, so it needs a separate length check. |
| **CSP (Content-Security-Policy)** | A response header telling the browser what the page may load and run. Ours: scripts from this server only, no inline scripts, no framing. |
| **Page shell** | `server/assets/page.html`: the shared frame (top bar, fonts, colors) every page is rendered into. |
| **Name tab** | The dark tab hanging from the top-left of the bar with "spacetaxi" in it (family top-bar pattern). |
| **JWT (JSON Web Token)** | A signed, expiring token. Cloudflare Access issues one per login; the server checks the signature so it can't be forged. |
| **AUD tag (audience)** | The ID of one Access application. A JWT for a different app is rejected. |
| **JWKS / certs endpoint** | Where Cloudflare publishes the public keys that sign Access JWTs (`<team>.cloudflareaccess.com/cdn-cgi/access/certs`). |
| **Upload page** | The `drop.spacetaxi.cc` web page (`web/src/upload.ts`); the browser twin of the CLI. |
| **Segmented control** | The joined 1h / 24h / 7d buttons: one choice from a few. |
