// Dory's window. The Rust side answers POST /api/<command> and pushes events through dory().

import { api, base, button, el, icon, type IconName } from "./dom";
import { openPage, type Page } from "./settings";

interface Change { path: string; diff: string; added: number; removed: number }
interface Msg {
  role: "user" | "assistant" | "tool" | "note";
  content?: string; thinking?: string; memory?: boolean; files?: string[]; skill?: string;
  name?: string; args?: Record<string, unknown>; ok?: boolean; change?: Change | null; asking?: boolean;
  kind?: "error" | "info"; summary?: string;
}
type State = "idle" | "running" | "approval";
interface Info { id: string; title: string; updated: number; workspace: string | null; state: State }
interface Session {
  id: string; title: string; workspace: string | null; messages: Msg[]; state: State;
  status: string; since: number; context: number; live: Msg | null; tool: Msg | null; queue: string[]; unread: boolean;
}
interface DoryEvent extends Partial<Change> {
  chat: string; state?: State; user?: Msg; content?: string; thinking?: string; memory?: boolean; status?: string;
  tool?: string; args?: Record<string, unknown>; approve?: boolean; change?: Change | null; result?: string; ok?: boolean;
  step?: boolean; compacted?: string; context?: number; notice?: string; error?: string; stopped?: boolean;
}
interface Option { label: string; hint?: string; key?: string; run: () => void }

const $ = <T extends HTMLElement = HTMLElement>(id: string) => document.getElementById(id) as T;
const log = $("log"), input = $<HTMLTextAreaElement>("text"), title = $<HTMLInputElement>("title");
const sessions = new Map<string, Session>();
let listed: Info[] = [], skills: string[] = [], folder = "", mode = "ask", think = false;
let current: Session | null = null, attached: string[] = [], pane: "changes" | "files" | null = null, viewing: string | null = null;

document.querySelectorAll<HTMLElement>("[data-icon]").forEach(e => e.replaceWith(icon(e.dataset.icon as IconName)));

/** For actions whose failure the user must see but nothing else depends on. */
function act(work: Promise<unknown>) {
  work.catch((e: Error) => note(current, e.message, "error"));
}

// ------------------------------------------------------------ transcript

const LABELS: Record<string, string> = {
  list_directory: "一覧", read_file: "読み取り", search_files: "検索", write_file: "書き込み", edit_file: "編集", create_directory: "フォルダ作成",
  move: "移動", delete: "削除", read_skill: "スキル参照", design_search: "デザイン検索", harness_check: "確認",
  browser_navigate: "ページを開く", browser_markdown: "ページを読む", browser_snapshot: "ページを確認", browser_click: "クリック", browser_fill: "入力",
};
const label = (m: Msg) => LABELS[m.name ?? ""] ?? m.name ?? "";
const target = (m: Msg) => String(Object.values(m.args ?? {})[0] ?? "").slice(0, 160);

// shortcut: code, headings, bold and bullets only; add a Markdown library when tables or math matter.
function markdown(src: string): string {
  const safe = src.replace(/[&<>"]/g, c => `&#${c.charCodeAt(0)};`);
  return safe.split(/^[ \t]*```/m).map((part, i) => i % 2
    ? `<pre><code>${part.replace(/^.*\n?/, "")}</code></pre>`
    : part.replace(/^\n+|\n+$/g, "")
        .replace(/`([^`\n]+)`/g, "<code>$1</code>")
        .replace(/\*\*([^*\n]+)\*\*/g, "<b>$1</b>")
        .replace(/^#{1,6} (.*)\n*/gm, "<h3>$1</h3>")
        .replace(/^---+$\n*/gm, "<hr>")
        .replace(/^(\s*)[-*] /gm, "$1• ")).join("");
}

function counts(c: Change): Node[] {
  return [el("span", "plus", `+${c.added}`), el("span", "minus", `−${c.removed}`)];
}
function diffView(c: Change, pick?: (line: string) => void): HTMLElement {
  const box = el("div", "diff");
  for (const line of c.diff.split("\n").filter(l => !/^(---|\+\+\+|\\)/.test(l) && l !== "")) {
    const row = el("div", line[0] === "@" ? "hunk" : line[0] === "+" ? "add" : line[0] === "-" ? "del" : "", line);
    if (pick && line[0] !== "@") row.onclick = () => pick(line.slice(1).trim());
    box.append(row);
  }
  return box;
}

const nodes = new WeakMap<Msg, () => void>();
const dirty = new Set<Msg>();
function redraw(m: Msg) {
  if (!dirty.size) requestAnimationFrame(() => {
    const stick = log.scrollHeight - log.scrollTop - log.clientHeight < 80;
    dirty.forEach(d => nodes.get(d)?.());
    dirty.clear();
    if (stick) log.scrollTop = log.scrollHeight;
  });
  dirty.add(m);
}

function view(m: Msg): HTMLElement {
  if (m.role === "user") {
    const box = el("div", "msg user", m.content);
    if (m.files) box.append(el("div", "", ...m.files.map(f => el("span", "chip", f))));
    return el("div", "turn", box, m.skill && el("div", "note", `スキル: ${m.skill}`));
  }
  if (m.role === "note") {
    if (m.summary === undefined) return el("div", `note ${m.kind}`, m.content);
    return el("details", "note", el("summary", "", "ここまでの会話を要約しました"), el("div", "msg", m.summary));
  }
  if (m.role === "tool") {
    const box = el("details", "tool") as HTMLDetailsElement, head = el("summary"), body = el("div");
    box.append(head, body);
    const draw = () => {
      const done = m.content !== undefined;
      box.className = `tool ${m.asking ? "wait" : done && !m.ok ? "bad" : ""}`;
      head.replaceChildren(el("span", "state", m.asking ? "?" : !done ? "…" : m.ok ? "✓" : "✕"), el("b", "", label(m)), el("span", "", target(m)), ...(m.change ? counts(m.change) : []));
      if (box.open) fill();
    };
    const fill = () => {
      const args = Object.entries(m.args ?? {}).map(([k, v]) => `${k}: ${typeof v === "string" ? v : JSON.stringify(v)}`).join("\n");
      body.replaceChildren(m.change ? diffView(m.change) : el("pre", "", args || "引数なし"), el("pre", "", m.content ?? ""));
    };
    box.ontoggle = () => box.open && fill();
    nodes.set(m, draw);
    draw();
    return box;
  }
  const box = el("div", "msg"), thinking = el("details", "think"), body = el("div");
  thinking.append(el("summary", "", "思考過程"), el("div"));
  box.append(thinking, body, el("div", "note", m.memory && "登録済みの事実から回答"));
  const draw = () => {
    thinking.hidden = !m.thinking;
    thinking.lastElementChild!.textContent = m.thinking ?? "";
    body.innerHTML = markdown(m.content ?? "");
    body.querySelectorAll("pre").forEach(pre => pre.append(button("copy", () => act(navigator.clipboard.writeText(pre.firstElementChild!.textContent ?? "")), "コピー")));
    box.hidden = !(m.content || m.thinking);
  };
  nodes.set(m, draw);
  draw();
  return box;
}

const status = el("div");
status.id = "status";
function add(s: Session, m: Msg) {
  s.messages.push(m);
  if (s !== current) return;
  const stick = log.scrollHeight - log.scrollTop - log.clientHeight < 80 || m.role === "user";
  log.querySelector(".empty")?.remove();
  log.insertBefore(view(m), status);
  if (stick) log.scrollTop = log.scrollHeight;
}
function note(s: Session | null, content: string, kind: "error" | "info" = "info") {
  if (s) add(s, { role: "note", content, kind });
  else log.append(el("div", `note ${kind}`, content));
}

const EXAMPLES = ["このフォルダに何があるか教えて", "カフェのランディングページを index.html に作って", "https://example.com を開いて要点をまとめて"];
function drawLog() {
  log.replaceChildren(...(current?.messages.map(view) ?? []), status);
  if (!current) log.prepend(el("div", "empty", el("h1", "", "何をしますか？"), el("p", "", folder), ...EXAMPLES.map(t => button("", () => send(t), t))));
  log.scrollTop = log.scrollHeight;
}
function drawStatus() {
  const busy = current && current.state !== "idle";
  status.hidden = !busy || current!.state === "approval";
  if (busy) status.replaceChildren(el("span", "dot running"), `${current!.status || "考えています"}　${Math.round((Date.now() - current!.since) / 1000)}秒`);
}
setInterval(drawStatus, 1000);

// ------------------------------------------------------------ frame around the transcript

const MODES: [string, string, string][] = [["ask", "変更前に確認", "ファイルの変更ごとに確認します"], ["edits", "編集を自動許可", "削除とWeb操作だけ確認します"], ["plan", "計画のみ", "読むだけで、変更はしません"]];

function drawFrame() {
  const asking = current?.messages.findLast(m => m.asking);
  title.value = current?.title ?? "新しいセッション";
  title.disabled = !current;
    const here = current?.workspace ?? folder;
  $("folder").replaceChildren(icon("folder"), base(here) || here, icon("down"));
  $("folder").title = `作業フォルダ: ${here}`;
  let added = 0, removed = 0;
  for (const c of changes()) { added += c.added; removed += c.removed; }
  $("changes-open").hidden = !changes().length;
  $("changes-open").replaceChildren("変更", el("span", "plus", `+${added}`), el("span", "minus", `−${removed}`));
  $("mode").textContent = MODES.find(m => m[0] === mode)![1];
  $("mode").classList.toggle("on", mode !== "ask");
  const running = !!current && current.state !== "idle", stop = running && !input.value.trim();
  $("go").replaceChildren(icon(stop ? "stop" : "send"));
  $("go").ariaLabel = $("go").title = stop ? "停止 (Esc)" : running ? "次に送信 (Enter)" : "送信 (Enter)";
  const used = Math.round((current?.context ?? 0) * 100), ring = el("span", "ring");
  ring.style.setProperty("--p", String(used));
  if (used >= 70) ring.style.setProperty("--c", "var(--wait)");
  $("context").replaceChildren(...(used ? [ring, `${used}%`] : []));
  $("queue").replaceChildren(...(current?.queue ?? []).map(q => el("div", "", "次に送信:", el("span", "", q))));
  drawAsk(asking);
  drawStatus();
}

function drawAsk(m: Msg | undefined) {
  const box = $("ask"), waiting = !!m && current?.state === "approval";
  if (box.hidden === !waiting && (box as { msg?: Msg }).msg === m) return;
  (box as { msg?: Msg }).msg = m;
  box.hidden = !waiting;
  if (!waiting) return;
  const file = ["write_file", "edit_file", "create_directory", "move"].includes(m.name!);
  const args = Object.entries(m.args ?? {}).map(([k, v]) => `${k}: ${typeof v === "string" ? v : JSON.stringify(v)}`).join("\n");
  box.replaceChildren(
    el("p", "", `${label(m)}を許可しますか？　${m.change?.path ?? ""}`),
    m.change ? diffView(m.change) : el("pre", "", args),
    el("div", "row",
      button("solid", () => answer(true), "許可", el("kbd", "", "Ctrl Enter")),
      button("", () => answer(false), "拒否", el("kbd", "", "Ctrl Backspace")),
      file && button("", () => { setMode("edits"); answer(true); }, "以後の編集もすべて許可")));
}
function answer(ok: boolean) {
  if (current?.state === "approval") act(api("approve", { id: current.id, ok }));
  input.focus();
}
function setMode(next: string) {
  mode = next;
  act(api("mode", { mode }));
  drawFrame();
}
const nextMode = () => setMode(MODES[(MODES.findIndex(m => m[0] === mode) + 1) % MODES.length]![0]);

const stateNames = { idle: "", running: "実行中", approval: "承認待ち" };
function drawSessions() {
  const query = $<HTMLInputElement>("filter").value.toLowerCase(), groups = new Map<string, HTMLElement[]>();
  for (const info of listed.filter(i => (i.title + base(i.workspace ?? folder)).toLowerCase().includes(query))) {
    const s = sessions.get(info.id), state = s?.state ?? info.state;
    const dot = el("span", `dot ${state} ${s?.unread ? "unread" : ""}`);
    dot.title = stateNames[state] || (s?.unread ? "未読" : "");
    const open = button("open", () => act(show(info.id)), dot, el("span", "", info.title));
    open.title = info.title;
    const del = button("del", () => remove(info), icon("close"));
    del.ariaLabel = `「${info.title}」を削除`;
    const row = el("div", `session ${info.id === current?.id ? "on" : ""}`, open, del), group = base(info.workspace ?? folder);
    groups.set(group, [...groups.get(group) ?? [], row]);
  }
  document.querySelectorAll<HTMLElement>("#places button").forEach(b => b.classList.toggle("on", b.dataset.page === page));
  $("sessions").replaceChildren(...[...groups].flatMap(([name, rows]) => [el("h2", "", name), ...rows]));
}
async function refresh() {
  const state = await api<{ chats: Info[]; workspace: string; mode: string; skills: string[] }>("state");
  ({ chats: listed, workspace: folder, mode, skills } = state);
  drawSessions();
  drawFrame();
}
function remove(info: Info) {
  if (!confirm(`「${info.title}」を削除しますか？ 作業フォルダのファイルは残ります。`)) return;
  sessions.delete(info.id);
  if (current?.id === info.id) fresh();
  act(api("delete", { id: info.id }).then(refresh));
}

async function load(id: string): Promise<Session> {
  const known = sessions.get(id);
  if (known) return known;
  const c = await api<Session & { covered?: number; summary?: string }>("chat", { id });
  if (c.covered && c.summary) c.messages.splice(c.covered, 0, { role: "note", summary: c.summary });
  const s: Session = { ...c, id, context: c.context ?? 0, status: "", since: Date.now(), live: null, tool: null, queue: [], unread: false };
  sessions.set(id, s);
  return s;
}
async function show(id: string) {
  const s = await load(id);
  s.unread = false;
  switchTo(s);
}
function switchTo(s: Session | null) {
  current = s;
  page = null;
  $("page").hidden = true;
  attached = [];
  viewing = null;
  drawChips();
  drawLog();
  drawFrame();
  drawSessions();
  drawPane();
  input.focus();
}
const fresh = () => switchTo(null);

let page: Page | null = null;
function showPage(next: Page) {
  page = next;
  $("page").hidden = false;
  drawSessions();
  openPage($("page"), next, () => { switchTo(current); act(refresh()); });
}

/** Choosing another folder starts a new session there; a session keeps its own folder. */
function folderMenu() {
  const recent = [...new Set([folder, ...listed.map(i => i.workspace ?? folder)])].slice(0, 8);
  const go = (path: string) => act(api("set_workspace", { path }).then(() => { folder = path; fresh(); }));
  const options: Option[] = [
    ...recent.map(p => ({ label: base(p) || p, hint: p, run: () => go(p) })),
    { label: "別のフォルダを選ぶ", hint: "新しいセッションで開きます", run: pickFolder },
  ];
  input.focus();
  $("menu").hidden = false;
  menu.show(options);
}

// ------------------------------------------------------------ events from Rust

function receive(e: DoryEvent) {
  const s = sessions.get(e.chat);
  if (!s) return;
  const live = () => {
    if (!s.live) add(s, s.live = { role: "assistant", content: "", thinking: "" });
    return s.live!;
  };
  if (e.user) { s.queue.shift(); s.live = null; add(s, e.user); }
  if (e.status) s.status = e.status;
  if (e.thinking) { const m = live(); m.thinking += e.thinking; s.status = "考えています"; redraw(m); }
  if (e.content) { const m = live(); m.content += e.content; s.status = "書いています"; redraw(m); }
  if (e.memory) live().memory = true;
  if (e.tool) { s.live = null; add(s, s.tool = { role: "tool", name: e.tool, args: e.args }); }
  if (e.approve && s.tool) { s.tool.asking = true; s.tool.change = e.change; redraw(s.tool); }
  if (e.result !== undefined && s.tool) {
    Object.assign(s.tool, { content: e.result, ok: e.ok, change: e.change, asking: false });
    redraw(s.tool);
    s.tool = null;
    s.status = "考えています";
    if (s === current) drawPane();
  }
  if (e.step) s.live = null;
  if (e.context) s.context = e.context;
  if (e.compacted) add(s, { role: "note", summary: e.compacted });
  if (e.notice) note(s, e.notice);
  if (e.error) note(s, e.error, "error");
  if (e.stopped) note(s, "停止しました");
  if (e.state) {
    if (s.state === "idle") s.since = Date.now();
    s.state = e.state;
    if (e.state === "idle") { s.queue = []; s.live = null; s.status = ""; if (s !== current) s.unread = true; act(refresh()); }
    drawSessions();
  }
  // Tokens arrive about 40 times a second and change nothing outside the transcript.
  if (s === current && !e.content && !e.thinking) drawFrame();
}

// ------------------------------------------------------------ composer

async function send(raw: string) {
  const text = raw.trim();
  if (!text) return;
  const command = commands().find(c => c.label === text);
  if (command) return command.run();
  const mentioned = [...text.matchAll(/(?:^|\s)@(\S+)/g)].map(m => m[1]!).filter(p => paths.includes(p));
  const body = { id: current?.id, text, files: [...new Set([...attached, ...mentioned])], think };
  attached = [];
  drawChips();
  try {
    if (current) {
      current.queue.push(text);
      await api("send", body);
    } else {
      const from = current, id = await api<string>("send", body);
      const s: Session = { id, title: text.split("\n")[0]!.slice(0, 40), workspace: folder, messages: [], state: "running", status: "", since: Date.now(), context: 0, live: null, tool: null, queue: [text], unread: false };
      sessions.set(id, s);
      early.splice(0).forEach(receive);
      if (current === from) switchTo(s);
      await refresh();
    }
  } catch (e) {
    current?.queue.pop();
    note(current, (e as Error).message, "error");
  }
  drawFrame();
}
// A new session's first events can arrive before the reply that carries its id.
const early: DoryEvent[] = [];
Object.assign(window, { dory: (e: DoryEvent) => sessions.has(e.chat) ? receive(e) : early.push(e) });

function submit() {
  const text = input.value;
  if (!text.trim()) {
    if (current && current.state !== "idle") stop();
    return;
  }
  input.value = "";
  closeMenu();
  act(send(text));
}
const stop = () => { if (current && current.state !== "idle") act(api("stop", { id: current.id })); };

function drawChips() {
  $("chips").replaceChildren(...attached.map(f => {
    const drop = button("", () => { attached = attached.filter(a => a !== f); drawChips(); }, "×");
    drop.ariaLabel = `${f} を外す`;
    return el("span", "chip", f, drop);
  }));
}
async function upload(files: Iterable<File>) {
  for (const f of files) {
    const chip = el("span", "chip", `${f.name} を追加しています`);
    $("chips").append(chip);
    try {
      if (f.size > 50e6) throw new Error("上限は50MBです");
      attached.push(await api<string>(`upload?${current?.id ?? ""}/${encodeURIComponent(f.name)}`, f));
      drawChips();
    } catch (e) {
      chip.className = "chip error";
      chip.textContent = `${f.name}: ${(e as Error).message}`;
    }
  }
}

function commands(): Option[] {
  return [
    { label: "/new", hint: "新しいセッション", key: "Ctrl N", run: fresh },
    { label: "/compact", hint: "ここまでの会話を要約して文脈を空ける", run: () => current && act(api("compact", { id: current.id })) },
    ...MODES.map(([id, name, hint]) => ({ label: `/${id}`, hint: `${name}: ${hint}`, run: () => setMode(id) })),
    { label: "/diff", hint: "変更を見る", key: "Ctrl Shift D", run: () => openPane("changes") },
    { label: "/files", hint: "ファイルを見る", key: "Ctrl Shift E", run: () => openPane("files") },
    { label: "/folder", hint: "作業フォルダを変更（新しいセッションから有効）", run: pickFolder },
    { label: "/skills", hint: "スキルを管理", run: () => showPage("skills") },
    { label: "/mcp", hint: "MCPサーバーを管理", run: () => showPage("mcp") },
    { label: "/rules", hint: "指示と事実を編集", run: () => showPage("rules") },
    { label: "/settings", hint: "設定", key: "Ctrl ,", run: () => showPage("settings") },
    { label: "/keys", hint: "ショートカット一覧", key: "Ctrl /", run: showKeys },
  ];
}
function pickFolder() {
  act(api<string>("pick_workspace").then(p => { if (p !== folder) { folder = p; fresh(); } }));
}

/** Best matches first: a name that starts with the query, then one containing it, then its letters in order. */
function search(options: Option[], query: string, limit: number): Option[] {
  const q = query.toLowerCase();
  const score = (o: Option) => {
    const text = `${o.label} ${o.hint ?? ""}`.toLowerCase(), name = base(o.label).toLowerCase();
    if (!q || name.startsWith(q) || o.label.toLowerCase().startsWith(q)) return 0;
    if (text.includes(q)) return 1;
    let at = -1;
    return [...q].every(c => (at = text.indexOf(c, at + 1)) >= 0) ? 2 : 3;
  };
  return options.map(o => ({ o, s: score(o) })).filter(x => x.s < 3).sort((a, b) => a.s - b.s).slice(0, limit).map(x => x.o);
}
/** A keyboard-driven list, shared by the composer menu and the palette. */
class List {
  options: Option[] = [];
  at = 0;
  constructor(readonly box: HTMLElement, readonly close: () => void) {}
  show(options: Option[]) { this.options = options; this.at = 0; this.draw(); }
  draw() {
    this.box.replaceChildren(...this.options.map((o, i) => {
      const row = el("div", `option ${i === this.at ? "on" : ""}`, el("span", "", o.label), o.hint && el("small", "", o.hint), o.key && el("kbd", "", o.key));
      row.role = "option";
      row.ariaSelected = String(i === this.at);
      row.onmousedown = e => { e.preventDefault(); this.choose(i); };
      return row;
    }));
    this.box.children[this.at]?.scrollIntoView({ block: "nearest" });
  }
  choose(i = this.at) { const o = this.options[i]; this.close(); o?.run(); }
  /** True when the key was used. */
  key(e: KeyboardEvent): boolean {
    if (!this.options.length) return false;
    if (e.key === "ArrowDown" || e.key === "ArrowUp") { this.at = (this.at + (e.key === "ArrowDown" ? 1 : -1) + this.options.length) % this.options.length; this.draw(); }
    else if (e.key === "Enter" || e.key === "Tab") this.choose();
    else return false;
    e.preventDefault();
    return true;
  }
}

let paths: string[] = [];
const menu = new List($("menu"), closeMenu);
function closeMenu() { $("menu").hidden = true; menu.options = []; }
async function suggest() {
  const before = input.value.slice(0, input.selectionStart), word = /(?:^|\s)([@/])(\S*)$/.exec(before);
  if (!word || (word[1] === "/" && before.trim() !== before.trim().split(/\s/)[0])) return closeMenu();
  const query = word[2]!;
  const insert = (text: string) => {
    input.setRangeText(text + " ", input.selectionStart - query.length - 1, input.selectionStart, "end");
    input.focus();
  };
  let options: Option[];
  if (word[1] === "@") {
    if (!query) paths = await api<string[]>("files", { id: current?.id });
    options = search(paths.map(p => ({ label: p, run: () => insert("@" + p) })), query, 30);
  } else {
    const own = commands().map(c => ({ ...c, run: () => { input.value = ""; c.run(); } }));
    options = search([...own, ...skills.map(s => ({ label: "/" + s, hint: "スキルを指定して依頼", run: () => insert("/" + s) }))], "/" + query, 40);
  }
  if (!options.length || !input.value) return closeMenu();
  $("menu").hidden = false;
  menu.show(options);
}

// ------------------------------------------------------------ right pane

const changes = () => (current?.messages ?? []).filter(m => m.role === "tool" && m.ok && m.change).map(m => m.change!);
function openPane(next: typeof pane) {
  pane = pane === next ? null : next;
  viewing = null;
  drawPane();
}
function quote(path: string, line: string) {
  input.value += `${input.value && !input.value.endsWith("\n") ? "\n" : ""}${path} の「${line}」について: `;
  input.focus();
}
function drawPane() {
  $("pane").hidden = !pane;
  if (!pane) return;
  $("tab-changes").ariaSelected = String(pane === "changes");
  $("tab-files").ariaSelected = String(pane === "files");
  const body = $("pane-body");
  if (pane === "changes") {
    const all = changes();
    body.replaceChildren(...(all.length
      ? all.flatMap(c => [el("div", "filehead", el("b", "", c.path), ...counts(c), el("span", "grow"), button("quiet", () => { pane = "files"; act(openFile(c.path)); }, "開く")), diffView(c, line => quote(c.path, line))])
      : [el("div", "blank", "このセッションで変更したファイルが、ここに差分で並びます。行をクリックすると、その行について依頼できます。")]));
  } else if (!viewing) {
    const tree = el("div", "tree");
    body.replaceChildren(tree);
    act(branch(tree, ""));
  }
}
async function branch(into: HTMLElement, path: string) {
  const entries = await api<[string, boolean, number][]>("entries", { id: current?.id, path: path || "." });
  into.replaceChildren(...entries.flatMap(([name, isFolder]) => {
    const full = path ? `${path}/${name}` : name;
    if (!isFolder) return [button("", () => act(openFile(full)), icon("file"), el("span", "", name))];
    const inside = el("div");
    inside.hidden = true;
    const row = button("", () => {
      inside.hidden = !inside.hidden;
      row.firstElementChild!.replaceWith(icon(inside.hidden ? "right" : "down"));
      if (!inside.hidden) act(branch(inside, full));
    }, icon("right"), el("span", "", name));
    return [row, inside];
  }));
  if (!entries.length) into.replaceChildren(el("span", "quiet", "空のフォルダ"));
}
async function openFile(path: string, preview = /\.html?$/i.test(path)) {
  const text = await api<string>("read", { id: current?.id, path });
  viewing = path;
  drawPane();
  const isPage = /\.html?$/i.test(path);
  let content: HTMLElement = el("pre", "source", text);
  if (isPage && preview) {
    const frame = el("iframe") as HTMLIFrameElement; // sandboxed: scripts, forms and navigation are off
    frame.setAttribute("sandbox", "");
    frame.title = path;
    frame.srcdoc = text;
    content = frame;
  }
  $("pane-body").replaceChildren(el("div", "filehead",
    button("quiet", () => { viewing = null; drawPane(); }, "戻る"), el("b", "", path), el("span", "grow"),
    isPage && button("quiet", () => act(openFile(path, !preview)), preview ? "ソース" : "プレビュー"),
    button("quiet", () => { if (!attached.includes(path)) attached.push(path); drawChips(); input.focus(); }, "依頼に追加")), content);
}
$("grip").onpointerdown = e => {
  $("grip").setPointerCapture(e.pointerId);
  $("grip").onpointermove = m => document.documentElement.style.setProperty("--pane", `${Math.max(280, innerWidth - m.clientX)}px`);
  $("grip").onpointerup = () => { $("grip").onpointermove = null; };
};

// ------------------------------------------------------------ palette and keys

const palette = $<HTMLDialogElement>("palette"), paletteInput = $<HTMLInputElement>("palette-input");
const found = new List($("palette-list"), () => palette.close());
function fillPalette() {
  const all: Option[] = [
    ...commands().map(c => ({ ...c, label: c.hint!, hint: c.label })),
    ...listed.map(i => ({ label: i.title, hint: `セッション　${base(i.workspace ?? folder)}`, run: () => act(show(i.id)) })),
    ...paths.map(p => ({ label: p, hint: "ファイル", run: () => { pane = "files"; act(openFile(p)); } })),
  ];
  found.show(search(all, paletteInput.value, 40));
}
function openPalette() {
  paletteInput.value = "";
  palette.showModal();
  fillPalette();
  act(api<string[]>("files", { id: current?.id }).then(p => { paths = p; fillPalette(); }));
}
const KEYS: [string, string][] = [
  ["コマンドパレット", "Ctrl K"], ["新しいセッション", "Ctrl N"], ["前・次のセッション", "Ctrl ↑ ↓"], ["権限モードを切り替え", "Ctrl Shift M"], ["許可 / 拒否", "Ctrl Enter / Backspace"],
  ["停止", "Esc"], ["変更を見る", "Ctrl Shift D"], ["ファイルを見る", "Ctrl Shift E"], ["サイドバー", "Ctrl B"], ["設定", "Ctrl ,"], ["改行", "Shift Enter"],
];
function showKeys() {
  $("keys").replaceChildren(el("h2", "", "ショートカット"), ...KEYS.map(([name, key]) => el("div", "", name, el("kbd", "", key))));
  $<HTMLDialogElement>("keys").showModal();
}
function step(by: number) {
  const at = listed.findIndex(i => i.id === current?.id), next = listed[at + by] ?? null;
  if (next) act(show(next.id));
}

const shortcuts: Record<string, () => void> = {
  "ctrl+k": openPalette, "ctrl+n": fresh, "ctrl+b": () => document.body.classList.toggle("no-side"), "ctrl+/": showKeys, "ctrl+,": () => showPage("settings"), "ctrl+shift+m": nextMode,
  "ctrl+shift+d": () => openPane("changes"), "ctrl+shift+e": () => openPane("files"), "ctrl+arrowup": () => step(-1), "ctrl+arrowdown": () => step(1),
  // browser functions that make no sense here (a reload would lose the live transcript)
  "ctrl+r": () => {}, "ctrl+shift+r": () => {}, "f5": () => {}, "ctrl+p": () => {}, "ctrl+f5": () => {}, "ctrl+s": () => {},
};
document.addEventListener("keydown", e => {
  if (e.isComposing) return;
  const key = `${e.ctrlKey ? "ctrl+" : ""}${e.shiftKey ? "shift+" : ""}${e.key.toLowerCase()}`;
  const deciding = current?.state === "approval" && !document.querySelector("dialog[open]");
  if (deciding && key === "ctrl+enter") { e.preventDefault(); return answer(true); }
  if (deciding && key === "ctrl+backspace" && !input.value) { e.preventDefault(); return answer(false); }
  const run = shortcuts[key];
  if (run) { e.preventDefault(); if (!document.querySelector("dialog[open]")) run(); }
  else if (key === "escape" && !document.querySelector("dialog[open]")) { if ($("menu").hidden) stop(); else closeMenu(); }
});

input.onkeydown = e => {
  // isComposing: Enter that confirms a Japanese IME conversion must not send.
  if (e.isComposing || (!$("menu").hidden && menu.key(e))) return;
  if (e.key === "Enter" && !e.shiftKey && !e.ctrlKey) { e.preventDefault(); submit(); }
};
input.oninput = () => { drawFrame(); act(suggest()); };
input.onblur = closeMenu;
$("composer").onsubmit = e => { e.preventDefault(); submit(); };
$("new").onclick = fresh;
$("folder").onmousedown = e => { e.preventDefault(); if ($("menu").hidden) folderMenu(); else closeMenu(); };
$("folder").onclick = e => { if (!e.detail) folderMenu(); }; // keyboard
$("browse").onclick = () => openPane("files");
document.querySelectorAll<HTMLElement>("#places button").forEach(b => b.onclick = () => showPage(b.dataset.page as Page));
$("filter").oninput = drawSessions;
$("mode").onclick = nextMode;
$("think").onclick = () => { think = !think; $("think").ariaPressed = String(think); };
$("attach").onclick = () => $("picker").click();
$<HTMLInputElement>("picker").onchange = async e => { const p = e.target as HTMLInputElement; await upload([...p.files ?? []]); p.value = ""; };
$("toggle-side").onclick = shortcuts["ctrl+b"]!;
$("toggle-pane").onclick = () => openPane(pane ?? (changes().length ? "changes" : "files"));
$("changes-open").onclick = () => openPane("changes");
$("close-pane").onclick = () => { pane = null; drawPane(); };
$("tab-changes").onclick = () => { pane = "changes"; viewing = null; drawPane(); };
$("tab-files").onclick = () => { pane = "files"; viewing = null; drawPane(); };
$("reveal").onclick = () => act(api("reveal", { id: current?.id }));
$("palette-open").onclick = openPalette;
paletteInput.oninput = fillPalette;
paletteInput.onkeydown = e => { if (!e.isComposing) found.key(e); };
palette.onclick = e => { if (e.target === palette) palette.close(); };
title.onchange = () => {
  if (!current || !title.value.trim()) return drawFrame();
  current.title = title.value.trim();
  act(api("rename", { id: current.id, title: current.title }).then(refresh));
};
title.onkeydown = e => { if (e.key === "Enter" && !e.isComposing) { title.blur(); input.focus(); } };
document.ondragover = e => { e.preventDefault(); document.body.classList.add("drop"); };
document.ondragleave = () => document.body.classList.remove("drop");
document.ondrop = e => { e.preventDefault(); document.body.classList.remove("drop"); act(upload([...e.dataTransfer?.files ?? []])); };

fresh();
act(refresh().then(() => { if (!current) drawLog(); }));
