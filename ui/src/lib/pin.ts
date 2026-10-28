/**
 * Cryptographically random 6-digit numeric PIN generation.
 *
 * Uses rejection sampling on Uint32Array to avoid modulo bias.
 * The backend (`crates/pairing/src/v2.rs`) accepts 6-digit strings
 * 000000..=999999 (leading zeros are permitted).
 */

const PIN_RANGE = 1_000_000;
// Maximum multiple of PIN_RANGE strictly less than 2^32 (4,294,967,296).
// 4,294 * 1,000,000 = 4,294,000,000.
const REJECTION_LIMIT = Math.floor(0x1_0000_0000 / PIN_RANGE) * PIN_RANGE;

/**
 * Generates an unbiased, cryptographically secure 6-digit PIN.
 */
export function generatePin(): string {
  const buf = new Uint32Array(1);
  for (;;) {
    crypto.getRandomValues(buf);
    const value = buf[0];
    if (value !== undefined && value < REJECTION_LIMIT) {
      return String(value % PIN_RANGE).padStart(6, "0");
    }
  }
}

/**
 * Validates whether a given string is a valid 6-digit PIN matching backend expectations.
 */
export function isValidPin(pin: string): boolean {
  return pin.length === 6 && /^\d{6}$/.test(pin);
}
