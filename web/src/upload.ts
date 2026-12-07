// Browser-side upload for spacetaxi (the drop. admin page).
//
// Same format as the CLI's chunked upload (cli/src/chunked.rs), so links
// from either open on the same download page:
//   - key: random 32 bytes, or Argon2id(password, random 16-byte salt)
//   - base nonce: random 24 bytes; chunk i uses base XOR i (last 8 bytes)
//   - each 10MB chunk is uploaded as [nonce][ciphertext + tag]
//   - the link fragment holds {key | salt, nonce, size}; never sent anywhere
//
// Every file goes up chunked, even small ones: one code path, a progress
// bar for free, and only one 10MB slice of the file in memory at a time.

import { xchacha20poly1305 } from '@noble/ciphers/chacha';
import {
  CHUNK_SIZE, KEY_SIZE, NONCE_SIZE, SALT_SIZE,
  base64UrlEncode, deriveChunkNonce, deriveKeyFromPassword,
} from './common';

const $ = <T extends HTMLElement>(id: string) => document.getElementById(id) as T;

const form = $<HTMLFormElement>('sendForm');
const fileInput = $<HTMLInputElement>('file');
const drop = $<HTMLLabelElement>('drop');
const dropText = $<HTMLSpanElement>('dropText');
const fileMeta = $<HTMLSpanElement>('fileMeta');
const oneTime = $<HTMLInputElement>('onetime');
const maxRow = $<HTMLDivElement>('maxRow');
const maxInput = $<HTMLInputElement>('max');
const pwInput = $<HTMLInputElement>('pw');
const sendBtn = $<HTMLButtonElement>('send');
const progressBox = $<HTMLDivElement>('progressContainer');
const progressBar = $<HTMLDivElement>('progress');
const statusEl = $<HTMLParagraphElement>('status');
const errorEl = $<HTMLParagraphElement>('error');
const result = $<HTMLDivElement>('result');
const linkEl = $<HTMLDivElement>('link');
const summaryEl = $<HTMLParagraphElement>('summary');
const copyBtn = $<HTMLButtonElement>('copy');
const againBtn = $<HTMLButtonElement>('again');

let file: File | null = null;

// Set while an upload is running; Cancel aborts it
let controller: AbortController | null = null;
let currentUploadId: string | null = null;

// ---- Small UI helpers

function formatSize(bytes: number): string {
  const units = ['bytes', 'KB', 'MB', 'GB'];
  let i = 0;
  let n = bytes;
  while (n >= 1024 && i < units.length - 1) { n /= 1024; i++; }
  return i === 0 ? `${n} bytes` : `${n.toFixed(2)} ${units[i]}`;
}

function setStatus(msg: string) { statusEl.textContent = msg; }

function setError(msg: string) {
  errorEl.textContent = msg;
  errorEl.style.display = msg ? 'block' : 'none';
}

function setProgress(fraction: number | null) {
  progressBox.style.display = fraction === null ? 'none' : 'block';
  if (fraction !== null) progressBar.style.width = `${Math.round(fraction * 100)}%`;
}

function chooseFile(f: File | null) {
  file = f;
  drop.classList.toggle('has-file', !!f);
  dropText.textContent = f ? f.name : 'Drop a file or tap to choose';
  fileMeta.textContent = f ? formatSize(f.size) : '';
  sendBtn.disabled = !f;
  setError('');
}

// One-time makes "max downloads" meaningless: dim it (off looks off)
function syncOneTime() {
  maxRow.classList.toggle('off', oneTime.checked);
  maxInput.disabled = oneTime.checked;
}

// ---- Upload

class AuthExpired extends Error {}
class Cancelled extends Error {}

/** fetch that turns an Access login redirect into a clear error */
async function api(path: string, init: RequestInit, signal: AbortSignal): Promise<Response> {
  if (signal.aborted) throw new Cancelled();
  let res: Response;
  try {
    res = await fetch(path, { ...init, redirect: 'manual', credentials: 'same-origin', signal });
  } catch (e) {
    if (signal.aborted) throw new Cancelled();
    throw e;
  }
  // A redirect here means Cloudflare Access wants us to log in again
  if (res.type === 'opaqueredirect' || res.status === 401) throw new AuthExpired();
  if (!res.ok) {
    const body = await res.text().catch(() => '');
    throw new Error(body || `Server returned ${res.status}`);
  }
  return res;
}

/** Retry a chunk a few times; phones drop connections */
async function withRetry<T>(fn: () => Promise<T>, tries = 3): Promise<T> {
  for (let attempt = 1; ; attempt++) {
    try {
      return await fn();
    } catch (e) {
      if (e instanceof AuthExpired || e instanceof Cancelled || attempt >= tries) throw e;
      await new Promise((r) => setTimeout(r, 1000 * attempt));
    }
  }
}

function utf8Base64(s: string): string {
  return btoa(String.fromCharCode(...new TextEncoder().encode(s)));
}

async function send(f: File, signal: AbortSignal) {
  const expiresSecs = Number((form.querySelector('input[name=exp]:checked') as HTMLInputElement).value);
  const password = pwInput.value;
  const max = oneTime.checked ? null : (parseInt(maxInput.value, 10) || null);

  // Key: from the password, or random
  let key: Uint8Array;
  let salt: Uint8Array | null = null;
  if (password) {
    setStatus('Preparing password…');
    salt = crypto.getRandomValues(new Uint8Array(SALT_SIZE));
    key = await deriveKeyFromPassword(password, salt);
  } else {
    key = crypto.getRandomValues(new Uint8Array(KEY_SIZE));
  }
  const baseNonce = crypto.getRandomValues(new Uint8Array(NONCE_SIZE));

  const headers: Record<string, string> = {
    'Content-Type': 'application/json',
    'X-One-Time': String(oneTime.checked),
    'X-Has-Password': String(!!password),
    'X-Expires': String(Math.floor(Date.now() / 1000) + expiresSecs),
    'X-Filename': utf8Base64(f.name),
  };
  if (max) headers['X-Max-Downloads'] = String(max);

  setStatus('Starting…');
  setProgress(0);
  const init = await api('/upload/init', {
    method: 'POST',
    headers,
    body: JSON.stringify({ size: f.size, chunk_size: CHUNK_SIZE, filename: f.name }),
  }, signal);
  const { upload_id } = await init.json();
  if (signal.aborted) {
    // Cancelled while the session was being created: drop it too
    fetch(`/upload/${upload_id}`, { method: 'DELETE', credentials: 'same-origin' }).catch(() => {});
    throw new Cancelled();
  }
  currentUploadId = upload_id;

  const total = Math.ceil(f.size / CHUNK_SIZE);
  for (let i = 0; i < total; i++) {
    if (signal.aborted) throw new Cancelled();
    setStatus(`Encrypting and sending… ${i + 1} of ${total}`);
    const plain = new Uint8Array(await f.slice(i * CHUNK_SIZE, (i + 1) * CHUNK_SIZE).arrayBuffer());
    const nonce = deriveChunkNonce(baseNonce, i);
    const sealed = xchacha20poly1305(key, nonce).encrypt(plain);
    const body = new Uint8Array(NONCE_SIZE + sealed.length);
    body.set(nonce, 0);
    body.set(sealed, NONCE_SIZE);
    await withRetry(() => api(`/upload/${upload_id}/chunk/${i}`, {
      method: 'PUT',
      headers: { 'Content-Type': 'application/octet-stream' },
      body,
    }, signal));
    setProgress((i + 1) / total);
  }

  setStatus('Finishing…');
  const done = await (await api(`/upload/${upload_id}/complete`, { method: 'POST' }, signal)).json();
  currentUploadId = null;
  if (signal.aborted) throw new Cancelled();

  // Field order matches the CLI's fragment JSON
  const fragment: Record<string, unknown> = salt
    ? { salt: base64UrlEncode(salt), nonce: base64UrlEncode(baseNonce), size: f.size }
    : { key: base64UrlEncode(key), nonce: base64UrlEncode(baseNonce), size: f.size };
  const base = (done.public_url as string | undefined) ?? location.origin;
  const link = `${base}/${done.id}#${base64UrlEncode(new TextEncoder().encode(JSON.stringify(fragment)))}`;

  // Summary line, e.g. "Expires in 24h · one download · password"
  const expLabel = (form.querySelector('input[name=exp]:checked + label') as HTMLLabelElement).textContent;
  const parts = [`Expires in ${expLabel}`];
  if (oneTime.checked) parts.push('one download');
  else if (max) parts.push(`${max} downloads`);
  if (password) parts.push('password');
  showResult(link, parts.join(' · '));
}

function showResult(link: string, summary: string) {
  form.hidden = true;
  setProgress(null);
  setStatus('');
  linkEl.textContent = link;
  summaryEl.textContent = summary;
  result.hidden = false;
  copyBtn.focus();
}

function reset() {
  result.hidden = true;
  form.hidden = false;
  linkEl.textContent = '';
  copyBtn.textContent = 'Copy link';
  pwInput.value = '';
  fileInput.value = '';
  chooseFile(null);
}

async function copyLink() {
  const text = linkEl.textContent ?? '';
  try {
    await navigator.clipboard.writeText(text);
  } catch {
    // Clipboard API needs HTTPS; fall back to selecting the text
    const range = document.createRange();
    range.selectNodeContents(linkEl);
    getSelection()?.removeAllRanges();
    getSelection()?.addRange(range);
    document.execCommand('copy');
  }
  copyBtn.textContent = 'Copied';
}

// ---- Wiring

fileInput.addEventListener('change', () => chooseFile(fileInput.files?.[0] ?? null));
for (const ev of ['dragenter', 'dragover']) {
  drop.addEventListener(ev, (e) => { e.preventDefault(); drop.classList.add('over'); });
}
for (const ev of ['dragleave', 'drop']) {
  drop.addEventListener(ev, () => drop.classList.remove('over'));
}
drop.addEventListener('drop', (e) => {
  e.preventDefault();
  chooseFile((e as DragEvent).dataTransfer?.files?.[0] ?? null);
});
oneTime.addEventListener('change', syncOneTime);
copyBtn.addEventListener('click', copyLink);
againBtn.addEventListener('click', reset);

/** Switch the Send button between Send and Cancel */
function setSending(sending: boolean) {
  form.classList.toggle('busy', sending);
  sendBtn.classList.toggle('cancel', sending);
  sendBtn.textContent = sending ? 'Cancel' : 'Send';
  sendBtn.type = sending ? 'button' : 'submit';
  sendBtn.disabled = !sending && !file;
}

// Cancel: update the page right away instead of waiting for the in-flight
// request to fail (on a slow link that can take a while), and tell the
// server to drop the chunks sent so far.
sendBtn.addEventListener('click', (e) => {
  if (!controller) return; // not sending: the form's submit handles it
  // setSending(false) below turns this back into a submit button, and the
  // browser checks the type only after click handlers run: without this,
  // the click that cancels would also start a new upload.
  e.preventDefault();
  controller.abort();
  if (currentUploadId) {
    fetch(`/upload/${currentUploadId}`, { method: 'DELETE', credentials: 'same-origin' }).catch(() => {});
  }
  controller = null;
  currentUploadId = null;
  setProgress(null);
  setStatus('Cancelled');
  setSending(false);
});

form.addEventListener('submit', async (e) => {
  e.preventDefault();
  if (!file || controller) return;
  if (file.size === 0) { setError('That file is empty.'); return; }
  setError('');
  const mine = new AbortController();
  controller = mine;
  setSending(true);
  try {
    await send(file, mine.signal);
  } catch (err) {
    // A cancelled upload was already cleaned up by the Cancel handler
    if (err instanceof Cancelled || mine.signal.aborted) return;
    setProgress(null);
    setStatus('');
    setError(err instanceof AuthExpired
      ? 'Your login has expired. Reload the page to sign in again.'
      : `Upload failed: ${err instanceof Error ? err.message : err}`);
  } finally {
    // Only reset if this upload is still the current one
    if (controller === mine) {
      controller = null;
      currentUploadId = null;
      setSending(false);
    }
  }
});

syncOneTime();
