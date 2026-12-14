import assert from "node:assert/strict";
import test from "node:test";
import { buildEditorLaunchUrl, parseEditorLaunchUrl } from "./index.ts";

test("buildEditorLaunchUrl and parseEditorLaunchUrl round-trip params", () => {
  const url = buildEditorLaunchUrl("http://127.0.0.1:5173/", {
    serverUrl: "http://127.0.0.1:8080",
    caseId: "pelvis-01",
    commitId: "deadbeef",
    branch: "main",
  });
  assert.equal(
    url,
    "http://127.0.0.1:5173/?server=http%3A%2F%2F127.0.0.1%3A8080&case=pelvis-01&commit=deadbeef&branch=main"
  );
  const parsed = parseEditorLaunchUrl(url.split("?")[1] ?? "");
  assert.deepEqual(parsed, {
    serverUrl: "http://127.0.0.1:8080",
    caseId: "pelvis-01",
    commitId: "deadbeef",
    branch: "main",
  });
});

test("parseEditorLaunchUrl treats empty params as undefined", () => {
  assert.deepEqual(parseEditorLaunchUrl(""), {
    serverUrl: undefined,
    caseId: undefined,
    commitId: undefined,
    branch: undefined,
  });
});
