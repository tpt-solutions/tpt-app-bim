// SPDX-License-Identifier: MIT OR Apache-2.0
// Thin client for the tpt-app-bim HTTP API (docs/api/README.md).
// The base URL is empty in development (the Vite proxy forwards /api) and can be set with VITE_API_BASE.

/** @type {string} */
const API_BASE = import.meta.env.VITE_API_BASE ?? "";

export class ApiError extends Error {
  /**
   * @param {number} status
   * @param {string} code  the server's `error` code, or a fallback
   * @param {unknown} body parsed response body, if any
   */
  constructor(status, code, body) {
    super(code);
    this.name = "ApiError";
    this.status = status;
    this.code = code;
    this.body = body;
    this.detail = typeof body === "object" && body !== null && "detail" in body ? String(body.detail) : "";
  }
}

/**
 * @param {string} path
 * @param {{ method?: string, token: string, body?: BodyInit, contentType?: string }} options
 * @returns {Promise<any>}
 */
async function call(path, { method = "GET", token, body, contentType }) {
  /** @type {Record<string, string>} */
  const headers = { Authorization: `Bearer ${token}` };
  if (contentType) headers["Content-Type"] = contentType;

  const res = await fetch(`${API_BASE}${path}`, { method, headers, body });
  const text = await res.text();
  let parsed = null;
  if (text) {
    try {
      parsed = JSON.parse(text);
    } catch {
      parsed = text;
    }
  }
  if (!res.ok) {
    const code = typeof parsed === "object" && parsed !== null && "error" in parsed ? String(parsed.error) : `http_${res.status}`;
    throw new ApiError(res.status, code, parsed);
  }
  return parsed;
}

export const api = {
  /** @param {string} token */
  listProjects: (token) => call("/api/v1/projects", { token }),

  /** @param {string} token @param {string} name */
  createProject: (token, name) =>
    call("/api/v1/projects", {
      method: "POST",
      token,
      body: JSON.stringify({ name }),
      contentType: "application/json",
    }),

  /** @param {string} token @param {string} projectId */
  listModels: (token, projectId) => call(`/api/v1/projects/${projectId}/models`, { token }),

  /** glTF JSON for one model. @param {string} token @param {string} projectId @param {string} modelId */
  modelGltf: (token, projectId, modelId) =>
    call(`/api/v1/projects/${projectId}/models/${modelId}/gltf`, { token }),

  /** @param {string} token @param {string} projectId */
  listIssues: (token, projectId) => call(`/api/v1/projects/${projectId}/issues`, { token }),

  /**
   * @param {string} token @param {string} projectId @param {string} title
   * @param {object | null} [viewpoint] the view it was raised from (camera, section, selection)
   */
  createIssue: (token, projectId, title, viewpoint = null) =>
    call(`/api/v1/projects/${projectId}/issues`, {
      method: "POST",
      token,
      body: JSON.stringify(viewpoint ? { title, viewpoint } : { title }),
      contentType: "application/json",
    }),

  /**
   * Partial update. Only the given fields change.
   * @param {string} token @param {string} projectId @param {string} issueId
   * @param {{ title?: string, status?: string, assigned_to?: string | null }} fields
   */
  patchIssue: (token, projectId, issueId, fields) =>
    call(`/api/v1/projects/${projectId}/issues/${issueId}`, {
      method: "PATCH",
      token,
      body: JSON.stringify(fields),
      contentType: "application/json",
    }),

  /** @param {string} token @param {string} projectId @param {Blob} file */
  uploadModel: (token, projectId, file) =>
    call(`/api/v1/projects/${projectId}/models`, {
      method: "POST",
      token,
      body: file,
      contentType: "application/octet-stream",
    }),
};
