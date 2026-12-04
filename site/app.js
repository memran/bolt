(() => {
  "use strict";

  const root = document.documentElement;
  const repo = root.dataset.repo || "memran/bolt";
  const [owner, repoName = "bolt"] = repo.split("/");
  const base =
    location.protocol === "file:"
      ? `https://${owner}.github.io/${repoName}/`
      : new URL("./", document.baseURI).href;

  const unixCommand = `curl -fsSL ${base}install.sh | sh`;
  const windowsCommand = `irm ${base}install.ps1 | iex`;

  document.querySelectorAll("[data-install-unix]").forEach((node) => {
    node.textContent = unixCommand;
  });
  document.querySelectorAll("[data-install-windows]").forEach((node) => {
    node.textContent = windowsCommand;
  });

  const tabs = Array.from(document.querySelectorAll(".os-tab"));
  const panes = Array.from(document.querySelectorAll(".install-pane"));
  const quickstart = document.querySelector("[data-quickstart]");

  const selectOS = (os) => {
    tabs.forEach((tab) => {
      const active = tab.dataset.os === os;
      tab.classList.toggle("is-active", active);
      tab.setAttribute("aria-selected", String(active));
      tab.tabIndex = active ? 0 : -1;
    });
    panes.forEach((pane) => {
      pane.hidden = pane.dataset.pane !== os;
    });
    if (quickstart) {
      quickstart.textContent =
        os === "windows" ? quickstart.dataset.quickstartWindows : quickstart.dataset.quickstartUnix;
    }
  };

  tabs.forEach((tab, index) => {
    tab.addEventListener("click", () => selectOS(tab.dataset.os));
    tab.addEventListener("keydown", (event) => {
      if (!["ArrowLeft", "ArrowRight", "Home", "End"].includes(event.key)) return;
      event.preventDefault();
      let next = index;
      if (event.key === "ArrowLeft") next = (index - 1 + tabs.length) % tabs.length;
      if (event.key === "ArrowRight") next = (index + 1) % tabs.length;
      if (event.key === "Home") next = 0;
      if (event.key === "End") next = tabs.length - 1;
      tabs[next].focus();
      selectOS(tabs[next].dataset.os);
    });
  });

  const platform = (
    (navigator.userAgentData && navigator.userAgentData.platform) ||
    navigator.platform ||
    navigator.userAgent ||
    ""
  ).toLowerCase();

  selectOS(platform.includes("win") ? "windows" : "unix");

  const fallbackCopy = (text) => {
    const area = document.createElement("textarea");
    area.value = text;
    area.setAttribute("readonly", "");
    area.style.position = "fixed";
    area.style.opacity = "0";
    document.body.appendChild(area);
    area.select();
    document.execCommand("copy");
    area.remove();
  };

  document.querySelectorAll("[data-copy]").forEach((button) => {
    button.addEventListener("click", async () => {
      const target = document.querySelector(button.dataset.copy);
      if (!target) return;

      const text = target.textContent.trim();
      try {
        if (navigator.clipboard && window.isSecureContext) {
          await navigator.clipboard.writeText(text);
        } else {
          fallbackCopy(text);
        }

        const previous = button.textContent;
        button.textContent = "Copied";
        button.classList.add("is-copied");
        window.setTimeout(() => {
          button.textContent = previous;
          button.classList.remove("is-copied");
        }, 1600);
      } catch {
        fallbackCopy(text);
      }
    });
  });

  const versionNodes = document.querySelectorAll("[data-version]");

  fetch(`https://api.github.com/repos/${repo}/releases/latest`, {
    headers: { Accept: "application/vnd.github+json" },
  })
    .then((response) => (response.ok ? response.json() : null))
    .then((release) => {
      if (!release || !release.tag_name) return;
      versionNodes.forEach((node) => {
        node.textContent = release.tag_name;
      });
    })
    .catch(() => {
      /* Keep the static fallback. */
    });

  document.querySelectorAll("[data-year]").forEach((node) => {
    node.textContent = String(new Date().getFullYear());
  });
})();
