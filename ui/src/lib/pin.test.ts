import { describe, expect, it, vi } from "vitest";
import { generatePin, isValidPin } from "./pin";

describe("pin generation and validation", () => {
  it("produces a valid 6-digit PIN on every call", () => {
    for (let i = 0; i < 500; i += 1) {
      const pin = generatePin();
      expect(pin).toHaveLength(6);
      expect(pin).toMatch(/^\d{6}$/);
      expect(isValidPin(pin)).toBe(true);
    }
  });

  it("calls crypto.getRandomValues to sample entropy", () => {
    const spy = vi.spyOn(crypto, "getRandomValues");
    const pin = generatePin();
    expect(spy).toHaveBeenCalled();
    expect(pin).toHaveLength(6);
    expect(pin).toMatch(/^\d{6}$/);
    spy.mockRestore();
  });

  it("performs rejection sampling and avoids modulo bias when sample is at or above rejection limit", () => {
    // 4,294 * 1,000,000 = 4,294,000,000 is REJECTION_LIMIT.
    // 4,294,500,000 >= REJECTION_LIMIT -> must be rejected.
    // 42 < REJECTION_LIMIT -> accepted, results in "000042".
    let callCount = 0;
    const spy = vi.spyOn(crypto, "getRandomValues").mockImplementation((array) => {
      callCount += 1;
      const uint32 = array as Uint32Array;
      if (callCount === 1) {
        uint32[0] = 4_294_500_000;
      } else {
        uint32[0] = 42;
      }
      return array;
    });

    const pin = generatePin();
    expect(callCount).toBe(2);
    expect(pin).toBe("000042");
    spy.mockRestore();
  });

  it("correctly zero-pads edge values", () => {
    const spy = vi.spyOn(crypto, "getRandomValues").mockImplementation((array) => {
      const uint32 = array as Uint32Array;
      uint32[0] = 0;
      return array;
    });

    expect(generatePin()).toBe("000000");

    spy.mockImplementation((array) => {
      const uint32 = array as Uint32Array;
      uint32[0] = 999_999;
      return array;
    });

    expect(generatePin()).toBe("999999");
    spy.mockRestore();
  });

  it("validates PIN formats accurately", () => {
    expect(isValidPin("000000")).toBe(true);
    expect(isValidPin("123456")).toBe(true);
    expect(isValidPin("999999")).toBe(true);

    expect(isValidPin("")).toBe(false);
    expect(isValidPin("12345")).toBe(false);
    expect(isValidPin("1234567")).toBe(false);
    expect(isValidPin("abcdef")).toBe(false);
    expect(isValidPin("12 456")).toBe(false);
    expect(isValidPin("-12345")).toBe(false);
  });
});
