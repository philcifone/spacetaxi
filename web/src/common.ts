// Shared by the download (decrypt.ts) and upload (upload.ts) pages.
// Everything here must match shared/src/crypto.rs, or links made by the
// CLI and by the browser won't open in each other.

import { argon2id } from 'hash-wasm';

export const NONCE_SIZE = 24;
export const TAG_SIZE = 16;
export const KEY_SIZE = 32;
export const SALT_SIZE = 16;
export const CHUNK_SIZE = 10 * 1024 * 1024; // 10MB - must match server

export function base64UrlDecode(str: string): Uint8Array {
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

/** Bytes -> URL-safe base64 without padding (what the CLI produces) */
export function base64UrlEncode(bytes: Uint8Array): string {
  let binary = '';
  for (let i = 0; i < bytes.length; i++) binary += String.fromCharCode(bytes[i]);
  return btoa(binary).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
}

/** Argon2id, m=64MB t=3 p=4: same parameters as the CLI */
export async function deriveKeyFromPassword(password: string, salt: Uint8Array): Promise<Uint8Array> {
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

/** Chunk nonce: the chunk index XORed into the base nonce's last 8 bytes */
export function deriveChunkNonce(baseNonce: Uint8Array, chunkIndex: number): Uint8Array {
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
