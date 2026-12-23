const INSTALL_TABS = {
  installer: {
    cmd: 'iwr "https://github.com/dyeabel/Rustyrar/releases/latest/download/RustyRAR-v0.4.0-windows-x64-setup.exe" -OutFile RustyRAR-Setup.exe; .\\RustyRAR-Setup.exe',
    hint: 'Or download <a id="direct-installer" href="https://github.com/dyeabel/Rustyrar/releases/latest/download/RustyRAR-v0.4.0-windows-x64-setup.exe">RustyRAR-v0.4.0-windows-x64-setup.exe</a> directly (8.3 MB, no admin needed) · <a href="https://github.com/dyeabel/Rustyrar/releases/latest/download/SHA256SUMS.txt">SHA-256</a>',
  },
  cli: {
    cmd: 'iwr "https://github.com/dyeabel/Rustyrar/releases/latest/download/rustyrar.exe" -OutFile rustyrar.exe; .\\rustyrar.exe --help',
    hint: 'Standalone 10.9 MB terminal tool. No installer or WebView2 required. See <a href="#cli">CLI examples below</a>.',
  },
  source: {
    cmd: "git clone https://github.com/dyeabel/Rustyrar.git && cd Rustyrar/desktop && npm install && npm run build && cd .. && cargo build --release -p rustyrar-desktop",
    hint: "Requires Rust stable, Node.js, and Windows 10/11. Run <code>cargo test --workspace</code> to verify.",
  },
};

const cmdEl = document.getElementById("install-cmd");
const hintEl = document.getElementById("install-hint");
const copyBtn = document.getElementById("copy-btn");
const tabs = Array.from(document.querySelectorAll(".tab"));

let activeTab = "installer";

tabs.forEach((btn) => {
  btn.addEventListener("click", () => {
    const key = btn.getAttribute("data-tab");
    if (!key || !INSTALL_TABS[key]) return;
    activeTab = key;
    tabs.forEach((t) => {
      const selected = t === btn;
      t.classList.toggle("is-active", selected);
      t.setAttribute("aria-selected", selected ? "true" : "false");
    });
    cmdEl.textContent = INSTALL_TABS[key].cmd;
    hintEl.innerHTML = INSTALL_TABS[key].hint;
    copyBtn.textContent = "Copy";
  });
});

copyBtn.addEventListener("click", async () => {
  try {
    await navigator.clipboard.writeText(INSTALL_TABS[activeTab].cmd);
    copyBtn.textContent = "Copied";
    window.setTimeout(() => {
      copyBtn.textContent = "Copy";
    }, 1600);
  } catch {
    copyBtn.textContent = "Failed";
  }
});

// Gently hydrate latest release version & GitHub stars (falls back silently when offline)
fetch("https://api.github.com/repos/dyeabel/Rustyrar")
  .then((r) => (r.ok ? r.json() : null))
  .then((repo) => {
    if (!repo || typeof repo.stargazers_count !== "number") return;
    const starsEl = document.getElementById("stars-text");
    if (starsEl) {
      const n = repo.stargazers_count;
      starsEl.textContent = n === 1 ? "1 star" : `${n.toLocaleString()} stars`;
    }
  })
  .catch(() => {});

fetch("https://api.github.com/repos/dyeabel/Rustyrar/releases/latest")
  .then((r) => (r.ok ? r.json() : null))
  .then((rel) => {
    if (!rel || !rel.tag_name) return;
    const verEl = document.getElementById("nav-version");
    if (verEl) {
      verEl.textContent = rel.tag_name;
      if (rel.html_url) verEl.setAttribute("href", rel.html_url);
    }
  })
  .catch(() => {});
