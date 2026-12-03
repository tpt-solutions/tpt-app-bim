// SPDX-License-Identifier: MIT OR Apache-2.0
// Live updates for the open project (ADR-0020). Opens the project's WebSocket, offers the token as a
// subprotocol (browsers cannot set an Authorization header on a WebSocket), and reports each change
// as a "tpt:change" window event, with the server's message as its detail. After a drop it reconnects
// with a growing delay, until the returned function is called. A "resync" message means the client
// fell behind: listeners should reload what they show.

/** @param {string} token @param {string} projectId @returns {() => void} stop */
export function connectSync(token, projectId) {
  const base = `${location.protocol === "https:" ? "wss:" : "ws:"}//${location.host}`;
  const url = `${base}/api/v1/projects/${projectId}/sync`;
  let socket = /** @type {WebSocket | null} */ (null);
  let stopped = false;
  let delay = 1000;
  /** @type {ReturnType<typeof setTimeout> | undefined} */
  let timer;

  const open = () => {
    socket = new WebSocket(url, ["tpt.sync", `bearer.${token}`]);
    socket.onopen = () => {
      delay = 1000;
    };
    socket.onmessage = (ev) => {
      let message;
      try {
        message = JSON.parse(ev.data);
      } catch {
        return;
      }
      window.dispatchEvent(new CustomEvent("tpt:change", { detail: message }));
    };
    socket.onclose = () => {
      if (stopped) return;
      timer = setTimeout(open, delay);
      delay = Math.min(delay * 2, 30000);
    };
  };
  open();

  return () => {
    stopped = true;
    clearTimeout(timer);
    socket?.close();
  };
}
