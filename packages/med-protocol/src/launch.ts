export interface EditorLaunchParams {
  serverUrl?: string;
  caseId?: string;
  commitId?: string;
  branch?: string;
}

export function buildEditorLaunchUrl(editorBaseUrl: string, params: EditorLaunchParams): string {
  const trimmed = editorBaseUrl.trim().replace(/\/+$/, "");
  const search = new URLSearchParams();
  if (params.serverUrl) search.set("server", params.serverUrl);
  if (params.caseId) search.set("case", params.caseId);
  if (params.commitId) search.set("commit", params.commitId);
  if (params.branch) search.set("branch", params.branch);
  const query = search.toString();
  if (!query) return trimmed || "/";
  return `${trimmed}/?${query}`;
}

export function parseEditorLaunchUrl(search: string): EditorLaunchParams {
  const qs = new URLSearchParams(search.startsWith("?") ? search.slice(1) : search);
  const serverUrl = qs.get("server")?.trim() || undefined;
  const caseId = qs.get("case")?.trim() || undefined;
  const commitId = qs.get("commit")?.trim() || undefined;
  const branch = qs.get("branch")?.trim() || undefined;
  return { serverUrl, caseId, commitId, branch };
}
