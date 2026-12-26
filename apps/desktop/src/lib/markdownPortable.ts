import type { AssetKind, PromptDoc, SaveAssetPayload, VariableSpec } from "../types";

export function isMacPlatform(): boolean {
  if (typeof navigator === "undefined") return false;
  return /Mac|iPhone|iPad|iPod/i.test(navigator.platform || navigator.userAgent);
}

export function modKeyLabel(): string {
  return isMacPlatform() ? "⌘" : "Ctrl";
}

export function altKeyLabel(): string {
  return isMacPlatform() ? "⌥" : "Alt";
}

/** Slices a string by Unicode code points so Emoji surrogate pairs are never split. */
export function safeSliceCodePoints(text: string, maxChars: number): string {
  if (maxChars <= 0) return "";
  const cps = Array.from(text);
  if (cps.length <= maxChars) return text;
  return cps.slice(0, maxChars).join("");
}

function yamlScalar(val: string): string {
  if (
    val === "" ||
    /^[\s]|[\s]$/.test(val) ||
    /[:#[\]{},&*!|>'"%@`\n\r]/.test(val) ||
    /^(true|false|null|yes|no|~|-?\d+(\.\d+)?)$/i.test(val)
  ) {
    return JSON.stringify(val);
  }
  return val;
}

/**
 * Serializes a PromptDoc (or unsaved Studio draft) into complete Inkant portable
 * Markdown with YAML frontmatter (including description, pinned, and variables).
 */
export function serializePromptDocToMarkdown(doc: {
  id: string;
  title: string;
  alias?: string | null;
  kind: AssetKind;
  tags: string[];
  description?: string | null;
  pinned?: boolean;
  variables: VariableSpec[];
  body: string;
}): string {
  const lines: string[] = ["---"];
  lines.push(`id: ${yamlScalar(doc.id)}`);
  lines.push(`title: ${yamlScalar(doc.title)}`);
  if (doc.alias && doc.alias.trim()) {
    lines.push(`alias: ${yamlScalar(doc.alias.trim())}`);
  }
  lines.push(`kind: ${doc.kind}`);
  if (doc.pinned) {
    lines.push("pinned: true");
  }
  if (doc.tags.length > 0) {
    lines.push(`tags: [${doc.tags.map((t) => yamlScalar(t)).join(", ")}]`);
  } else {
    lines.push("tags: []");
  }
  if (doc.description && doc.description.trim()) {
    lines.push(`description: ${yamlScalar(doc.description.trim())}`);
  }
  if (doc.variables.length > 0) {
    lines.push("variables:");
    for (const v of doc.variables) {
      lines.push(`  - name: ${yamlScalar(v.name)}`);
      if (v.label && v.label.trim()) {
        lines.push(`    label: ${yamlScalar(v.label.trim())}`);
      }
      lines.push(`    type: ${yamlScalar(v.type || "text")}`);
      if (v.options && v.options.length > 0) {
        lines.push(`    options: [${v.options.map((o) => yamlScalar(o)).join(", ")}]`);
      }
      if (v.default !== undefined && v.default !== null && v.default !== "") {
        lines.push(`    default: ${yamlScalar(v.default)}`);
      }
      if (v.source && v.source.trim()) {
        lines.push(`    source: ${yamlScalar(v.source.trim())}`);
      }
      if (v.remember === false) {
        lines.push("    remember: false");
      }
    }
  }
  lines.push("---", "");
  return `${lines.join("\n")}${doc.body}`;
}

function unquoteYaml(raw: string): string {
  const s = raw.trim();
  if (s.startsWith('"') && s.endsWith('"')) {
    try {
      return JSON.parse(s) as string;
    } catch {
      return s.slice(1, -1);
    }
  }
  if (s.startsWith("'") && s.endsWith("'")) {
    return s.slice(1, -1).replace(/''/g, "'");
  }
  return s;
}

function parseInlineArray(raw: string): string[] {
  const s = raw.trim();
  if (!s.startsWith("[") || !s.endsWith("]")) return [];
  const inner = s.slice(1, -1).trim();
  if (!inner) return [];
  const items: string[] = [];
  let cur = "";
  let inQuote: '"' | "'" | null = null;
  let escaped = false;
  for (let i = 0; i < inner.length; i++) {
    const ch = inner[i];
    if (escaped) {
      cur += ch;
      escaped = false;
      continue;
    }
    if (ch === "\\" && inQuote === '"') {
      cur += ch;
      escaped = true;
      continue;
    }
    if (inQuote) {
      cur += ch;
      if (ch === inQuote) inQuote = null;
      continue;
    }
    if (ch === '"' || ch === "'") {
      inQuote = ch;
      cur += ch;
      continue;
    }
    if (ch === ",") {
      const cleaned = unquoteYaml(cur);
      if (cleaned) items.push(cleaned);
      cur = "";
      continue;
    }
    cur += ch;
  }
  const tail = unquoteYaml(cur);
  if (tail) items.push(tail);
  return items;
}

/**
 * Parses a portable Inkant Markdown document (YAML frontmatter + body)
 * into a SaveAssetPayload for single-card paste import.
 */
export function parsePortableMarkdown(raw: string): SaveAssetPayload {
  const normalized = raw.replace(/\r\n/g, "\n").trim();
  if (!normalized) {
    throw new Error("请粘贴包含 Markdown 正文的 Inkant 便携卡片");
  }

  let fmText = "";
  let body = normalized;
  if (normalized.startsWith("---\n")) {
    const endIdx = normalized.indexOf("\n---", 4);
    if (endIdx > 0) {
      fmText = normalized.slice(4, endIdx);
      body = normalized.slice(endIdx + 4).replace(/^\n+/, "");
    }
  }

  let id = "";
  let title = "";
  let alias: string | null = null;
  let kind: AssetKind = "prompt";
  let pinned = false;
  let description: string | null = null;
  const tags: string[] = [];
  const variables: VariableSpec[] = [];

  if (fmText) {
    const lines = fmText.split("\n");
    let section: "root" | "tags" | "variables" = "root";
    let currentVar: VariableSpec | null = null;

    for (const rawLine of lines) {
      const trimmed = rawLine.trim();
      if (!trimmed || trimmed.startsWith("#")) continue;

      if (section === "variables" && (rawLine.startsWith("  ") || rawLine.startsWith("\t"))) {
        if (trimmed.startsWith("- ")) {
          if (currentVar && currentVar.name) variables.push(currentVar);
          currentVar = { name: "", label: null, type: "text", options: [], default: null, source: null };
          const rest = trimmed.slice(2).trim();
          const colon = rest.indexOf(":");
          if (colon > 0) {
            const k = rest.slice(0, colon).trim();
            const v = unquoteYaml(rest.slice(colon + 1));
            if (k === "name") currentVar.name = v;
          }
          continue;
        }
        if (currentVar) {
          const colon = trimmed.indexOf(":");
          if (colon > 0) {
            const k = trimmed.slice(0, colon).trim();
            const rawVal = trimmed.slice(colon + 1).trim();
            if (k === "name") currentVar.name = unquoteYaml(rawVal);
            else if (k === "label") currentVar.label = unquoteYaml(rawVal) || null;
            else if (k === "type") currentVar.type = unquoteYaml(rawVal) || "text";
            else if (k === "options") currentVar.options = parseInlineArray(rawVal);
            else if (k === "default") currentVar.default = unquoteYaml(rawVal);
            else if (k === "source") currentVar.source = unquoteYaml(rawVal) || null;
            else if (k === "remember") currentVar.remember = rawVal !== "false";
          }
        }
        continue;
      }

      if (section === "tags" && trimmed.startsWith("- ")) {
        const tag = unquoteYaml(trimmed.slice(2));
        if (tag) tags.push(tag);
        continue;
      }

      if (currentVar && currentVar.name) {
        variables.push(currentVar);
        currentVar = null;
      }
      section = "root";

      const colon = trimmed.indexOf(":");
      if (colon <= 0) continue;
      const key = trimmed.slice(0, colon).trim();
      const val = trimmed.slice(colon + 1).trim();

      if (key === "id") id = unquoteYaml(val);
      else if (key === "title") title = unquoteYaml(val);
      else if (key === "alias") {
        const cleaned = unquoteYaml(val);
        alias = cleaned && cleaned !== "null" ? cleaned : null;
      } else if (key === "kind") {
        const cleaned = unquoteYaml(val).toLowerCase();
        if (cleaned === "prompt" || cleaned === "persona" || cleaned === "skill" || cleaned === "rule") {
          kind = cleaned;
        }
      } else if (key === "pinned") {
        pinned = val === "true";
      } else if (key === "description") {
        const cleaned = unquoteYaml(val);
        description = cleaned && cleaned !== "null" ? cleaned : null;
      } else if (key === "tags") {
        if (val.startsWith("[")) {
          tags.push(...parseInlineArray(val));
        } else {
          section = "tags";
        }
      } else if (key === "variables") {
        section = "variables";
      }
    }

    if (currentVar && currentVar.name) {
      variables.push(currentVar);
    }
  }

  if (!body.trim()) {
    throw new Error("便携卡片正文不能为空");
  }

  const sanitizedId =
    id
      .toLowerCase()
      .replace(/[^a-z0-9_-]/g, "-")
      .replace(/-+/g, "-")
      .replace(/^-|-$/g, "")
      .slice(0, 60) || `imported-${Date.now().toString(36)}`;

  return {
    id: sanitizedId,
    title: title.trim() || sanitizedId,
    alias,
    kind,
    tags: tags.length > 0 ? tags : ["imported"],
    description,
    pinned,
    variables,
    body,
    snapshot_label: "便携 Markdown 导入",
  };
}

export function promptDocToPortableMarkdown(doc: PromptDoc): string {
  return serializePromptDocToMarkdown({
    id: doc.frontmatter.id,
    title: doc.frontmatter.title,
    alias: doc.frontmatter.alias,
    kind: doc.frontmatter.kind,
    tags: doc.frontmatter.tags,
    description: doc.frontmatter.description,
    pinned: doc.frontmatter.pinned,
    variables: doc.frontmatter.variables,
    body: doc.body,
  });
}
