import assert from "node:assert/strict";
import test from "node:test";
import { bytesToBase64, httpUrlToWsUrl } from "./index.ts";

test("httpUrlToWsUrl converts http and https origins to /v1/ws", () => {
  assert.equal(httpUrlToWsUrl("http://127.0.0.1:8080/"), "ws://127.0.0.1:8080/v1/ws");
  assert.equal(httpUrlToWsUrl("https://vault.hospital.local"), "wss://vault.hospital.local/v1/ws");
});

test("bytesToBase64 encodes byte slices cleanly", () => {
  const bytes = new TextEncoder().encode("med-vault");
  assert.equal(bytesToBase64(bytes), "bWVkLXZhdWx0");
});
