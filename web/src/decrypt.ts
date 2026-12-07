// Browser-side decryption for spacetaxi
// Uses @noble/ciphers for XChaCha20-Poly1305 and hash-wasm for Argon2id

import { xchacha20poly1305 } from '@noble/ciphers/chacha';
import { argon2id } from 'hash-wasm';

// Page values, rendered by the server as data-* attributes on <body>
// (no inline script, so the page's CSP can forbid inline scripts).
const page = document.body.dataset;
const FILE_ID = page.fileId ?? '';
const FILENAME = page.filename ?? 'download';
const HAS_PASSWORD = page.hasPassword === 'true';

const NONCE_SIZE = 24;
const TAG_SIZE = 16;
const CHUNK_SIZE = 10 * 1024 * 1024; // 10MB - must match server

interface UrlFragment {
  key?: string;
  salt?: string;
  nonce?: string; // Base nonce for chunked files
  size?: number;  // Plaintext size, set by the sender (newer CLIs)
}

interface FileMeta {
  filename: string;
  size: number;
  has_password: boolean;
  is_chunked: boolean;
  chunk_count?: number;
}

function base64UrlDecode(str: string): Uint8Array {
  // Handle URL-safe base64
  const base64 = str.replace(/-/g, '+').replace(/_/g, '/');
  const padding = '='.repeat((4 - (base64.length % 4)) % 4);
  const binary = atob(base64 + padding);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) {
    bytes[i] = binary.charCodeAt(i);
  }
  return bytes;
}

function parseFragment(): UrlFragment | null {
  const hash = window.location.hash.slice(1);

  if (!hash) {
    return null;
  }

  try {
    // Fragment is base64url-encoded JSON (no padding from CLI)
    const base64 = hash.replace(/-/g, '+').replace(/_/g, '/');
    const padding = '='.repeat((4 - (base64.length % 4)) % 4);
    const decoded = atob(base64 + padding);
    const parsed = JSON.parse(decoded);
    return parsed;
  } catch (err) {
    return null;
  }
}

function updateStatus(message: string) {
  const status = document.getElementById('status');
  if (status) status.textContent = message;
}

function showError(message: string) {
  const error = document.getElementById('error');
  if (error) {
    error.textContent = message;
    error.style.display = 'block';
  }
  updateStatus('');
}

function hideError() {
  const error = document.getElementById('error');
  if (error) error.style.display = 'none';
}

function showProgress(percent: number) {
  const container = document.getElementById('progressContainer');
  const bar = document.getElementById('progress');
  if (container) container.style.display = 'block';
  if (bar) bar.style.width = `${percent}%`;
}

function showPasswordForm() {
  const form = document.getElementById('passwordForm') as HTMLFormElement | null;
  if (!form) return;
  form.style.display = 'block';
  // A real <form>, so Enter submits; we handle it here instead of navigating
  form.addEventListener('submit', (e) => {
    e.preventDefault();
    submitPassword();
  });
  (document.getElementById('password') as HTMLInputElement | null)?.focus();
  updateStatus('');
}

function hidePasswordForm() {
  const form = document.getElementById('passwordForm');
  if (form) form.style.display = 'none';
}

function showDownloadButton(onClick: () => void) {
  const btn = document.getElementById('downloadBtn');
  if (!btn) return;
  btn.onclick = onClick;
  btn.style.display = 'block';
}

async function deriveKeyFromPassword(password: string, salt: Uint8Array): Promise<Uint8Array> {
  const hash = await argon2id({
    password: password,
    salt: salt,
    iterations: 3,
    memorySize: 65536, // 64MB
    parallelism: 4,
    hashLength: 32,
    outputType: 'binary',
  });
  return hash;
}

// Generate chunk-specific nonce by XORing chunk index into base nonce
function deriveChunkNonce(baseNonce: Uint8Array, chunkIndex: number): Uint8Array {
  const nonce = new Uint8Array(baseNonce);
  // XOR the chunk index into the last 8 bytes (little-endian)
  const indexBytes = new Uint8Array(8);
  let idx = chunkIndex;
  for (let i = 0; i < 8; i++) {
    indexBytes[i] = idx & 0xff;
    idx = Math.floor(idx / 256);
  }
  for (let i = 0; i < 8; i++) {
    nonce[NONCE_SIZE - 8 + i] ^= indexBytes[i];
  }
  return nonce;
}

function decryptSimple(key: Uint8Array, encrypted: Uint8Array): Uint8Array {

  if (encrypted.length < NONCE_SIZE + TAG_SIZE) {
    throw new Error(`Invalid encrypted data: only ${encrypted.length} bytes (need at least ${NONCE_SIZE + TAG_SIZE})`);
  }

  const nonce = encrypted.subarray(0, NONCE_SIZE);
  const ciphertext = encrypted.subarray(NONCE_SIZE);


  try {
    const cipher = xchacha20poly1305(key, nonce);
    return cipher.decrypt(ciphertext);
  } catch (err) {
    throw new Error('Decryption failed: wrong key or password, or the file is damaged');
  }
}

function decryptChunked(key: Uint8Array, encrypted: Uint8Array, baseNonce: Uint8Array): Uint8Array {
  // Each encrypted chunk is: [24-byte nonce][ciphertext + 16-byte tag]
  // Full chunks (except last) have encrypted size = NONCE_SIZE + CHUNK_SIZE + TAG_SIZE
  const ENCRYPTED_FULL_CHUNK_SIZE = NONCE_SIZE + CHUNK_SIZE + TAG_SIZE;

  const chunks: Uint8Array[] = [];
  let offset = 0;
  let chunkIndex = 0;

  while (offset < encrypted.length) {
    // Determine this chunk's total encrypted size
    const remainingData = encrypted.length - offset;
    const isFullChunk = remainingData >= ENCRYPTED_FULL_CHUNK_SIZE;
    const encryptedChunkSize = isFullChunk ? ENCRYPTED_FULL_CHUNK_SIZE : remainingData;

    if (encryptedChunkSize < NONCE_SIZE + TAG_SIZE) {
      throw new Error(`Invalid chunk ${chunkIndex}: too small (${encryptedChunkSize} bytes)`);
    }

    // Extract nonce and ciphertext for this chunk (subarray = no copy)
    const chunkNonce = encrypted.subarray(offset, offset + NONCE_SIZE);
    const ciphertext = encrypted.subarray(offset + NONCE_SIZE, offset + encryptedChunkSize);

    // The nonce must be the one the sender derived for this position.
    // The base nonce comes from the URL fragment (trusted), so this catches
    // a server that reordered or swapped chunks.
    const expected = deriveChunkNonce(baseNonce, chunkIndex);
    if (!chunkNonce.every((b, i) => b === expected[i])) {
      throw new Error(`Chunk ${chunkIndex} is out of place; the file was altered`);
    }

    // Decrypt this chunk
    const cipher = xchacha20poly1305(key, chunkNonce);
    const plaintext = cipher.decrypt(ciphertext);
    chunks.push(plaintext);

    offset += encryptedChunkSize;
    chunkIndex++;
  }

  // Combine all decrypted chunks
  const totalSize = chunks.reduce((sum, chunk) => sum + chunk.length, 0);
  const result = new Uint8Array(totalSize);
  let pos = 0;
  for (const chunk of chunks) {
    result.set(chunk, pos);
    pos += chunk.length;
  }

  return result;
}

function triggerDownload(data: Uint8Array, filename: string) {
  const blob = new Blob([data as BlobPart], { type: 'application/octet-stream' });
  const url = URL.createObjectURL(blob);
  const a = document.createElement('a');
  a.href = url;
  a.download = filename;
  document.body.appendChild(a);
  a.click();
  document.body.removeChild(a);
  URL.revokeObjectURL(url);
}

async function fetchMeta(): Promise<FileMeta> {
  const response = await fetch(`/${FILE_ID}/meta`);
  if (!response.ok) {
    throw new Error(`Failed to fetch metadata: ${response.status}`);
  }
  return response.json();
}

async function fetchBlob(): Promise<Uint8Array> {
  updateStatus('Downloading…');
  showProgress(0);

  const blobUrl = `/${FILE_ID}/blob`;

  const response = await fetch(blobUrl);

  if (response.status === 410) {
    throw new Error('This link has expired or reached its download limit.');
  }
  if (!response.ok) {
    throw new Error(`Failed to download: ${response.status}`);
  }

  const reader = response.body?.getReader();
  if (!reader) {
    throw new Error('Failed to read response');
  }

  const contentLength = parseInt(response.headers.get('Content-Length') || '0', 10);
  const chunks: Uint8Array[] = [];
  let received = 0;

  while (true) {
    const { done, value } = await reader.read();
    if (done) break;

    chunks.push(value);
    received += value.length;

    if (contentLength > 0) {
      showProgress((received / contentLength) * 100);
    }
  }

  // Combine chunks
  const result = new Uint8Array(received);
  let offset = 0;
  for (const chunk of chunks) {
    result.set(chunk, offset);
    offset += chunk.length;
  }

  return result;
}

// The encrypted blob, fetched at most once per page load. Fetching it is
// what counts as a download on the server, so a mistyped password must not
// trigger a second fetch (that would burn a one-time link).
let encryptedCache: Uint8Array | null = null;

async function decryptAndDownload(key: Uint8Array, baseNonce?: Uint8Array, expectedSize?: number) {
  if (!encryptedCache) {
    encryptedCache = await fetchBlob();
  }

  updateStatus('Decrypting…');
  showProgress(100);

  const decrypted = baseNonce
    ? decryptChunked(key, encryptedCache, baseNonce)
    : decryptSimple(key, encryptedCache);

  // The sender recorded the real size in the link; a shorter result means
  // the server dropped data (chunked files could otherwise lose whole
  // trailing chunks without any decryption error).
  if (expectedSize !== undefined && decrypted.length !== expectedSize) {
    throw new Error('The file is incomplete; it may have been tampered with');
  }

  // Free the ciphertext; we only need the plaintext from here on
  encryptedCache = null;
  // Done: the button replaces the progress bar
  const container = document.getElementById('progressContainer');
  if (container) container.style.display = 'none';
  updateStatus('');

  // Show download button instead of auto-downloading
  showDownloadButton(() => {
    triggerDownload(decrypted, FILENAME);
    updateStatus('Saved. Check your downloads.');
  });
}

// Password submission handler
async function submitPassword() {
  const input = document.getElementById('password') as HTMLInputElement;
  const password = input?.value;

  if (!password) {
    showError('Please enter a password');
    return;
  }

  const fragment = parseFragment();
  if (!fragment?.salt) {
    showError('This link is incomplete. Copy the whole link, including everything after the #.');
    return;
  }

  hideError();

  try {
    updateStatus('Checking password…');
    const salt = base64UrlDecode(fragment.salt);
    const key = await deriveKeyFromPassword(password, salt);
    const baseNonce = fragment.nonce ? base64UrlDecode(fragment.nonce) : undefined;
    await decryptAndDownload(key, baseNonce, fragment.size);
    hidePasswordForm();
  } catch (error) {
    // Network / expiry errors are worth showing as-is; decryption errors
    // most likely mean a wrong password, and the blob stays cached for a retry.
    showError(encryptedCache ? 'Wrong password, try again' : (error instanceof Error ? error.message : 'Download failed'));
  }
}

// Main initialization
async function init() {
  const fragment = parseFragment();

  if (!fragment) {
    showError('This link is incomplete. Copy the whole link, including everything after the #.');
    return;
  }

  // Check if this is chunked (has nonce in fragment)
  const baseNonce = fragment.nonce ? base64UrlDecode(fragment.nonce) : undefined;

  if (HAS_PASSWORD) {
    // Password protected - need user input
    if (!fragment.salt) {
      showError('This link is incomplete. Copy the whole link, including everything after the #.');
      return;
    }
    showPasswordForm();
  } else {
    // Direct decryption with key from URL
    if (!fragment.key) {
      showError('This link is incomplete. Copy the whole link, including everything after the #.');
      return;
    }

    try {
      const key = base64UrlDecode(fragment.key);
      await decryptAndDownload(key, baseNonce, fragment.size);
    } catch (error) {
      showError(error instanceof Error ? error.message : 'Decryption failed');
    }
  }
}

// Start when DOM is ready
if (document.readyState === 'loading') {
  document.addEventListener('DOMContentLoaded', init);
} else {
  init();
}
