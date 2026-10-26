// Checks that the UI's IPC command table (ui/src/types/ipc.ts, `IpcCommands`) matches
// the `#[tauri::command]` functions in src-tauri/src: every command the table lists
// exists, and each one's argument names agree once Rust's snake_case is turned into the
// camelCase Tauri uses on the wire. Parameters Tauri injects itself (State, AppHandle,
// Window, ...) are ignored. Run with `npm run check:ipc`.

import { readdirSync, readFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");

function rustFiles(dir) {
  const out = [];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const path = join(dir, entry.name);
    if (entry.isDirectory()) {
      out.push(...rustFiles(path));
    } else if (entry.name.endsWith(".rs")) {
      out.push(path);
    }
  }
  return out;
}

const camel = (name) => name.replace(/_([a-z0-9])/g, (_, c) => c.toUpperCase());

/** Splits a parameter list at top-level commas (ignoring those inside <>, (), []). */
function splitParams(text) {
  const parts = [];
  let depth = 0;
  let current = "";
  for (let i = 0; i < text.length; i += 1) {
    const c = text[i];
    const prev = text[i - 1];
    if ("<([{".includes(c)) depth += 1;
    if (")]}".includes(c)) depth -= 1;
    if (c === ">" && prev !== "-") depth -= 1;
    if (c === "," && depth === 0) {
      parts.push(current);
      current = "";
    } else {
      current += c;
    }
  }
  if (current.trim()) parts.push(current);
  return parts.map((part) => part.trim()).filter(Boolean);
}

const INJECTED = /^(tauri::)?(State|AppHandle|Window|WebviewWindow)\b/;

/** Rust command name -> sorted camelCase argument names. */
function rustCommands() {
  const commands = new Map();
  const header = /#\[tauri::command\][^\n]*\n(?:\s*#\[[^\n]*\]\n)*\s*(?:pub(?:\([a-z]+\))?\s+)?(?:async\s+)?fn\s+(\w+)\s*(?:<[^>]*>)?\s*\(/g;
  for (const file of rustFiles(join(root, "src-tauri", "src"))) {
    const text = readFileSync(file, "utf8").replace(/\r\n/g, "\n");
    for (const match of text.matchAll(header)) {
      let depth = 1;
      let i = match.index + match[0].length;
      const start = i;
      while (depth > 0 && i < text.length) {
        if (text[i] === "(") depth += 1;
        if (text[i] === ")") depth -= 1;
        i += 1;
      }
      const args = [];
      for (const param of splitParams(text.slice(start, i - 1))) {
        const colon = param.indexOf(":");
        const name = param.slice(0, colon).replace(/^mut\s+/, "").trim();
        const type = param.slice(colon + 1).trim();
        if (!INJECTED.test(type)) args.push(camel(name));
      }
      commands.set(match[1], args.sort());
    }
  }
  return commands;
}

/** TypeScript command table -> sorted argument names (null when `args: null`). */
function tableCommands() {
  const text = readFileSync(join(root, "ui", "src", "types", "ipc.ts"), "utf8").replace(/\r\n/g, "\n");
  const start = text.indexOf("export interface IpcCommands {");
  if (start < 0) throw new Error("IpcCommands not found in ui/src/types/ipc.ts");
  const body = text.slice(start);
  const commands = new Map();
  const entry = /\n  ([a-z_0-9]+): \{\s*args: /g;
  for (const match of body.matchAll(entry)) {
    let i = match.index + match[0].length;
    if (body.startsWith("null", i)) {
      commands.set(match[1], []);
      continue;
    }
    // `args: { ... }` possibly followed by `& { ... }` or a named type
    const startArgs = i;
    let depth = 0;
    let end = i;
    for (; end < body.length; end += 1) {
      const c = body[end];
      if ("{<(".includes(c)) depth += 1;
      if ("}>)".includes(c)) depth -= 1;
      if (c === ";" && depth === 0) break;
    }
    const argsText = body.slice(startArgs, end);
    const names = new Set();
    // top-level property names of every `{ ... }` group in the args expression
    let level = 0;
    let token = "";
    for (const c of argsText) {
      if (c === "{" || c === "<" || c === "(") {
        level += 1;
        token = "";
        continue;
      }
      if (c === "}" || c === ">" || c === ")") {
        level -= 1;
        token = "";
        continue;
      }
      if (level === 1 && (c === ";" || c === ",")) {
        token = "";
        continue;
      }
      if (level === 1 && c === ":") {
        const name = token.trim().replace(/\?$/, "");
        if (/^[a-zA-Z0-9_]+$/.test(name)) names.add(name);
        token = "";
        // skip this property's type: consume until the next top-level separator
        continue;
      }
      if (level === 1) token += c;
    }
    commands.set(match[1], [...names].sort());
  }
  return commands;
}

const rust = rustCommands();
const table = tableCommands();
const problems = [];
for (const [name, tsArgs] of table) {
  const rustArgs = rust.get(name);
  if (!rustArgs) {
    problems.push(`${name}: listed in IpcCommands but no #[tauri::command] has that name`);
    continue;
  }
  const merged = [...new Set(tsArgs)];
  if (merged.join(",") !== rustArgs.join(",")) {
    problems.push(`${name}: UI arguments [${merged.join(", ")}] but Rust expects [${rustArgs.join(", ")}]`);
  }
}
if (table.size === 0) {
  problems.push("no commands were read from IpcCommands; the parser needs updating");
}
if (problems.length > 0) {
  console.error(`IPC table out of step with src-tauri (${problems.length}):`);
  for (const problem of problems) console.error(`  - ${problem}`);
  process.exit(1);
}
console.log(`IPC table matches src-tauri: ${table.size} commands checked, ${rust.size} defined in Rust.`);
