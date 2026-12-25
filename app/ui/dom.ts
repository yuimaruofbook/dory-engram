// Small helpers shared by the window and its settings pages.

const ICONS = {
  plus: "M8 3v10M3 8h10", search: "M7 12A5 5 0 1 0 7 2a5 5 0 0 0 0 10ZM11 11l3 3", close: "M4 4l8 8M12 4l-8 8",
  folder: "M2 4.5h4l1.5 1.5H14v7H2Z", file: "M4 2h5l3 3v9H4ZM9 2v3h3", sidebar: "M2 3h12v10H2ZM6 3v10", pane: "M2 3h12v10H2ZM10 3v10",
  send: "M8 13V3M4 7l4-4 4 4", stop: "M4 4h8v8H4Z", right: "M6 4l4 4-4 4", down: "M4 6l4 4 4-4",
  up: "M4 10l4-4 4 4", back: "M10 3L5 8l5 5", trash: "M3 4h10M6 4V2.5h4V4M4.5 4l.5 9.5h6l.5-9.5", text: "M3 3.5h10M3 8h10M3 12.5h6",
  skill: "M8 2l1.7 3.9L14 6.4l-3.2 2.8 1 4.3L8 11.3l-3.8 2.2 1-4.3L2 6.4l4.3-.5Z", plug: "M6 2v3M10 2v3M4 5h8v3a4 4 0 0 1-8 0ZM8 12v2.5",
  gear: "M2 5h6M12 5h2M2 11h2M8 11h6M10 3v4M6 9v4",
};
export type IconName = keyof typeof ICONS;
export function icon(name: IconName): HTMLElement {
  const i = document.createElement("i");
  if (name === "stop") i.className = "filled";
  i.innerHTML = `<svg viewBox="0 0 16 16" aria-hidden="true"><path d="${ICONS[name]}"/></svg>`;
  return i;
}

export type Child = Node | string | null | false | undefined;
export function el(tag: string, cls = "", ...children: Child[]): HTMLElement {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  e.append(...children.filter((c): c is Node | string => !!c));
  return e;
}
export function button(cls: string, run: () => void, ...children: Child[]): HTMLButtonElement {
  const b = el("button", cls, ...children) as HTMLButtonElement;
  b.type = "button";
  b.onclick = run;
  return b;
}

export async function api<T = null>(command: string, body: unknown = {}): Promise<T> {
  const response = await fetch("/api/" + command, { method: "POST", body: body instanceof Blob ? body : JSON.stringify(body) });
  const value = await response.json();
  if (!response.ok) throw new Error(value);
  return value;
}

export const base = (path: string) => path.split(/[\\/]/).filter(Boolean).pop() ?? "";
