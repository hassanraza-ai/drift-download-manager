"use strict";
const byId = id => document.getElementById(id);
const login = byId("login"), queue = byId("queue"), statusLine = byId("status");
const pageSize = 30;
let csrf = "", jobs = [], page = 0, pending = false, lastInput = 0;

function clearSession(message) {
  csrf = "";
  jobs = [];
  page = 0;
  byId("jobs").replaceChildren();
  byId("stats").textContent = byId("page").textContent = byId("filter").value = "";
  queue.hidden = byId("logout").hidden = true;
  login.hidden = false;
  login.reset();
  statusLine.textContent = message;
  login.elements.password.focus();
}

async function post(path, credentials) {
  const headers = {"Content-Type": "application/json"};
  if (csrf) headers["X-Drift-CSRF"] = csrf;
  const response = await fetch(path, {
    method: "POST", headers, mode: "same-origin", redirect: "error",
    body: credentials ? JSON.stringify(credentials) : undefined,
    signal: AbortSignal.timeout(12000)
  });
  if (response.status === 401) {
    clearSession(credentials ? "Check the password and enter a fresh code." : "Session ended. Sign in again.");
    return;
  }
  if (response.status === 429) throw Error("Too many attempts. Wait a minute and try again.");
  if (!response.ok) throw Error("Request failed. Refresh to check the current state.");
  return response.json();
}

function size(value) {
  if (value == null) return "unknown";
  const unit = Math.min(4, Math.floor(Math.log2(Math.max(1, value)) / 10));
  return (value / 1024 ** unit).toFixed(unit ? 1 : 0) + " " + ["B","KiB","MiB","GiB","TiB"][unit];
}

function render() {
  const filter = byId("filter").value.trim().toLowerCase();
  const matches = jobs.filter(j => (j.name + " " + j.queue).toLowerCase().includes(filter));
  const pages = Math.ceil(matches.length / pageSize);
  page = Math.max(0, Math.min(page, pages - 1));
  byId("stats").textContent = jobs.length + " total · " + jobs.filter(j => j.status === "Downloading").length + " downloading";
  byId("page").textContent = pages ? "Page " + (page + 1) + " of " + pages : "No downloads found";
  byId("next").disabled = page + 1 >= pages;
  byId("prev").disabled = page === 0;
  const list = byId("jobs");
  const old = new Map(Array.from(list.children, row => [row.dataset.id, row]));
  matches.slice(page * pageSize, (page + 1) * pageSize).forEach((job, index) => {
    const row = old.get(job.id) || byId("row").content.firstElementChild.cloneNode(true);
    old.delete(job.id);
    row.dataset.id = job.id;
    row.querySelector("strong").textContent = job.name;
    row.querySelector("p").textContent = [job.queue, job.status, size(job.received) + " of " + size(job.total), size(job.bytes_per_second) + "/s"].join(" · ");
    const bar = row.querySelector("progress");
    if (job.total) bar.value = job.received / job.total;
    else if (job.status === "Downloading") bar.removeAttribute("value");
    else bar.value = Number(job.status === "Completed");
    const action = {Downloading:"Pause", Queued:"Pause", Paused:"Resume", Failed:"Retry"}[job.status];
    const button = row.querySelector("button");
    button.hidden = !action;
    if (action) {
      button.textContent = action;
      button.setAttribute("aria-label", action + " " + job.name);
      button.onclick = () => refresh("/jobs/" + encodeURIComponent(job.id) + "/" + action.toLowerCase());
    }
    if (list.children[index] !== row) list.insertBefore(row, list.children[index] || null);
  });
  old.forEach(row => row.remove());
}

async function refresh(action) {
  if (!csrf || pending) return;
  pending = true;
  const token = csrf;
  try {
    if (action && !await post(action)) return;
    const result = await post("/jobs");
    if (!result || token !== csrf) return;
    jobs = result.jobs;
    render();
    statusLine.textContent = "";
  } catch (error) {
    statusLine.textContent = error.message;
  } finally { pending = false; }
}

login.onsubmit = async event => {
  event.preventDefault();
  const button = login.querySelector("button");
  button.disabled = true;
  try {
    const result = await post("/login", Object.fromEntries(new FormData(login)));
    if (!result) return;
    csrf = result.csrf;
    lastInput = Date.now();
    login.reset();
    login.hidden = true;
    queue.hidden = byId("logout").hidden = false;
    byId("filter").focus();
    await refresh();
  } catch (error) {
    clearSession(error.message);
  } finally { button.disabled = false; }
};

async function logout() {
  const done = post("/logout");
  clearSession("Signed out.");
  try { await done; } catch { statusLine.textContent = "Signed out locally. Server logout could not be confirmed."; }
}
byId("logout").onclick = logout;
byId("refresh").onclick = () => refresh();
byId("filter").oninput = () => { page = 0; render(); };
byId("next").onclick = () => { page++; render(); };
byId("prev").onclick = () => { page--; render(); };
for (const name of ["pointerdown", "keydown", "wheel"]) {
  document.addEventListener(name, () => { lastInput = Date.now(); });
}
window.addEventListener("pagehide", () => clearSession(""));
setInterval(() => {
  if (!csrf) return;
  if (Date.now() - lastInput >= 900000) logout();
  else if (!document.hidden) refresh();
}, 5000);
