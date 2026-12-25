// Pages opened from the left: skills, MCP servers, instructions and facts, settings.
import { api, button, el, icon, type Child, type IconName } from "./dom";

export type Page = "skills" | "mcp" | "rules" | "settings";
interface Skill { name: string; when: string; enabled: boolean; installed: boolean; description: string }
interface Server { name: string; command: string; enabled: boolean; error?: string; tools: { name: string; description?: string; mode: "auto" | "ask" | "off" }[] }
interface Settings { model: string; model_found: boolean; engine_found: boolean; n_ctx: number; idle_minutes: number; version: string; root: string }

const TITLES: Record<Page, [string, string]> = {
  skills: ["スキル", "依頼が条件に合うと、上から順に見て最初の1件だけを使います。"],
  mcp: ["MCPサーバー", "外部ツールをつなぎます。サーバーはこのPC上で、あなたの権限で動きます。"],
  rules: ["指示と事実", "モデルに毎回渡す指示と、そのまま答えさせたい事実です。"],
  settings: ["設定", ""],
};

const theme = () => localStorage.getItem("theme") ?? "auto";
function applyTheme() { document.documentElement.dataset.theme = theme(); }
applyTheme();

let opened = 0;
export function openPage(box: HTMLElement, page: Page, close: () => void) {
  const mine = ++opened, body = el("div"), message = el("p", "error");
  message.setAttribute("role", "alert");
  const back = button("icon", close, icon("back"));
  back.ariaLabel = back.title = "セッションに戻る";
  box.replaceChildren(el("div", "pagehead", back, el("h1", "", TITLES[page][0])), el("p", "lead", TITLES[page][1]), message, body);
  /** Run a change, show its error here, then draw the page from what was really stored. */
  const change = async (work?: Promise<unknown>) => {
    message.textContent = "";
    let failed = "";
    try { await work; } catch (e) { failed = (e as Error).message; }
    try {
      const nodes = await PAGES[page](change);
      if (mine === opened) body.replaceChildren(...nodes);
    } catch (e) { failed ||= (e as Error).message; }
    if (mine === opened) message.textContent = failed;
  };
  body.append(el("p", "lead", "読み込んでいます"));
  change();
}
type Do = (work?: Promise<unknown>) => void;

function toggle(on: boolean, name: string, run: (on: boolean) => void): HTMLInputElement {
  const box = el("input", "switch") as HTMLInputElement;
  box.type = "checkbox";
  box.checked = on;
  box.ariaLabel = name;
  box.onchange = () => run(box.checked);
  return box;
}
function choice<T extends string | number>(value: T, options: [T, string][], name: string, run: (value: T) => void): HTMLSelectElement {
  const box = el("select", "", ...options.map(([v, label]) => {
    const option = el("option", "", label) as HTMLOptionElement;
    option.value = String(v);
    option.selected = v === value;
    return option;
  })) as HTMLSelectElement;
  box.ariaLabel = name;
  box.onchange = () => run(options[box.selectedIndex]![0]);
  return box;
}
const row = (title: string, hint: string, ...controls: Child[]) => el("div", "row wrap", el("div", "", el("b", "", title), el("small", "", hint)), ...controls);

/** An editor that keeps what was typed when saving fails. */
function editor(name: string, content: string, label: string, code = false): HTMLElement {
  const field = el("textarea", `field ${code ? "code" : ""}`) as HTMLTextAreaElement, state = el("span", "quiet");
  field.value = content;
  field.spellcheck = false;
  field.ariaLabel = label;
  field.oninput = () => { state.className = "quiet"; state.textContent = "未保存の変更があります"; };
  const save = button("solid", async () => {
    try {
      await api("save_document", { name, content: field.value });
      state.className = "quiet";
      state.textContent = "保存しました";
    } catch (e) {
      state.className = "error";
      state.textContent = (e as Error).message;
    }
  }, "保存");
  return el("div", "", field, el("div", "actions", save, state));
}

let expanded = "";
async function skillsPage(change: Do): Promise<Node[]> {
  const all = await api<Skill[]>("skills");
  const save = (next: Skill[]) => change(api("save_skills", { skills: next }));
  const swap = (a: number, b: number) => { const next = [...all]; [next[a], next[b]] = [next[b]!, next[a]!]; save(next); };
  const rows = all.map((s, i) => {
    const move = (by: number, name: IconName, label: string) => {
      const b = button("icon", () => swap(i, i + by), icon(name));
      b.disabled = !all[i + by];
      b.style.opacity = b.disabled ? "0.25" : "";
      b.ariaLabel = b.title = `${s.name} の優先度を${label}`;
      return b;
    };
    const edit = button("quiet", () => { expanded = expanded === s.name ? "" : s.name; change(); }, "条件");
    edit.ariaExpanded = String(expanded === s.name);
    const line = el("div", `row ${s.enabled ? "" : "off"}`, el("span", "rank", String(i + 1)),
      el("div", "", el("b", "", s.name), el("small", "", s.installed ? s.description : "SKILL.md が見つかりません")),
      edit, el("span", "icons", move(-1, "up", "上げる"), move(1, "down", "下げる")),
      toggle(s.enabled, `${s.name} を使う`, enabled => { if (!s.when) expanded = s.name; save(all.map(o => o === s ? { ...s, enabled } : o)); }));
    if (expanded !== s.name) return line;
    const when = el("input", "field code") as HTMLInputElement;
    when.value = s.when;
    when.spellcheck = false;
    when.id = "when";
    when.onkeydown = e => { if (e.key === "Enter" && !e.isComposing) apply(); };
    // Writing a first condition is what a newly added skill waits for, so it also switches the skill on.
    const apply = () => save(all.map(o => o === s ? { ...s, when: when.value, enabled: s.enabled || (!s.when && !!when.value.trim()) } : o));
    const label = el("label", "", "使用条件（正規表現。| で区切ると「どれか」、大文字と小文字は区別しません）") as HTMLLabelElement;
    label.htmlFor = "when";
    return el("div", "", line, el("div", "detail", label, when, el("div", "actions",
      button("solid", apply, "条件を保存"), button("boxed", () => change(api("open_skill", { name: s.name })), "フォルダを開く"),
      button("boxed", () => { if (confirm(`${s.name} を外しますか？ フォルダはごみ箱に移ります。`)) change(api("remove_skill", { name: s.name })); }, icon("trash"), "外す"))));
  });
  const probe = el("input", "field") as HTMLInputElement, answer = el("span", "quiet", "依頼文を入れると、どのスキルが選ばれるか分かります");
  probe.placeholder = "例: カフェのランディングページを作って";
  probe.ariaLabel = "条件を試す";
  probe.oninput = async () => {
    const text = probe.value, name = text && await api<string | null>("test_skill", { text });
    if (text === probe.value) answer.textContent = !text ? "" : name ? `→ ${name}` : "→ スキルなし";
  };
  const add = button("boxed", () => change(api<string | null>("add_skill").then(n => { if (n) expanded = n; })), icon("plus"), "フォルダから追加");
  return [el("div", "rows", ...rows), el("div", "actions", add, el("span", "quiet", "追加したスキルは、条件を書くまで使いません。中身を確かめてから追加してください。")),
    el("h2", "", "条件を試す"), probe, el("div", "actions", answer)];
}

async function mcpPage(change: Do): Promise<Node[]> {
  const [servers, source] = await Promise.all([api<Server[]>("servers"), api<string>("document", { name: "mcp" })]);
  /** Edit one server's entry in mcp.json and keep everything else in the file. */
  const update = (name: string, edit: (config: Record<string, any>) => void) => {
    const parsed = JSON.parse(source);
    edit(parsed.mcpServers[name]);
    change(api("save_document", { name: "mcp", content: JSON.stringify(parsed, null, 2) + "\n" }));
  };
  const cards = servers.flatMap(s => [
    el("h2", "", s.name),
    el("div", "rows", row(s.enabled ? s.error ? "起動できません" : "接続しています" : "使っていません", s.error ?? s.command,
      toggle(s.enabled, `${s.name} を使う`, on => update(s.name, c => { if (on) delete c.disabled; else c.disabled = true; }))),
      ...s.tools.map(t => el("div", "row", el("div", "", el("b", "", t.name), el("small", "", t.description ?? "")),
        choice(t.mode, [["ask", "毎回確認"], ["auto", "確認しない"], ["off", "使わない"]], `${t.name} の扱い`, mode => update(s.name, c => {
          for (const [key, value] of [["autoApprove", "auto"], ["disabledTools", "off"]] as const) {
            const others = (c[key] ?? []).filter((n: string) => n !== t.name);
            c[key] = mode === value ? [...others, t.name] : others;
          }
        }))))),
  ]);
  const edit = editor("mcp", source, "mcp.json", true);
  return [...cards, el("h2", "", "mcp.json"), el("p", "lead", "サーバーの追加はここに書きます。Claude Desktop と同じ形式です。"), edit, el("div", "actions", button("boxed", () => change(), "接続し直して表示を更新"))];
}

async function rulesPage(): Promise<Node[]> {
  const [agent, facts] = await Promise.all(["agent", "facts"].map(name => api<string>("document", { name })));
  return [
    el("h2", "", "指示（AGENT.md）"), el("p", "lead", "毎回の依頼に付きます。長いほど会話に使える文脈が減ります。作業フォルダに AGENT.md を置くと、その内容も加わります。"), editor("agent", agent!, "指示"),
    el("h2", "", "事実"), el("p", "lead", "1行に1つ「質問 ||| 回答」と書きます。質問が一致したときは、必ずこの回答を返します。"), editor("facts", facts!, "事実", true)];
}

async function settingsPage(change: Do): Promise<Node[]> {
  const s = await api<Settings>("settings"), save = (body: object) => change(api("save_settings", body));
  return [
    el("h2", "", "モデル"),
    el("div", "rows",
      row("モデルファイル", s.model ? s.model_found ? s.model : `見つかりません: ${s.model}` : "選ばれていません。Dory2.0 の GGUF を選んでください", button("boxed", () => save({ pick_model: true }), "選ぶ")),
      !s.engine_found && row("推論エンジン", "bin\\dory_engine.dll がありません。README の手順でビルドしてください"),
      row("文脈の長さ", "長いほど多くを覚えていられますが、GPUメモリを使います", choice(s.n_ctx, [[8192, "8K"], [16384, "16K（標準）"], [32768, "32K"]], "文脈の長さ", n_ctx => save({ n_ctx }))),
      row("使わないときにメモリを返す", "モデルを終了し、次の依頼で数秒かけて読み込み直します", choice(s.idle_minutes, [[1, "1分後"], [5, "5分後（標準）"], [15, "15分後"], [60, "1時間後"], [0, "返さない"]], "メモリを返すまでの時間", idle_minutes => save({ idle_minutes })))),
    el("h2", "", "表示"),
    el("div", "rows", row("テーマ", "", choice(theme(), [["auto", "Windowsに合わせる"], ["light", "ライト"], ["dark", "ダーク"]], "テーマ", t => { localStorage.setItem("theme", t); applyTheme(); }))),
    el("h2", "", "このアプリ"),
    el("div", "rows", row(`Dory ${s.version}`, s.root)),
  ];
}

const PAGES: Record<Page, (change: Do) => Promise<Node[]>> = { skills: skillsPage, mcp: mcpPage, rules: rulesPage, settings: settingsPage };
