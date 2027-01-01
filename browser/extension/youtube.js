"use strict";

(() => {
  if (driftBrowser.extension?.inIncognitoContext !== false) return;
  const component = document.createElement("div");
  component.id = "drift-youtube-download";
  const button = document.createElement("button");
  button.type = "button";
  button.textContent = "↓ Download with Drift";
  component.append(button);
  const status = document.createElement("span");
  status.setAttribute("role", "status");
  component.append(status);

  let current = null;
  let pending = false;

  function videoUrl() {
    const url = new URL(window.location.href);
    const id = url.pathname === "/watch" ? url.searchParams.get("v") :
      url.pathname.match(/^\/(?:shorts|live)\/([\w-]{11})\/?$/)?.[1];
    return /^[\w-]{11}$/.test(id ?? "") ? `https://www.youtube.com/watch?v=${id}` : null;
  }

  function update() {
    pending = false;
    const url = videoUrl();
    const moviePlayer = document.querySelector("#movie_player");
    const reel = url && location.pathname.startsWith("/shorts/") ?
      document.querySelector("ytd-reel-video-renderer[is-active], ytd-reel-video-renderer[active]") : null;
    const container = reel ?? moviePlayer;
    if (current !== url) {
      current = url;
      button.disabled = false;
      status.textContent = "";
    }
    if (url && container) {
      if (component.parentElement !== container) {
        container.append(component);
      }
    } else {
      component.remove();
    }
  }

  function schedule() {
    if (!pending) {
      pending = true;
      requestAnimationFrame(update);
    }
  }

  button.addEventListener("click", async (event) => {
    if (!event.isTrusted) {
      return;
    }
    const url = videoUrl();
    if (!url || button.disabled) {
      return;
    }
    event.preventDefault();
    event.stopPropagation();
    button.disabled = true;
    status.textContent = "Sending to Drift…";
    try {
      const reply = await driftBrowser.runtime.sendMessage({ type: "drift-youtube", url });
      if (videoUrl() === url) {
        status.textContent = reply?.ok ? "Added to Drift" :
          (reply?.error ?? "Install the current Drift Linux package, then try again.");
      }
    } catch {
      if (videoUrl() === url) {
        status.textContent = "Could not reach Drift. Check that the current Linux package is installed.";
      }
    } finally {
      if (videoUrl() === url) {
        button.disabled = false;
      }
    }
  });

  document.addEventListener("yt-navigate-finish", schedule);
  new MutationObserver(schedule).observe(document.documentElement, { subtree: true, childList: true });
  schedule();
})();
