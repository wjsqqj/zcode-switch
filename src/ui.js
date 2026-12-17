import { invoke } from "@tauri-apps/api/core";
import { ic } from "./icons.js";
import { t, has, errCode, stripErr } from "./i18n.js";
import { fmtDateTime, rangeOf, effectiveDetail } from "./claim-time.js";

document.addEventListener("contextmenu", (e) => e.preventDefault());

document.addEventListener("keydown", (e) => {
  if (e.key === "F12") e.preventDefault();
  if (e.ctrlKey && e.shiftKey && ["I", "i", "J", "j", "C", "c"].includes(e.key)) e.preventDefault();
  if (e.ctrlKey && ["u", "s"].includes(e.key.toLowerCase())) e.preventDefault();
});

export function esc(s) {
  return String(s).replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));
}

export function dismissSplash() {
  const el = document.getElementById("splash");
  if (!el) return;
  el.style.opacity = "0";
  setTimeout(() => el.remove(), 220);
}

export function toast(msg, kind = "ok", detail = "") {
  let zone = document.querySelector(".toast-zone");
  if (!zone) {
    zone = document.createElement("div");
    zone.className = "toast-zone";
    document.body.appendChild(zone);
  }
  const t = document.createElement("div");
  t.className = `toast ${kind}`;
  t.innerHTML = `<span class="t-ic">${ic(kind === "ok" ? "check" : "alert", 16)}</span>
    <span class="t-body">${esc(msg)}${detail ? `<span class="detail">${esc(detail)}</span>` : ""}</span>`;
  zone.appendChild(t);
  setTimeout(() => t.remove(), detail ? 5200 : 3200);
}

function runAttr(expr, event) {
  try {
    const open = expr.indexOf("(");
    if (open < 0 || !expr.trimEnd().endsWith(")")) return;
    let fn = window;
    for (const seg of expr.slice(0, open).trim().split(".")) fn = fn?.[seg];
    if (typeof fn !== "function") return;
    const src = expr.slice(open + 1, expr.trimEnd().length - 1).trim();
    const args = src
      ? src.split(/\s*,\s*/).map((a) => {
          if (a === "event") return event;
          const m = a.match(/^'([^']*)'$/);
          if (m) return m[1];
          return JSON.parse(a);
        })
      : [];
    fn(...args);
  } catch (e) {
    console.warn("attr handler error:", expr, e);
  }
}

export function installDelegation() {
  document.addEventListener("click", (e) => {
    const el = e.target.closest("[click]");
    if (!el) return;
    e.preventDefault();
    runAttr(el.getAttribute("click") || "", e);
  });
  document.addEventListener("keydown", (e) => {
    const el = e.target.closest("[keydown]");
    if (!el) return;
    runAttr(el.getAttribute("keydown") || "", e);
  });
  document.addEventListener("blur", (e) => {
    const el = e.target.closest("[blur]");
    if (!el) return;
    runAttr(el.getAttribute("blur") || "", e);
  }, true);
}

export function openConfirmModal(m) {
  document.querySelector(".cm-mask")?.remove();
  const kind = m.kind || "plain";
  const mask = document.createElement("div");
  mask.className = "cm-mask";
  mask.innerHTML = `
    <div class="cm-panel" role="alertdialog" aria-modal="true" aria-label="${esc(m.title)}">
      <div class="cm-strip ${kind}"></div>
      <div class="cm-head">
        <span class="cm-ic ${kind}">${ic(m.icon || "alert", 21)}</span>
        <div class="cm-title">${esc(m.title)}</div>
      </div>
      ${m.desc ? `<div class="cm-desc">${m.desc}</div>` : ""}
      <div class="cm-actions">
        <button class="btn-ghost cm-no">${esc(m.noLabel || t("common.cancel"))}</button>
        <button class="cm-yes ${kind}">${esc(m.yesLabel || t("common.confirm"))}</button>
      </div>
    </div>`;
  document.body.appendChild(mask);

  const panel = mask.querySelector(".cm-panel");
  const yes = mask.querySelector(".cm-yes");
  const no = mask.querySelector(".cm-no");
  const close = () => {
    document.removeEventListener("keydown", mask._key);
    mask.remove();
  };
  panel.addEventListener("click", (e) => e.stopPropagation());
  mask.addEventListener("click", close);
  no.addEventListener("click", close);
  yes.addEventListener("click", async () => {
    yes.disabled = true; no.disabled = true;
    try { await m.onYes?.(); } finally { close(); }
  });
  mask._key = (e) => {
    if (e.key === "Escape") close();
    if (e.key === "Enter" && e.target === document.body && !yes.disabled) yes.click();
  };
  document.addEventListener("keydown", mask._key);
  (m.focusNo || kind === "danger" ? no : yes).focus();
}

export function openPwModal(m) {
  document.querySelector(".pw-mask")?.remove();
  const isExport = m.mode === "export" || m.mode === "exportAll";
  const title = m.mode === "export" ? t("pw.exportTitle", { name: esc(m.name) })
    : m.mode === "exportAll" ? t("pw.exportAllTitle", { count: m.count })
    : t("pw.importTitle", { count: m.files.length });
  const sub = isExport
    ? t("pw.exportSub", { path: esc(m.path) })
    : t("pw.importSub", { files: m.files.map(([n]) => esc(n)).join(t("common.listSep")) });

  const mask = document.createElement("div");
  mask.className = "pw-mask";
  mask.innerHTML = `
    <div class="pw-panel">
      <div class="pw-title">${title}</div>
      <div class="pw-sub">${sub}</div>
      <input class="pw-input" type="password" id="pw1" placeholder="${isExport ? t("pw.setPw") : t("pw.pw")}" autocomplete="off">
      ${isExport ? `<input class="pw-input" type="password" id="pw2" placeholder="${t("pw.pwAgain")}" autocomplete="off">` : ""}
      <div class="pw-err"></div>
      <div class="pw-actions">
        <button class="btn-ghost pw-cancel">${t("common.cancel")}</button>
        <button class="btn-primary pw-go has-ic">${isExport ? ic("lock", 14) + " " + t("pw.encryptExport") : ic("lockOpen", 14) + " " + t("pw.decryptImport")}</button>
      </div>
    </div>`;
  document.body.appendChild(mask);

  const panel = mask.querySelector(".pw-panel");
  const errEl = mask.querySelector(".pw-err");
  const go = mask.querySelector(".pw-go");
  const input1 = mask.querySelector("#pw1");
  const input2 = mask.querySelector("#pw2");
  panel.addEventListener("click", (e) => e.stopPropagation());
  mask.addEventListener("click", () => mask.remove());
  mask.querySelectorAll(".pw-cancel").forEach((b) => b.addEventListener("click", () => mask.remove()));
  const key = (e) => {
    if (e.key === "Escape") mask.remove();
    if (e.key === "Enter") confirm();
  };
  [input1, input2].forEach((i) => i?.addEventListener("keydown", key));
  input1.focus();

  async function confirm() {
    const pw1 = input1?.value || "";
    const pw2 = input2?.value;
    if (pw1.length < 6) return (errEl.textContent = t("pw.errMinLen"));
    if (pw2 !== undefined && pw2 !== null && pw1 !== pw2) return (errEl.textContent = t("pw.errMismatch"));
    go.disabled = true;
    try {
      if (m.mode === "export") {
        const r = await invoke("export_finalize", { path: m.path, id: m.id, password: pw1 });
        toast(t("pw.exportedToast", { path: r.path }), "ok", t("pw.exportedToastDetail"));
        m.onDone?.(r);
      } else if (m.mode === "exportAll") {
        const r = await invoke("export_all_finalize", { path: m.path, password: pw1 });
        toast(t("pw.exportedAllToast", { count: r.count }), "ok", r.path);
        m.onDone?.(r);
      } else {
        let report = await invoke("import_sealed", { files: m.files, password: pw1 });
        if (m.preErrors?.length) {
          report.errors = [...m.preErrors, ...(report.errors || [])];
        }
        const wrongPw = (report.errors || []).some((e) => errCode(e) === "wrong_password" || String(e).includes("密码错误"));
        if (wrongPw) { errEl.textContent = t("pw.errWrong"); go.disabled = false; return; }
        m.onDone?.(report);
      }
      mask.remove();
    } catch (e) {
      errEl.textContent = stripErr(e);
      go.disabled = false;
    }
  }
  go.addEventListener("click", confirm);
}

/// 右下角活动弹窗（与全局居中 toast 区分）：可点击直达详情，8s 自动消失。
export function activityToast(text, onClick) {
  let zone = document.querySelector(".act-toast-zone");
  if (!zone) {
    zone = document.createElement("div");
    zone.className = "act-toast-zone";
    document.body.appendChild(zone);
  }
  const el = document.createElement("button");
  el.className = "act-toast";
  el.type = "button";
  el.textContent = text;
  const close = () => el.remove();
  el.addEventListener("click", () => { close(); onClick?.(); });
  zone.appendChild(el);
  setTimeout(close, 8000);
}

let closeActivityModal;

export function updateActivityModal(m) {
  const mask = document.querySelector(".act-mask");
  if (mask) renderActivityModal({ ...m, focusAccount: mask.dataset.focusAccount }, mask);
}

export function openActivityModal(m) {
  closeActivityModal?.();
  renderActivityModal(m);
}

function renderActivityModal(m, existing) {
  const allRows = m?.rows || [];
  const accountRows = m?.focusAccount ? allRows.filter((row) => row.accountId === m.focusAccount) : [];
  const rows = accountRows.length ? accountRows : allRows;
  const groups = [
    { k: "claimable", label: t("act.groupClaimable") },
    { k: "claimed", label: t("act.groupClaimed") },
    { k: "expired", label: t("act.groupExpired") },
  ];
  const fmt = (ms) => fmtDateTime(ms) || t("act.notProvided");
  const statusLabel = (s) => groups.find((g) => g.k === s)?.label || s;
  const ACT_RANGE_KEYS = {
    effective: "act.timeRange",
    pending: "act.pendingRange",
    estimated: "act.estimatedRange",
    activity: "act.activityRange",
  };
  // 「生效」只认 effectiveAt：startsAt 是活动开始，只能落到 activity 文案
  const timeText = (r) => {
    const g = rangeOf(r);
    const key = ACT_RANGE_KEYS[g.kind];
    if (!key) return "";
    const start = g.startMs === 0 ? t("act.effectiveNow") : fmt(g.startMs);
    return t(key, { start, end: g.endMs ? fmt(g.endMs) : t("act.notProvided") });
  };
  // 生效时间字段：字段值 / 预计+据活动说明 / 领取后确认
  const effectiveText = (r) => {
    const d = effectiveDetail(r);
    if (d.kind === "immediate") return t("act.effectiveNow");
    if (d.kind === "field") return fmt(d.at);
    if (d.kind === "copy") return t("act.effectiveFromCopy", { time: fmt(d.at) });
    return t("act.effectivePending");
  };
  const itemHtml = (r) => `
    <details class="act-item ${r.status}" data-key="${esc(r.key)}"${!existing && m?.focusAccount && r.accountId === m.focusAccount ? " open" : ""}>
      <summary>
        <span class="act-name">${esc(r.title || r.planId)}</span>
        <span class="act-acct">${esc(r.accountName)}</span>
        <span class="act-time${r.status === "claimable" ? " warn-line" : ""}">${esc(timeText(r))}</span>
      </summary>
      <div class="act-body">
        <div class="act-kv"><b>${t("act.status")}</b><span>${esc(statusLabel(r.status))}</span></div>
        <div class="act-kv"><b>${t("act.account")}</b><span>${esc(r.accountName)}</span></div>
        <div class="act-kv"><b>${t("act.startsAt")}</b><span>${esc(fmt(r.startsAt))}</span></div>
        <div class="act-kv"><b>${t("act.effectiveAt")}</b><span>${esc(effectiveText(r))}</span></div>
        <div class="act-kv"><b>${t("act.endsAt")}</b><span>${esc(fmt(r.endsAt))}</span></div>
        <div class="act-kv"><b>${t("act.campaign")}</b><span>${esc(r.campaignId || t("act.notProvided"))}</span></div>
        <div class="act-kv"><b>${t("act.plan")}</b><span>${esc(r.planId)}</span></div>
        <div class="act-kv"><b>${t("act.position")}</b><span>${esc(r.position ? (has(`act.pos.${r.position}`) ? t(`act.pos.${r.position}`) : r.position) : t("act.notProvided"))}</span></div>
        <div class="act-kv"><b>${t("act.rewards")}</b><span>${esc(r.grants?.length ? r.grants.join(" · ") : t("act.notProvided"))}</span></div>
        ${r.body ? `<div class="act-copy">${esc(r.body)}</div>` : `<div class="act-copy dim">${t("act.noMeta")}</div>`}
        ${r.buttons?.length ? `<div class="act-kv"><b>${t("act.actions")}</b><span>${esc(r.buttons.map((b) => `${b.kind}${b.planId ? ":" + b.planId : ""}`).join(" · "))}</span></div>` : ""}
        ${r.status === "claimable" ? `<div class="act-claim-row"><button class="btn-claim has-ic" click="actions.claim('${r.accountId}')">${ic("gift", 13)} ${t("btn.claim")}</button></div>` : ""}
      </div>
    </details>`;

  // 空态必须说明「为什么没有」：服务端未下发（无资格/已领取/版本被过滤）vs 本地无记录。
  // 版本快照由 main.js 传入（version_status 命令），这里只负责展示。
  const v = m?.version || null;
  const diagHtml = `
    <div class="act-empty act-diag">
      <div class="act-diag-head">${esc(t("act.empty"))}</div>
      ${v ? `<div class="act-diag-line">${esc(t("act.diagVersion", { reported: v.reported, latest: v.latest || t("act.notProvided") }))}</div>` : ""}
      ${v?.stale ? `<div class="act-diag-line">${esc(t("act.diagStale"))}</div>` : ""}
      ${v?.constantBehind ? `<div class="act-diag-line">${esc(t("act.diagBehind", { constant: v.clientConstant, latest: v.latest || t("act.notProvided") }))}</div>` : ""}
      ${m?.diag?.previewEmpty && m?.diag?.marketingEmpty ? `<div class="act-diag-line">${esc(t("act.diagEmptyChannels"))}</div>` : ""}
      ${m?.diag?.previewError ? `<div class="act-diag-line">${esc(t("act.diagPreviewError", { err: String(m.diag.previewError).slice(0, 120) }))}</div>` : ""}
      <div class="act-diag-line">${esc(t("act.diagWindow"))}</div>
      <div class="act-diag-line dim">${esc(t("act.diagClaimedElsewhere"))}</div>
    </div>`;
  const body = groups
    .map((g) => {
      const list = rows.filter((r) => r.status === g.k);
      if (!list.length) return "";
      return `<div class="act-group"><div class="act-group-head">${esc(g.label)} (${list.length})</div>${list.map(itemHtml).join("")}</div>`;
    })
    .join("") || diagHtml;

  if (existing) {
    const list = existing.querySelector(".act-list");
    const expanded = new Set([...list.querySelectorAll("details[open]")].map((el) => el.dataset.key));
    const scroll = list.scrollTop;
    list.innerHTML = body;
    for (const el of list.querySelectorAll("details")) el.open = expanded.has(el.dataset.key);
    list.scrollTop = scroll;
    existing.querySelector(".act-probe-status").textContent = m?.probeStatus || "";
    return;
  }

  const mask = document.createElement("div");
  mask.className = "act-mask";
  mask.dataset.focusAccount = m?.focusAccount || "";
  mask.innerHTML = `
    <div class="act-panel">
      <div class="act-title">${t("act.title")}</div>
      <div class="act-probe-status">${esc(m?.probeStatus || "")}</div>
      <div class="act-list">${body}</div>
      <div class="act-actions-row"><button class="btn-ghost act-close">${t("common.close")}</button></div>
    </div>`;
  document.body.appendChild(mask);
  const close = () => {
    mask.remove();
    document.removeEventListener("keydown", onKey);
    closeActivityModal = undefined;
  };
  closeActivityModal = close;
  const onKey = (e) => { if (e.key === "Escape") close(); };
  // 只在点击遮罩本身时关闭；**不能**在面板上 stopPropagation，
  // 否则面板内 click="actions.xxx()" 的按钮无法冒泡到 document 级事件委托（会点了没反应）。
  mask.addEventListener("click", (e) => {
    if (e.target === mask) close();
  });
  mask.querySelector(".act-close").addEventListener("click", close);
  document.addEventListener("keydown", onKey);
}

export function openProviderModal(m) {
  document.querySelector(".pv-mask")?.remove();
  const mask = document.createElement("div");
  mask.className = "pv-mask";
  const displayOf = (p) => has(`prov.${p.id}`) ? t(`prov.${p.id}`) : p.display;
  mask.innerHTML = `
    <div class="pv-panel">
      <div class="pv-title">${t("prov.title")}</div>
      <div class="pv-sub">${t("prov.sub")}</div>
      <div class="pv-list">
        ${(m.providers || []).map((p) => `
          <button class="pv-item" data-id="${esc(p.id)}">
            <span class="pv-name">${esc(displayOf(p))}</span>
            <span class="pv-arrow">→</span>
          </button>`).join("")}
      </div>
      <div class="pv-actions"><button class="btn-ghost pv-cancel">${t("common.cancel")}</button></div>
    </div>`;
  document.body.appendChild(mask);
  const onKey = (e) => { if (e.key === "Escape") close(); };
  const close = () => { mask.remove(); document.removeEventListener("keydown", onKey); };
  mask.querySelectorAll(".pv-item").forEach((b) => {
    b.addEventListener("click", () => { close(); m.onPick?.(b.dataset.id); });
  });
  mask.querySelector(".pv-cancel").addEventListener("click", close);
  document.addEventListener("keydown", onKey);
  const first = mask.querySelector(".pv-item");
  if (first) first.focus();
}
