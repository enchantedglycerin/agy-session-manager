(() => {
  const { invoke } = window.__TAURI__.core;
  const { listen } = window.__TAURI__.event;
  const appWindow = window.__TAURI__.window.getCurrentWindow();

  // Muted, tasteful deterministic avatar pairs [bg, fg]
  const AVATAR_SWATCHES_DARK = [
    ["rgba(96, 165, 250, 0.14)", "#93c5fd"],
    ["rgba(52, 211, 153, 0.14)", "#6ee7b7"],
    ["rgba(245, 158, 11, 0.14)", "#fcd34d"],
    ["rgba(167, 139, 250, 0.14)", "#c4b5fd"],
    ["rgba(244, 114, 182, 0.14)", "#f9a8d4"],
    ["rgba(148, 163, 184, 0.16)", "#cbd5e1"],
  ];
  const AVATAR_SWATCHES_LIGHT = [
    ["rgba(37, 99, 235, 0.10)", "#1d4ed8"],
    ["rgba(21, 128, 61, 0.10)", "#15803d"],
    ["rgba(180, 83, 9, 0.10)", "#b45309"],
    ["rgba(109, 40, 217, 0.10)", "#6d28d9"],
    ["rgba(190, 24, 93, 0.10)", "#be185d"],
    ["rgba(71, 85, 105, 0.11)", "#334155"],
  ];

  let state = {
    status: null,
    backups: [],
    selectedPanel: "account", // "account" | "backups" | "settings" | "activity"
    selectedAccountId: null,
    selectedMode: "personal",
    activeOAuthUrl: "",
    busy: false,
    refreshingAccountId: null,
    logs: [],
    theme: localStorage.getItem("agy_ui_theme") === "dark" ? "dark" : "light",
  };

  // --- Utilities ---
  function esc(str) {
    return String(str ?? "")
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;");
  }

  function avatarStyleFor(seed) {
    let h = 0;
    const s = String(seed || "a");
    for (let i = 0; i < s.length; i++) h = (h * 31 + s.charCodeAt(i)) >>> 0;
    const pal = state.theme === "light" ? AVATAR_SWATCHES_LIGHT : AVATAR_SWATCHES_DARK;
    const [bg, fg] = pal[h % pal.length];
    return `--av-bg:${bg};--av-fg:${fg}`;
  }

  function formatLocalStamp(isoStr) {
    if (!isoStr || isoStr.startsWith("0001-01-01")) return "";
    const d = new Date(isoStr);
    if (Number.isNaN(d.getTime())) return isoStr;
    const now = new Date();
    const sameDay = d.toDateString() === now.toDateString();
    const timeStr = d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
    if (sameDay) return `Today, ${timeStr}`;
    const dateStr = d.toLocaleDateString([], { month: "short", day: "numeric" });
    return `${dateStr}, ${timeStr}`;
  }

  function friendlyDisplayName(acc) {
    const alias = (acc.alias || "").trim();
    const email = (acc.email || "").trim();
    if (alias && alias.toLowerCase() !== email.toLowerCase()) return alias;
    if (email && email.includes("@")) return email.split("@")[0];
    return alias || email || "Unnamed";
  }

  function formatDuration(sec) {
    if (sec <= 0) return "now";
    const s = Math.floor(sec);
    const d = Math.floor(s / 86400);
    const h = Math.floor((s % 86400) / 3600);
    const m = Math.floor((s % 3600) / 60);
    if (d > 0) return `${d}d ${h}h`;
    if (h > 0) return `${h}h ${m}m`;
    if (m > 0) return `${m}m`;
    return `${s % 60}s`;
  }

  function formatRelativeAgo(isoStr) {
    if (!isoStr || isoStr.startsWith("0001-01-01")) return "";
    const ms = Date.parse(isoStr);
    if (Number.isNaN(ms)) return isoStr;
    const diff = Math.max(0, Math.floor((Date.now() - ms) / 1000));
    if (diff < 60) return "just now";
    if (diff < 3600) return `${Math.floor(diff / 60)}m ago`;
    if (diff < 86400) return `${Math.floor(diff / 3600)}h ago`;
    return `${Math.floor(diff / 86400)}d ago`;
  }

  function secondsUntil(isoStr) {
    if (!isoStr || isoStr.startsWith("0001-01-01")) return null;
    const ms = Date.parse(isoStr);
    if (Number.isNaN(ms)) return null;
    return (ms - Date.now()) / 1000;
  }

  async function copyText(text, successMsg) {
    if (!text) return;
    try {
      await navigator.clipboard.writeText(text);
      toast(successMsg, "info");
    } catch (_) {
      const ta = document.createElement("textarea");
      ta.value = text;
      ta.style.position = "fixed";
      ta.style.opacity = "0";
      document.body.appendChild(ta);
      ta.select();
      try {
        document.execCommand("copy");
        toast(successMsg, "info");
      } catch (__) {
        toast("Could not copy to clipboard.", "err");
      } finally {
        ta.remove();
      }
    }
  }

  function addLog(msg, kind = "info") {
    const ts = new Date().toLocaleTimeString();
    state.logs.unshift({ ts, msg, kind });
    if (state.logs.length > 200) state.logs.pop();
    renderLog();
  }

  function toast(msg, kind = "info") {
    addLog(msg, kind);
    const stack = document.getElementById("toastStack");
    const el = document.createElement("div");
    el.className = `toast ${kind}`;
    el.textContent = msg;
    stack.appendChild(el);
    setTimeout(() => {
      el.style.opacity = "0";
      el.style.transition = "opacity 0.2s";
      setTimeout(() => el.remove(), 220);
    }, 3200);
  }

  function applyTheme() {
    document.documentElement.setAttribute("data-theme", state.theme);
    const isLight = state.theme === "light";
    document.getElementById("themeIconSun").classList.toggle("hidden", !isLight);
    document.getElementById("themeIconMoon").classList.toggle("hidden", isLight);
    if (state.status) {
      renderRoster();
      renderDetail();
    }
  }

  function toggleTheme() {
    state.theme = state.theme === "dark" ? "light" : "dark";
    localStorage.setItem("agy_ui_theme", state.theme);
    applyTheme();
  }

  function setBusy(busy, opts = {}) {
    state.busy = busy;
    state.refreshingAccountId = busy ? (opts.accountId || null) : null;
    document.getElementById("busyBar").classList.toggle("active", busy);
    for (const id of [
      "btnAddAccount",
      "btnBestQuota",
      "btnRefreshAll",
      "btnCaptureCurrent",
      "btnSaveUnsaved",
      "btnSidebarRestart",
      "btnSignOut",
    ]) {
      const el = document.getElementById(id);
      if (el) el.disabled = busy;
    }
    document.getElementById("btnRefreshAll").classList.toggle("is-spinning", busy && !!opts.refreshAll);
    if (state.status) renderDetail();
  }

  // --- Plan Tier & Quota Ranking (aligned with Rust PlanTier & AccountRecord::effective_rank_score) ---
  function classifyPlanTier(acc) {
    const id = String(acc?.quota?.tier_id || acc?.stored_token?.user_tier || "").trim().toLowerCase();
    const name = String(acc?.quota?.tier_name || acc?.stored_token?.tier_display_name || "").trim().toLowerCase();
    const g1 = String(acc?.quota?.g1_tier || "").trim().toLowerCase();
    const hay = `${id} ${name} ${g1}`;
    if (!hay.trim()) return { key: "unknown", label: "", weight: 0.25, rank: 0 };
    if (
      hay.includes("ultra-lite")
      || hay.includes("ultra_lite")
      || hay.includes("ultra lite")
      || hay.includes("ultra-light")
      || hay.includes("ultra light")
      || (hay.includes("ultra") && hay.includes("5x"))
    ) {
      return { key: "ultra5x", label: "Ultra 5x", weight: 5.0, rank: 7 };
    }
    if (hay.includes("ultra")) {
      return { key: "ultra20x", label: "Ultra 20x", weight: 20.0, rank: 8 };
    }
    if (hay.includes("enterprise") || hay.includes("googler")) {
      return { key: "enterprise", label: "Enterprise", weight: 1.5, rank: 6 };
    }
    if (hay.includes("trial") && (hay.includes("pro") || hay.includes("business"))) {
      return { key: "protrial", label: "Pro Trial", weight: 0.5, rank: 4 };
    }
    if (
      hay.includes("edu-pro")
      || hay.includes("edu_pro")
      || (hay.includes("edu") && hay.includes("pro"))
      || hay.includes("g1-pro")
      || hay.includes("pro-tier")
      || hay.includes("gcp-ge-plus")
      || hay.includes("workspace-business")
      || hay.includes("ge-business")
      || hay.includes("standard-tier")
      || hay.includes("gdp-premium")
      || name.includes(" pro")
      || name === "pro"
      || name.includes("business")
    ) {
      return { key: "pro", label: "Pro", weight: 1.0, rank: 5 };
    }
    if (hay.includes("plus")) {
      return { key: "plus", label: "Plus", weight: 0.25, rank: 3 };
    }
    if (hay.includes("edu") || hay.includes("student")) {
      return { key: "edu", label: "Edu", weight: 0.25, rank: 2 };
    }
    if (hay.includes("free") || hay.includes("legacy") || hay.includes("unlicensed")) {
      return { key: "free", label: "Free", weight: 0.25, rank: 1 };
    }
    return { key: "unknown", label: "", weight: 0.25, rank: 0 };
  }

  function bucketFamily(b) {
    const hay = `${b.group_name || ""} ${b.display_name || ""} ${b.bucket_id || ""}`.toLowerCase();
    if (hay.includes("gemini")) return "gemini";
    if (hay.includes("claude") || hay.includes("gpt") || hay.includes("3p") || hay.includes("openai")) {
      return "thirdparty";
    }
    return "other";
  }

  function bucketWindow(b) {
    const hay = `${b.window || ""} ${b.display_name || ""} ${b.bucket_id || ""}`.toLowerCase();
    if (hay.includes("week")) return "weekly";
    if (hay.includes("5h") || hay.includes("5 hour") || hay.includes("five hour")) return "5h";
    return "other";
  }

  function rawMinPctOf(acc) {
    const buckets = acc?.quota?.buckets;
    if (!Array.isArray(buckets) || buckets.length === 0) return null;
    const active = buckets.filter((b) => !b.disabled && typeof b.remaining_fraction === "number");
    if (active.length === 0) return null;
    return Math.min(...active.map((b) => Math.max(0, Math.min(100, b.remaining_fraction * 100))));
  }

  function rankScoreOf(acc) {
    const tier = classifyPlanTier(acc);
    const buckets = acc?.quota?.buckets;
    if (!Array.isArray(buckets) || buckets.length === 0) return [-1, -1, -1, -1, tier.rank];
    const active = buckets.filter((b) => !b.disabled && typeof b.remaining_fraction === "number");
    if (active.length === 0) return [-1, -1, -1, -1, tier.rank];
    const pcts = active.map((b) => Math.max(0, Math.min(100, b.remaining_fraction * 100)));
    const minP = Math.min(...pcts);
    const avgP = pcts.reduce((a, c) => a + c, 0) / pcts.length;
    const wk = active.find((b) => bucketFamily(b) === "gemini" && bucketWindow(b) === "weekly");
    const wkP = wk ? Math.max(0, Math.min(100, wk.remaining_fraction * 100)) : minP;
    const usable = minP > 0.5 ? 1 : 0;
    const w = tier.weight;
    return [usable, w * minP, w * wkP, w * avgP, tier.rank];
  }

  function compareScoresDesc(sa, sb) {
    for (let i = 0; i < 5; i++) {
      if (sb[i] !== sa[i]) return sb[i] - sa[i];
    }
    return 0;
  }

  function levelForPct(pct) {
    if (pct === null) return "ok";
    if (pct >= 50) return "ok";
    if (pct >= 15) return "warn";
    return "low";
  }

  function shortLabel(b, fam) {
    let disp = String(b.display_name || b.bucket_id || "Limit").trim();
    if (fam === "gemini") disp = disp.replace(/^Gemini\s*[·\-:]\s*/i, "");
    else if (fam === "thirdparty") disp = disp.replace(/^Claude\s*(?:&|and)\s*GPT\s*[·\-:]\s*/i, "");
    if (disp.toLowerCase() === "5h limit") return "5-hour window";
    if (disp.toLowerCase() === "weekly limit") return "Weekly window";
    return disp || "Limit";
  }

  function getFilteredSortedAccounts() {
    const st = state.status;
    if (!st) return [];
    const query = (document.getElementById("searchInput").value || "").trim().toLowerCase();
    const sortBy = document.getElementById("sortSelect").value;
    let list = [...st.accounts];
    if (query) {
      list = list.filter((a) => {
        const hay = `${a.alias} ${a.email} ${a.mode} ${a.stored_token?.tier_display_name || ""} ${a.stored_token?.user_tier || ""}`.toLowerCase();
        return hay.includes(query);
      });
    }
    list.sort((a, b) => {
      if (sortBy === "quota") return compareScoresDesc(rankScoreOf(a), rankScoreOf(b)) || a.alias.localeCompare(b.alias);
      if (sortBy === "alias") return friendlyDisplayName(a).localeCompare(friendlyDisplayName(b));
      const aa = a.account_id === st.active_account_id ? 0 : 1;
      const bb = b.account_id === st.active_account_id ? 0 : 1;
      return aa - bb || friendlyDisplayName(a).localeCompare(friendlyDisplayName(b));
    });
    return list;
  }

  // --- Custom Modal Dialog ---
  function openDialog({ title, message, inputValue = null, okText = "Confirm", danger = false }) {
    return new Promise((resolve) => {
      const backdrop = document.getElementById("dialogModal");
      const titleEl = document.getElementById("dialogTitle");
      const msgEl = document.getElementById("dialogMessage");
      const inputEl = document.getElementById("dialogInput");
      const okBtn = document.getElementById("btnDialogOk");
      const cancelBtn = document.getElementById("btnDialogCancel");
      const closeBtn = document.getElementById("btnCloseDialogModal");

      titleEl.textContent = title;
      msgEl.textContent = message;
      okBtn.textContent = okText;
      okBtn.className = danger ? "btn-danger-soft" : "btn-solid";

      if (inputValue !== null) {
        inputEl.classList.remove("hidden");
        inputEl.value = inputValue;
      } else {
        inputEl.classList.add("hidden");
      }

      backdrop.classList.remove("hidden");
      setTimeout(() => {
        if (inputValue !== null) {
          inputEl.focus();
          inputEl.select();
        } else {
          okBtn.focus();
        }
      }, 20);

      const onKey = (e) => {
        if (e.key === "Escape") {
          e.preventDefault();
          finish(null);
        } else if (e.key === "Enter" && !danger && inputValue === null) {
          e.preventDefault();
          finish(true);
        }
      };

      const finish = (val) => {
        backdrop.classList.add("hidden");
        okBtn.onclick = null;
        cancelBtn.onclick = null;
        closeBtn.onclick = null;
        backdrop.onclick = null;
        inputEl.onkeydown = null;
        document.removeEventListener("keydown", onKey);
        resolve(val);
      };

      okBtn.onclick = () => finish(inputValue !== null ? inputEl.value.trim() : true);
      cancelBtn.onclick = () => finish(null);
      closeBtn.onclick = () => finish(null);
      backdrop.onclick = (e) => { if (e.target === backdrop) finish(null); };
      inputEl.onkeydown = (e) => {
        if (e.key === "Enter") finish(inputEl.value.trim());
        if (e.key === "Escape") finish(null);
      };
      document.addEventListener("keydown", onKey);
    });
  }

  // --- Data Load ---
  async function loadAll(silent = false) {
    try {
      const [status, backups] = await Promise.all([
        invoke("get_status"),
        invoke("list_backups"),
      ]);
      state.status = status;
      state.backups = backups || [];
      ensureValidSelection();
      renderAll();
    } catch (e) {
      if (!silent) toast(`Failed to load status: ${e}`, "err");
    }
  }

  function ensureValidSelection() {
    const accs = state.status?.accounts || [];
    if (accs.length === 0) {
      state.selectedAccountId = null;
      return;
    }
    if (state.selectedAccountId && accs.some((a) => a.account_id === state.selectedAccountId)) {
      return;
    }
    state.selectedAccountId = state.status.active_account_id || accs[0].account_id;
  }

  function setActivePanel(panelName) {
    state.selectedPanel = panelName;
    document.querySelectorAll(".page").forEach((p) => {
      p.classList.toggle("active", p.id === `panel-${panelName}`);
    });
    document.querySelectorAll(".top-tab").forEach((t) => {
      t.classList.toggle("active", t.dataset.panel === panelName);
    });
    if (panelName === "account") {
      renderRoster();
      renderDetail();
    }
  }

  // --- Render All ---
  function renderAll() {
    const st = state.status;
    if (!st) return;

    document.getElementById("titleVersionPill").textContent = `Antigravity ${st.diagnostics.target_version}`;
    document.getElementById("navAccountCount").textContent = String(st.accounts.length);
    document.getElementById("navBackupCount").textContent = String(state.backups.length);

    // Runtime process status
    const dot = document.getElementById("sidebarAppDot");
    const appText = document.getElementById("sidebarAppText");
    const reloadBtn = document.getElementById("btnReloadStatus");
    if (st.process_status.is_running) {
      dot.classList.add("running");
      appText.textContent = "Antigravity running";
    } else {
      dot.classList.remove("running");
      appText.textContent = "Antigravity stopped";
    }
    if (reloadBtn) {
      reloadBtn.title = `Credential store: ${st.active_storage.source} — click to reload status`;
    }

    // Contextual unsaved active session notice
    const actTok = st.active_storage?.stored_token;
    const hasUnsaved = !!(actTok && actTok.token && (actTok.token.access_token || actTok.token.refresh_token) && !st.active_account_id);
    const unsavedEl = document.getElementById("unsavedNotice");
    unsavedEl.classList.toggle("hidden", !hasUnsaved);
    if (hasUnsaved) {
      const who = actTok.id_token_email || "an active Google account";
      document.getElementById("unsavedNoticeText").textContent =
        `Antigravity is signed in as ${who}, which isn't saved in your vault yet.`;
    }

    // Settings
    document.getElementById("setClearScope").checked = !!st.settings.clear_plugin_scope;
    document.getElementById("setAutoBackup").checked = !!st.settings.auto_backup_on_switch;
    document.getElementById("setRestartOnSwitch").checked = !!st.settings.restart_on_switch;
    document.getElementById("setMinimizeTray").checked = !!st.settings.minimize_to_tray;

    // Diagnostics
    const d = st.diagnostics;
    const diagRows = [
      ["Target version", `Antigravity ${d.target_version}`],
      ["Credential target", d.wincred_target],
      ["Fallback token", d.fallback_file],
      ["Plugin scope", d.plugin_scope_file],
      ["Encrypted vault", d.vault_file],
      ["Executable", st.process_status.exe_path || "Not found in default install directories"],
    ];
    document.getElementById("diagGrid").innerHTML = diagRows
      .map(([k, v]) => `<dt>${esc(k)}</dt><dd class="mono">${esc(v)}</dd>`)
      .join("");

    renderRoster();
    renderDetail();
    renderBackups();
  }

  function renderRoster() {
    const st = state.status;
    const container = document.getElementById("accountRoster");
    if (!st) return;

    const query = (document.getElementById("searchInput").value || "").trim();
    document.getElementById("btnClearSearch").classList.toggle("hidden", !query);

    const list = getFilteredSortedAccounts();
    if (st.accounts.length === 0) {
      container.innerHTML = `<div class="roster-empty">No saved accounts yet.</div>`;
      return;
    }
    if (list.length === 0) {
      container.innerHTML = `<div class="roster-empty">No accounts match "${esc(query)}".</div>`;
      return;
    }

    const distinctTiers = new Set(st.accounts.map((a) => classifyPlanTier(a).key).filter((k) => k !== "unknown"));
    const showTierTags = distinctTiers.size > 1;

    container.innerHTML = list.map((acc) => {
      const isActive = acc.account_id === st.active_account_id;
      const isSelected = state.selectedPanel === "account" && acc.account_id === state.selectedAccountId;
      const name = friendlyDisplayName(acc);
      const initial = (name[0] || "A").toUpperCase();
      const tier = classifyPlanTier(acc);
      const buckets = acc.quota?.buckets || [];

      const g5h = buckets.find((b) => bucketFamily(b) === "gemini" && bucketWindow(b) === "5h")
        || buckets.find((b) => bucketFamily(b) === "gemini" && bucketWindow(b) !== "weekly");
      const gwk = buckets.find((b) => bucketFamily(b) === "gemini" && bucketWindow(b) === "weekly");

      const metricHtml = (label, b) => {
        if (!b || typeof b.remaining_fraction !== "number") {
          return `
            <div class="mini-metric">
              <div class="mini-metric-top"><span>${label}</span><span class="mini-pct">—</span></div>
              <div class="mini-bar"><div class="mini-fill" style="width:0%"></div></div>
            </div>`;
        }
        const pct = Math.max(0, Math.min(100, b.remaining_fraction * 100));
        const lvl = levelForPct(pct);
        return `
          <div class="mini-metric">
            <div class="mini-metric-top"><span>${label}</span><span class="mini-pct ${lvl}">${Math.round(pct)}%</span></div>
            <div class="mini-bar"><div class="mini-fill ${lvl}" style="width:${pct.toFixed(1)}%"></div></div>
          </div>`;
      };

      const metersHtml = (!g5h && gwk)
        ? metricHtml("Weekly", gwk)
        : `${metricHtml("5h", g5h)}${metricHtml("Weekly", gwk)}`;

      const tierBadge = showTierTags && tier.label
        ? `<span class="roster-tier ${tier.rank >= 7 ? "is-ultra" : ""}">${esc(tier.label)}</span>`
        : "";

      return `
        <button class="roster-item ${isSelected ? "is-selected" : ""}" data-select-id="${esc(acc.account_id)}" role="option" aria-selected="${isSelected}">
          <div class="avatar" style="${avatarStyleFor(acc.email || acc.alias)}">${esc(initial)}</div>
          <div class="roster-main">
            <div class="roster-top">
              <span class="roster-name">${esc(name)}</span>
              <span class="roster-badges">
                ${tierBadge}
                ${isActive ? `<span class="roster-active-tag">● Active</span>` : ""}
              </span>
            </div>
            <div class="roster-meters">
              ${metersHtml}
            </div>
          </div>
        </button>`;
    }).join("");

    container.querySelectorAll(".roster-item").forEach((btn) => {
      btn.onclick = () => {
        state.selectedAccountId = btn.getAttribute("data-select-id");
        setActivePanel("account");
      };
      btn.ondblclick = () => {
        const id = btn.getAttribute("data-select-id");
        if (id && !state.busy) doSwitch(id);
      };
    });
  }

  function renderDetail() {
    const st = state.status;
    const host = document.getElementById("accountDetail");
    if (!st) return;

    if (st.accounts.length === 0) {
      host.innerHTML = `
        <div class="empty-canvas">
          <h1>No accounts in your vault</h1>
          <p>Capture the session currently signed into Antigravity, or sign in with another Google account to switch cleanly without re-authenticating.</p>
          <div class="empty-actions">
            <button class="btn-solid" id="btnEmptyCapture">Capture current session</button>
            <button class="btn-soft" id="btnEmptyAdd">Sign in with Google</button>
          </div>
        </div>`;
      document.getElementById("btnEmptyCapture").onclick = doCapture;
      document.getElementById("btnEmptyAdd").onclick = openAddModal;
      return;
    }

    const acc = st.accounts.find((a) => a.account_id === state.selectedAccountId) || st.accounts[0];
    if (!acc) return;
    state.selectedAccountId = acc.account_id;

    const isActive = acc.account_id === st.active_account_id;
    const isRefreshing = state.busy && state.refreshingAccountId === acc.account_id;
    const name = friendlyDisplayName(acc);
    const initial = (name[0] || "A").toUpperCase();
    const tier = acc.stored_token?.tier_display_name || acc.stored_token?.user_tier || "";
    const tok = acc.stored_token?.token;

    let tokenPhrase = `<span class="token-bad">No token</span>`;
    if (tok && (tok.access_token || tok.refresh_token)) {
      const rem = secondsUntil(tok.expiry);
      if (rem !== null && rem > 60) {
        tokenPhrase = `<span class="token-ok">Token valid ${formatDuration(rem)}</span>`;
      } else if (tok.refresh_token) {
        tokenPhrase = `<span class="token-warn">Auto-refreshes on use</span>`;
      } else {
        tokenPhrase = `<span class="token-bad">Token expired</span>`;
      }
    }

    // Find if a different account genuinely offers better effective capacity (plan-aware) or unblocked quota
    let bestOther = null;
    let bestOtherScore = [-1, -1, -1, -1, -1];
    const thisScore = rankScoreOf(acc);
    const thisTier = classifyPlanTier(acc);
    const thisMinPct = rawMinPctOf(acc);
    for (const candidate of st.accounts) {
      if (candidate.account_id === acc.account_id) continue;
      const sc = rankScoreOf(candidate);
      if (sc[0] >= 0 && compareScoresDesc(bestOtherScore, sc) > 0) {
        bestOther = candidate;
        bestOtherScore = sc;
      }
    }

    let bestHintLead = "";
    let bestHintStrong = "";
    if (bestOther && bestOtherScore[0] >= 0) {
      const otherTier = classifyPlanTier(bestOther);
      const otherMinPct = rawMinPctOf(bestOther);
      const otherPctStr = otherMinPct !== null ? `${Math.round(otherMinPct)}%` : "";
      const sameTier = thisTier.key === otherTier.key;
      if (thisScore[0] <= 0 && bestOtherScore[0] > 0) {
        bestHintLead = "Available account:";
        bestHintStrong = otherTier.label
          ? `${friendlyDisplayName(bestOther)} · ${otherTier.label} · ${otherPctStr}`
          : `${friendlyDisplayName(bestOther)} · ${otherPctStr}`;
      } else if (
        thisScore[0] > 0
        && bestOtherScore[0] > 0
        && sameTier
        && thisMinPct !== null
        && otherMinPct !== null
        && otherMinPct > thisMinPct + 1
      ) {
        bestHintLead = "Higher quota:";
        bestHintStrong = `${friendlyDisplayName(bestOther)} · ${otherPctStr}`;
      } else if (
        thisScore[0] > 0
        && bestOtherScore[0] > 0
        && !sameTier
        && bestOtherScore[1] > thisScore[1] * 1.05
      ) {
        bestHintLead = "More capacity:";
        bestHintStrong = otherTier.label
          ? `${friendlyDisplayName(bestOther)} · ${otherTier.label} · ${otherPctStr}`
          : `${friendlyDisplayName(bestOther)} · ${otherPctStr}`;
      }
    }
    const showBestHint = Boolean(bestOther && bestHintLead);

    const metaParts = [];
    if (acc.email) {
      metaParts.push(`<span class="copy-email" id="btnCopyDetailEmail" title="Click to copy email">${esc(acc.email)}</span>`);
    }
    if (tier) metaParts.push(`<span>${esc(tier)}</span>`);
    metaParts.push(`<span>${esc((acc.mode || "personal").replace(/^./, (c) => c.toUpperCase()))}</span>`);
    metaParts.push(tokenPhrase);

    // Group quota buckets into clean open sections
    const buckets = acc.quota?.buckets || [];
    let quotaSectionsHtml = "";
    if (buckets.length === 0) {
      quotaSectionsHtml = acc.quota?.error
        ? `<div class="stale-callout">${esc(acc.quota.error)}</div>`
        : `<p class="panel-desc">No quota snapshot yet. Click <strong>Refresh</strong> to fetch Gemini and Claude &amp; GPT limits.</p>`;
    } else {
      const groups = [
        { key: "gemini", title: "Gemini limits", items: [] },
        { key: "thirdparty", title: "Claude & GPT limits", items: [] },
        { key: "other", title: "Other model limits", items: [] },
      ];
      const byKey = Object.fromEntries(groups.map((g) => [g.key, g]));
      for (const b of buckets) byKey[bucketFamily(b)].items.push(b);

      quotaSectionsHtml = groups
        .filter((g) => g.items.length > 0)
        .map((grp) => {
          const cells = grp.items.map((b) => {
            const label = shortLabel(b, grp.key);
            const pct = typeof b.remaining_fraction === "number"
              ? Math.max(0, Math.min(100, b.remaining_fraction * 100))
              : null;
            const lvl = levelForPct(pct);
            const remReset = secondsUntil(b.reset_time);
            const isDepleted = pct !== null && pct < 0.5;
            let resetLine = "";
            if (remReset !== null) {
              const dur = remReset > 0 ? formatDuration(remReset) : "soon";
              resetLine = isDepleted ? `Depleted · resets in ${dur}` : `Resets in ${dur}`;
            } else if (b.disabled) {
              resetLine = "Disabled";
            } else if (pct !== null && pct >= 99.9) {
              resetLine = "Full";
            }

            const numClass = lvl === "ok" ? "" : lvl;
            let figureHtml = `<span class="meter-num">${esc(b.remaining_amount ?? "—")}</span>`;
            if (pct !== null) {
              const rounded1 = Math.round(pct * 10) / 10;
              const whole = Math.floor(rounded1);
              const tenths = Math.round((rounded1 - whole) * 10);
              if (tenths > 0 && rounded1 > 0 && rounded1 < 100) {
                figureHtml = `<span class="meter-num ${numClass}">${whole}</span><span class="meter-frac ${numClass}">.${tenths}%</span>`;
              } else {
                figureHtml = `<span class="meter-num ${numClass}">${Math.round(rounded1)}</span><span class="meter-frac ${numClass}">%</span>`;
              }
            }

            return `
              <div class="meter-block ${b.disabled ? "is-disabled" : ""}">
                <div class="meter-head">
                  <span class="meter-label">${esc(label)}</span>
                  ${resetLine ? `<span class="meter-reset ${isDepleted ? "is-depleted" : ""}">${esc(resetLine)}</span>` : ""}
                </div>
                <div class="meter-figure">${figureHtml}</div>
                <div class="meter-track">
                  <div class="meter-fill ${lvl}" style="width:${pct !== null ? pct.toFixed(1) : 100}%"></div>
                </div>
              </div>`;
          }).join("");

          return `
            <div class="quota-section">
              <h2 class="section-title">${esc(grp.title)}</h2>
              <div class="meters-grid">${cells}</div>
            </div>`;
        })
        .join("");

      if (acc.quota?.error) {
        quotaSectionsHtml += `<div class="stale-callout">Showing cached limits — last refresh returned: ${esc(acc.quota.error)}</div>`;
      }
    }

    const detailRows = [];
    if (acc.stored_token?.project_id) detailRows.push(["Cloud project", acc.stored_token.project_id, true, ""]);
    if (acc.display_name) detailRows.push(["Google profile", acc.display_name, false, ""]);
    if (acc.quota?.checked_at) {
      detailRows.push([
        "Last checked",
        `${formatRelativeAgo(acc.quota.checked_at)} · ${formatLocalStamp(acc.quota.checked_at)}`,
        false,
        acc.quota.checked_at,
      ]);
    }
    if (acc.last_switched_at) {
      detailRows.push([
        "Last activated",
        `${formatRelativeAgo(acc.last_switched_at)} · ${formatLocalStamp(acc.last_switched_at)}`,
        false,
        acc.last_switched_at,
      ]);
    }

    host.innerHTML = `
      <div class="detail-header">
        <div class="detail-ident">
          <div class="avatar avatar-lg" style="${avatarStyleFor(acc.email || acc.alias)}">${esc(initial)}</div>
          <div class="detail-title-wrap">
            <div class="detail-title-row">
              <h1 class="detail-name">${esc(name)}</h1>
              ${isActive ? `<span class="active-pill">Active</span>` : ""}
            </div>
            <div class="detail-meta">${metaParts.join(`<span class="meta-sep">·</span>`)}</div>
          </div>
        </div>
        <div class="detail-primary-actions">
          <button class="${isActive ? "btn-soft" : "btn-solid"}" id="btnDetailSwitch" ${state.busy ? "disabled" : ""}>
            ${isActive ? "Re-apply token" : "Switch account"}
          </button>
        </div>
      </div>

      <div class="detail-subactions">
        <div class="subaction-group">
          <button class="quiet-btn ${isRefreshing ? "is-spinning" : ""}" id="btnDetailRefresh" ${state.busy ? "disabled" : ""}>
            <svg viewBox="0 0 24 24" width="13" height="13" fill="none" stroke="currentColor" stroke-width="2">
              <path d="M21 12a9 9 0 1 1-2.64-6.36"/><polyline points="21 3 21 9 15 9"/>
            </svg>
            <span>${isRefreshing ? "Refreshing…" : "Refresh quota"}</span>
          </button>
          <button class="quiet-btn" id="btnDetailRename" ${state.busy ? "disabled" : ""}>Rename</button>
          <button class="quiet-btn danger" id="btnDetailDelete" ${state.busy ? "disabled" : ""}>Remove</button>
        </div>
        ${showBestHint ? `
          <button class="best-hint" id="btnDetailJumpBest" ${state.busy ? "disabled" : ""}>
            <span>${esc(bestHintLead)}</span>
            <strong>${esc(bestHintStrong)}</strong>
            <span>→</span>
          </button>` : ""}
      </div>

      <hr class="hairline" />

      ${quotaSectionsHtml}

      ${detailRows.length ? `
        <hr class="hairline" />
        <div class="section-block">
          <h2 class="section-title">Session details</h2>
          <dl class="kv-grid">
            ${detailRows.map(([k, v, isMono, tip]) => `<dt>${esc(k)}</dt><dd class="${isMono ? "mono" : ""}" ${tip ? `title="${esc(tip)}"` : ""}>${esc(v)}</dd>`).join("")}
          </dl>
        </div>` : ""}
    `;

    document.getElementById("btnDetailSwitch").onclick = () => doSwitch(acc.account_id);
    document.getElementById("btnDetailRefresh").onclick = () => doRefreshOne(acc.account_id);
    document.getElementById("btnDetailRename").onclick = () => doRename(acc.account_id);
    document.getElementById("btnDetailDelete").onclick = () => doDelete(acc.account_id);

    const copyEl = document.getElementById("btnCopyDetailEmail");
    if (copyEl) copyEl.onclick = () => copyText(acc.email, `Copied ${acc.email}`);

    const jumpEl = document.getElementById("btnDetailJumpBest");
    if (jumpEl && bestOther) {
      jumpEl.onclick = () => {
        state.selectedAccountId = bestOther.account_id;
        renderRoster();
        renderDetail();
      };
    }
  }

  function renderBackups() {
    const el = document.getElementById("backupsList");
    if (!state.backups.length) {
      el.innerHTML = `<p class="panel-desc">No encrypted backups yet. They are created automatically before switching accounts or signing out.</p>`;
      return;
    }
    el.innerHTML = state.backups.map((b) => `
      <div class="backup-row">
        <div>
          <div class="backup-name">${esc(b.name)}</div>
          <div class="backup-meta">
            ${esc(b.email || "(unknown email)")} · ${esc(b.reason || "switch")} · ${b.size_bytes} bytes · ${esc(b.created_at || "")}
          </div>
        </div>
        <button class="btn-soft" data-restore="${esc(b.path)}">Restore</button>
      </div>`).join("");

    el.querySelectorAll("button[data-restore]").forEach((btn) => {
      btn.onclick = () => doRestoreBackup(btn.getAttribute("data-restore"));
    });
  }

  function renderLog() {
    const el = document.getElementById("activityLog");
    if (!state.logs.length) {
      el.innerHTML = `<p class="panel-desc">No activity recorded yet.</p>`;
      return;
    }
    el.innerHTML = state.logs
      .map((l) => `<div class="log-line"><span class="log-ts">${esc(l.ts)}</span><span class="log-${l.kind}">${esc(l.msg)}</span></div>`)
      .join("");
  }

  // --- Actions ---
  async function doCapture() {
    setBusy(true);
    try {
      const res = await invoke("capture_current", { alias: "" });
      state.selectedAccountId = res.account.account_id;
      toast(`Saved '${friendlyDisplayName(res.account)}' to vault`, "ok");
      for (const w of res.warnings || []) addLog(`Notice: ${w}`, "info");
      await loadAll(true);
      setActivePanel("account");
    } catch (e) {
      toast(`Capture failed: ${e}`, "err");
    } finally {
      setBusy(false);
    }
  }

  async function doSwitch(accountId) {
    setBusy(true);
    try {
      const out = await invoke("switch_account", { accountId });
      state.selectedAccountId = out.account.account_id;
      toast(`Switched to '${friendlyDisplayName(out.account)}' (${out.write_result.backend_used})`, "ok");
      if (out.refreshed_token) addLog("Refreshed expired access_token prior to switch.", "info");
      if (out.restarted_app) addLog(out.restart_message, "ok");
      for (const w of out.warnings || []) addLog(`Notice: ${w}`, "info");
      await loadAll(true);
    } catch (e) {
      toast(`Switch failed: ${e}`, "err");
    } finally {
      setBusy(false);
    }
  }

  async function doSwitchBestQuota() {
    setBusy(true);
    try {
      const out = await invoke("switch_best_quota");
      state.selectedAccountId = out.account.account_id;
      toast(`Switched to '${friendlyDisplayName(out.account)}'`, "ok");
      await loadAll(true);
      setActivePanel("account");
    } catch (e) {
      const msg = String(e);
      toast(msg, msg.startsWith("Already using") ? "info" : "err");
    } finally {
      setBusy(false);
    }
  }

  async function doRefreshOne(accountId) {
    setBusy(true, { accountId });
    try {
      const res = await invoke("refresh_account", { accountId, forceTokenRefresh: false });
      const n = res.account.quota?.buckets?.length || 0;
      toast(`Refreshed '${friendlyDisplayName(res.account)}' (${n} limits)`, "ok");
      for (const w of res.warnings || []) addLog(`Notice: ${w}`, "info");
      await loadAll(true);
    } catch (e) {
      toast(`Refresh failed: ${e}`, "err");
    } finally {
      setBusy(false);
    }
  }

  async function doRefreshAll() {
    setBusy(true, { refreshAll: true });
    addLog("Refreshing quotas for all saved accounts…", "info");
    try {
      const lines = await invoke("refresh_all_accounts");
      for (const line of lines || []) addLog(line, line.startsWith("Failed") ? "err" : "ok");
      toast("All accounts refreshed.", "ok");
      await loadAll(true);
    } catch (e) {
      toast(`Refresh all failed: ${e}`, "err");
    } finally {
      setBusy(false);
    }
  }

  async function doRename(accountId) {
    const acc = state.status?.accounts.find((a) => a.account_id === accountId);
    if (!acc) return;
    const val = await openDialog({
      title: "Rename account",
      message: `Enter a label for ${acc.email || acc.alias}:`,
      inputValue: acc.alias,
      okText: "Save",
    });
    if (!val) return;
    try {
      await invoke("rename_account", { accountId, newAlias: val });
      toast(`Renamed to '${val}'`, "ok");
      await loadAll(true);
    } catch (e) {
      toast(`Rename failed: ${e}`, "err");
    }
  }

  async function doDelete(accountId) {
    const acc = state.status?.accounts.find((a) => a.account_id === accountId);
    if (!acc) return;
    const ok = await openDialog({
      title: "Remove from vault",
      message: `Remove '${friendlyDisplayName(acc)}' (${acc.email || acc.account_id}) from your local vault? Your Google account won't be affected.`,
      okText: "Remove",
      danger: true,
    });
    if (!ok) return;
    try {
      await invoke("delete_account", { accountId });
      toast(`Removed '${friendlyDisplayName(acc)}'`, "ok");
      await loadAll(true);
    } catch (e) {
      toast(`Remove failed: ${e}`, "err");
    }
  }

  async function doRestoreBackup(backupPath) {
    const ok = await openDialog({
      title: "Restore backup",
      message: "Write this backed-up session into Antigravity's active Windows Credential Manager store?",
      okText: "Restore",
    });
    if (!ok) return;
    setBusy(true);
    try {
      const res = await invoke("restore_backup", { backupPath });
      toast(`Restored ${res.backup_name} (${res.write_result.backend_used})`, "ok");
      await loadAll(true);
    } catch (e) {
      toast(`Restore failed: ${e}`, "err");
    } finally {
      setBusy(false);
    }
  }

  async function doRestartApp() {
    const ok = await openDialog({
      title: "Restart Antigravity",
      message: "Close Antigravity Desktop and relaunch it now?",
      okText: "Restart",
    });
    if (!ok) return;
    setBusy(true);
    try {
      const msg = await invoke("restart_antigravity_app");
      toast(msg, "ok");
      await loadAll(true);
    } catch (e) {
      toast(`Restart failed: ${e}`, "err");
    } finally {
      setBusy(false);
    }
  }

  async function doSignOut() {
    const ok = await openDialog({
      title: "Sign out active session",
      message: "Clear Antigravity's active credential from Windows Credential Manager (backed up first when auto-backup is enabled)?",
      okText: "Sign out",
      danger: true,
    });
    if (!ok) return;
    setBusy(true);
    try {
      const res = await invoke("sign_out_active");
      toast(res.cleared ? "Cleared active Antigravity session." : "No active session was present.", "ok");
      await loadAll(true);
    } catch (e) {
      toast(`Sign out failed: ${e}`, "err");
    } finally {
      setBusy(false);
    }
  }

  async function saveSettings() {
    const settings = {
      clear_plugin_scope: document.getElementById("setClearScope").checked,
      auto_backup_on_switch: document.getElementById("setAutoBackup").checked,
      restart_on_switch: document.getElementById("setRestartOnSwitch").checked,
      minimize_to_tray: document.getElementById("setMinimizeTray").checked,
    };
    try {
      await invoke("update_settings", { settings });
      if (state.status) state.status.settings = settings;
      addLog("Saved vault settings.", "info");
    } catch (e) {
      toast(`Failed saving settings: ${e}`, "err");
    }
  }

  // --- OAuth Add Account Modal ---
  function openAddModal() {
    document.getElementById("addAliasInput").value = "";
    document.getElementById("addWifInput").value = "";
    document.getElementById("addActivateChk").checked = false;
    document.getElementById("manualCodeInput").value = "";
    document.getElementById("oauthStartRow").classList.remove("hidden");
    document.getElementById("oauthWaitingBox").classList.add("hidden");
    state.activeOAuthUrl = "";
    document.getElementById("addModal").classList.remove("hidden");
  }

  async function closeAddModal() {
    document.getElementById("addModal").classList.add("hidden");
    if (state.activeOAuthUrl) {
      state.activeOAuthUrl = "";
      try { await invoke("cancel_oauth_login"); } catch (_) {}
    }
  }

  async function startOAuth(openBrowser) {
    const mode = state.selectedMode;
    const wifProvider = document.getElementById("addWifInput").value.trim();
    const alias = document.getElementById("addAliasInput").value.trim();
    const activate = document.getElementById("addActivateChk").checked;
    if (mode === "wif" && !wifProvider) {
      toast("Enter a WIF provider resource first.", "err");
      return;
    }
    try {
      const info = await invoke("start_oauth_login", {
        mode,
        alias,
        wifProvider,
        activate,
        openBrowser,
      });
      state.activeOAuthUrl = info.auth_url;
      document.getElementById("oauthUrlField").value = info.auth_url;
      document.getElementById("oauthWaitingText").textContent =
        `Listening on localhost:${info.callback_port} — complete sign-in in your browser…`;
      document.getElementById("oauthStartRow").classList.add("hidden");
      document.getElementById("oauthWaitingBox").classList.remove("hidden");
      if (!openBrowser) {
        await copyText(info.auth_url, "OAuth URL copied for Incognito.");
      }
    } catch (e) {
      toast(`Failed to start OAuth login: ${e}`, "err");
    }
  }

  async function submitManualCode() {
    const raw = document.getElementById("manualCodeInput").value.trim();
    if (!raw) return;
    try {
      await invoke("submit_oauth_manual_code", { codeOrUrl: raw });
      document.getElementById("oauthWaitingText").textContent = "Exchanging code & loading account…";
    } catch (e) {
      toast(`Manual code error: ${e}`, "err");
    }
  }

  // --- Wire UI Events ---
  document.getElementById("btnWinMin").onclick = () => appWindow.minimize();
  document.getElementById("btnWinMax").onclick = () => appWindow.toggleMaximize();
  document.getElementById("btnWinClose").onclick = () => appWindow.close();
  document.getElementById("btnThemeToggle").onclick = toggleTheme;

  document.querySelectorAll(".top-tab").forEach((btn) => {
    btn.onclick = () => setActivePanel(btn.dataset.panel);
  });

  document.querySelectorAll("#modeSegment .seg-btn").forEach((btn) => {
    btn.onclick = () => {
      document.querySelectorAll("#modeSegment .seg-btn").forEach((b) => b.classList.remove("active"));
      btn.classList.add("active");
      state.selectedMode = btn.dataset.mode;
      document.getElementById("wifFieldGroup").classList.toggle("hidden", state.selectedMode !== "wif");
    };
  });

  document.getElementById("btnAddAccount").onclick = openAddModal;
  document.getElementById("btnBestQuota").onclick = doSwitchBestQuota;
  document.getElementById("btnRefreshAll").onclick = doRefreshAll;
  document.getElementById("btnCaptureCurrent").onclick = doCapture;
  document.getElementById("btnSaveUnsaved").onclick = doCapture;
  document.getElementById("btnReloadStatus").onclick = () => loadAll(false);
  document.getElementById("btnSidebarRestart").onclick = doRestartApp;
  document.getElementById("btnRefreshBackups").onclick = () => loadAll(false);
  document.getElementById("btnSignOut").onclick = doSignOut;
  document.getElementById("btnClearLog").onclick = () => { state.logs = []; renderLog(); };

  document.getElementById("searchInput").oninput = renderRoster;
  document.getElementById("btnClearSearch").onclick = () => {
    const inp = document.getElementById("searchInput");
    inp.value = "";
    renderRoster();
    inp.focus();
  };
  document.getElementById("sortSelect").onchange = renderRoster;

  for (const id of ["setClearScope", "setAutoBackup", "setRestartOnSwitch", "setMinimizeTray"]) {
    document.getElementById(id).onchange = saveSettings;
  }

  const addModalBackdrop = document.getElementById("addModal");
  addModalBackdrop.onclick = (e) => { if (e.target === addModalBackdrop) closeAddModal(); };
  document.getElementById("btnCloseAddModal").onclick = closeAddModal;
  document.getElementById("btnCancelAddModal").onclick = closeAddModal;
  document.getElementById("btnOAuthOpenBrowser").onclick = () => startOAuth(true);
  document.getElementById("btnOAuthCopyOnly").onclick = () => startOAuth(false);
  document.getElementById("btnSubmitManualCode").onclick = submitManualCode;
  document.getElementById("btnCopyOAuthUrl").onclick = () => {
    if (state.activeOAuthUrl) copyText(state.activeOAuthUrl, "OAuth URL copied.");
  };
  document.getElementById("btnReopenOAuthUrl").onclick = async () => {
    if (state.activeOAuthUrl) {
      try { await invoke("open_url", { url: state.activeOAuthUrl }); } catch (e) { toast(`${e}`, "err"); }
    }
  };

  // --- Native Keyboard Navigation (↑/↓ roster, Ctrl+K search, Ctrl+R refresh, Alt+1..4) ---
  document.addEventListener("keydown", (e) => {
    const tag = (e.target && e.target.tagName) || "";
    const inField = tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT";
    const modalOpen = !addModalBackdrop.classList.contains("hidden")
      || !document.getElementById("dialogModal").classList.contains("hidden");

    if (!modalOpen && (e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k") {
      e.preventDefault();
      if (state.selectedPanel !== "account") setActivePanel("account");
      const inp = document.getElementById("searchInput");
      inp.focus();
      inp.select();
      return;
    }
    if (!inField && !modalOpen && e.key === "/") {
      e.preventDefault();
      if (state.selectedPanel !== "account") setActivePanel("account");
      document.getElementById("searchInput").focus();
      return;
    }
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "r") {
      e.preventDefault();
      if (!state.busy) doRefreshAll();
      return;
    }
    if (e.altKey && ["1", "2", "3", "4"].includes(e.key)) {
      e.preventDefault();
      const map = { "1": "account", "2": "backups", "3": "settings", "4": "activity" };
      setActivePanel(map[e.key]);
      return;
    }
    if (!inField && !modalOpen && state.selectedPanel === "account" && (e.key === "ArrowDown" || e.key === "ArrowUp")) {
      const list = getFilteredSortedAccounts();
      if (list.length > 0) {
        e.preventDefault();
        const curIdx = list.findIndex((a) => a.account_id === state.selectedAccountId);
        const delta = e.key === "ArrowDown" ? 1 : -1;
        const nextIdx = curIdx === -1 ? 0 : (curIdx + delta + list.length) % list.length;
        state.selectedAccountId = list[nextIdx].account_id;
        renderRoster();
        renderDetail();
      }
      return;
    }
    if (e.key === "Escape") {
      if (!document.getElementById("dialogModal").classList.contains("hidden")) return;
      if (!addModalBackdrop.classList.contains("hidden")) {
        closeAddModal();
        return;
      }
      const inp = document.getElementById("searchInput");
      if (inp.value) {
        inp.value = "";
        renderRoster();
      }
    }
  });

  // --- Backend Events ---
  listen("oauth:complete", async (event) => {
    const p = event.payload || {};
    state.activeOAuthUrl = "";
    document.getElementById("addModal").classList.add("hidden");
    if (p.account_id) state.selectedAccountId = p.account_id;
    toast(`Added '${p.alias || p.email || "account"}'${p.activated ? " and switched active session" : ""}`, "ok");
    for (const w of p.warnings || []) addLog(`Notice: ${w}`, "info");
    await loadAll(true);
    setActivePanel("account");
  });

  listen("oauth:error", (event) => {
    const msg = String(event.payload || "OAuth login failed");
    state.activeOAuthUrl = "";
    document.getElementById("oauthStartRow").classList.remove("hidden");
    document.getElementById("oauthWaitingBox").classList.add("hidden");
    if (!msg.toLowerCase().includes("canceled")) toast(msg, "err");
  });

  listen("state:changed", async (event) => {
    if (event.payload && event.payload.message) {
      toast(event.payload.message, event.payload.kind || "ok");
    }
    await loadAll(true);
  });

  applyTheme();

  // Startup load + auto-refresh if cached quotas lack Gemini 5h/weekly or are older than 10 minutes
  (async () => {
    await loadAll(false);
    const accs = state.status?.accounts || [];
    const nowMs = Date.now();
    const needsAutoRefresh = accs.some((a) => {
      const q = a.quota;
      if (!q || !Array.isArray(q.buckets) || q.buckets.length === 0) return true;
      const hasGemini = q.buckets.some((b) => bucketFamily(b) === "gemini");
      const hasGeminiWeekly = q.buckets.some((b) => bucketFamily(b) === "gemini" && bucketWindow(b) === "weekly");
      if (!hasGemini || !hasGeminiWeekly) return true;
      const ts = Date.parse(q.checked_at || "");
      return Number.isNaN(ts) || (nowMs - ts) > 10 * 60 * 1000;
    });
    if (needsAutoRefresh && !state.busy) {
      await doRefreshAll();
    }
  })();

  setInterval(() => {
    if (state.status) {
      renderRoster();
      if (state.selectedPanel === "account") renderDetail();
    }
  }, 30000);
})();
