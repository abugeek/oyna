// Checks that the UI's IPC command and event tables (ui/src/types/ipc.ts) match
// the backend Rust commands and events in src-tauri/src:
// 1. Every command registered in `generate_handler![...]` in main.rs has an `IpcCommands` entry.
// 2. Every `IpcCommands` entry exists in Rust and is registered in `generate_handler![...]`.
// 3. Argument names and arity match (converting snake_case to camelCase).
// 4. Every event emitted in `src-tauri/src/**` exists in `IpcEvents`, and vice versa.
// 5. No file in `ui/src/**` (except `ui/src/lib/ipc.ts`) directly imports `invoke` or `listen`.
//
// Run with `npm run check:ipc`.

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

// Tauri injects these parameters from the invocation context; they are not part
// of the JSON argument object, so they are excluded from the arity comparison.
// `Request` carries the raw body and headers (see `transfer_file_to_peer_bytes`).
const INJECTED = /^(?:(?:tauri::)?(?:State|AppHandle|Window|WebviewWindow)|(?:tauri::)?(?:ipc::)?Request)\b/;

/** Rust command name -> sorted camelCase argument names from a single file's source. */
export function parseCommandsFromSource(text) {
  const normalized = text.replace(/\r\n/g, "\n");
  const commands = new Map();
  let i = 0;

  while (i < normalized.length) {
    if (/\s/.test(normalized[i])) {
      i += 1;
      continue;
    }
    if (normalized.startsWith("//", i)) {
      const nextNl = normalized.indexOf("\n", i);
      i = nextNl === -1 ? normalized.length : nextNl + 1;
      continue;
    }
    if (normalized.startsWith("/*", i)) {
      const closeIdx = normalized.indexOf("*/", i + 2);
      i = closeIdx === -1 ? normalized.length : closeIdx + 2;
      continue;
    }
    if (normalized[i] === '"') {
      i += 1;
      while (i < normalized.length) {
        if (normalized[i] === "\\" && i + 1 < normalized.length) {
          i += 2;
          continue;
        }
        if (normalized[i] === '"') {
          i += 1;
          break;
        }
        i += 1;
      }
      continue;
    }

    if (normalized.startsWith("#[tauri::command", i)) {
      let depth = 0;
      let inString = false;
      let stringChar = "";
      while (i < normalized.length) {
        const c = normalized[i];
        if (inString) {
          if (c === "\\" && i + 1 < normalized.length) {
            i += 2;
            continue;
          }
          if (c === stringChar) {
            inString = false;
          }
          i += 1;
          continue;
        }
        if (c === '"' || c === "'") {
          inString = true;
          stringChar = c;
        } else if (c === "[" || c === "(") {
          depth += 1;
        } else if (c === "]" || c === ")") {
          depth -= 1;
          if (depth === 0) {
            i += 1;
            break;
          }
        }
        i += 1;
      }

      while (i < normalized.length) {
        while (i < normalized.length && /\s/.test(normalized[i])) {
          i += 1;
        }
        if (i >= normalized.length) break;

        if (normalized.startsWith("//", i)) {
          const nextNl = normalized.indexOf("\n", i);
          i = nextNl === -1 ? normalized.length : nextNl + 1;
          continue;
        }

        if (normalized.startsWith("/*", i)) {
          const closeIdx = normalized.indexOf("*/", i + 2);
          i = closeIdx === -1 ? normalized.length : closeIdx + 2;
          continue;
        }

        if (normalized.startsWith("#[", i)) {
          i += 2;
          let attrDepth = 1;
          let attrString = false;
          let attrQuote = "";
          while (i < normalized.length && attrDepth > 0) {
            const c = normalized[i];
            if (attrString) {
              if (c === "\\" && i + 1 < normalized.length) {
                i += 2;
                continue;
              }
              if (c === attrQuote) {
                attrString = false;
              }
              i += 1;
              continue;
            }
            if (c === '"' || c === "'") {
              attrString = true;
              attrQuote = c;
            } else if (c === "[" || c === "(") {
              attrDepth += 1;
            } else if (c === "]" || c === ")") {
              attrDepth -= 1;
            }
            i += 1;
          }
          continue;
        }

        const rest = normalized.slice(i);
        const fnMatch = rest.match(/^(?:pub(?:\([a-z_]+\))?\s+)?(?:async\s+)?fn\s+([a-zA-Z0-9_]+)\s*(?:<[^>]*>)?\s*\(/);
        if (fnMatch) {
          const name = fnMatch[1];
          let p = i + fnMatch[0].length;
          let parenDepth = 1;
          const startParams = p;
          while (parenDepth > 0 && p < normalized.length) {
            if (normalized[p] === "(") parenDepth += 1;
            if (normalized[p] === ")") parenDepth -= 1;
            p += 1;
          }
          const paramStr = normalized.slice(startParams, p - 1);
          const args = [];
          for (const param of splitParams(paramStr)) {
            const colon = param.indexOf(":");
            if (colon === -1) continue;
            const paramName = param.slice(0, colon).replace(/^mut\s+/, "").trim();
            const paramType = param.slice(colon + 1).trim();
            if (!INJECTED.test(paramType)) {
              args.push(camel(paramName));
            }
          }
          commands.set(name, args.sort());
          i = p;
        }
        break;
      }
      continue;
    }

    i += 1;
  }

  return commands;
}

/** Rust command name -> sorted camelCase argument names. */
export function rustCommands() {
  const commands = new Map();
  for (const file of rustFiles(join(root, "src-tauri", "src"))) {
    const text = readFileSync(file, "utf8");
    for (const [name, args] of parseCommandsFromSource(text)) {
      commands.set(name, args);
    }
  }
  return commands;
}

/** Set of command names registered in tauri::generate_handler![...] in main.rs */
function rustRegisteredCommands() {
  const mainText = readFileSync(join(root, "src-tauri", "src", "main.rs"), "utf8").replace(/\r\n/g, "\n");
  const match = mainText.match(/generate_handler!\[([\s\S]*?)\]/);
  if (!match) throw new Error("generate_handler! not found in src-tauri/src/main.rs");
  const registered = new Set();
  for (const line of match[1].split(",")) {
    const trimmed = line.trim();
    if (!trimmed || trimmed.startsWith("//")) continue;
    // e.g. stream_client::connect_orchard_stream -> connect_orchard_stream
    const name = trimmed.split("::").pop().trim();
    if (name) registered.add(name);
  }
  return registered;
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

/** Set of event names emitted by backend in src-tauri/src/** */
function rustEvents() {
  const events = new Set();
  const emitRegex = /\.(?:emit|emit_to)\(\s*"([^"]+)"/g;
  const customEventRegex = /CustomEvent\('([^']+)'\)/g;
  for (const file of rustFiles(join(root, "src-tauri", "src"))) {
    const text = readFileSync(file, "utf8");
    for (const match of text.matchAll(emitRegex)) {
      events.add(match[1]);
    }
    for (const match of text.matchAll(customEventRegex)) {
      events.add(match[1]);
    }
  }
  return events;
}

/** Set of event names declared in `IpcEvents` in ui/src/types/ipc.ts */
function tableEvents() {
  const text = readFileSync(join(root, "ui", "src", "types", "ipc.ts"), "utf8").replace(/\r\n/g, "\n");
  const start = text.indexOf("export interface IpcEvents {");
  if (start < 0) throw new Error("IpcEvents not found in ui/src/types/ipc.ts");
  let depth = 0;
  let end = start;
  for (let i = start; i < text.length; i += 1) {
    if (text[i] === "{") depth += 1;
    if (text[i] === "}") {
      depth -= 1;
      if (depth === 0) {
        end = i;
        break;
      }
    }
  }
  const body = text.slice(start, end);
  const events = new Set();
  const entry = /^\s*"([^"]+)":/gm;
  for (const match of body.matchAll(entry)) {
    events.add(match[1]);
  }
  return events;
}

/** Check that no file in ui/src (other than lib/ipc.ts) imports raw invoke or listen */
function checkRestrictedImports() {
  const violations = [];
  function scan(dir) {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      const p = join(dir, entry.name);
      if (entry.isDirectory()) {
        scan(p);
      } else if (/\.(ts|tsx|js|jsx)$/.test(entry.name)) {
        const rel = p.replace(/\\/g, "/");
        if (rel.endsWith("ui/src/lib/ipc.ts")) continue;
        const text = readFileSync(p, "utf8");
        // Check import of invoke from @tauri-apps/api/core
        const coreImportMatch = text.match(/import\s*\{([^}]*)\}\s*from\s*['"]@tauri-apps\/api\/core['"]/s);
        if (coreImportMatch && /\binvoke\b/.test(coreImportMatch[1])) {
          violations.push(`${rel}: raw invoke import from @tauri-apps/api/core is forbidden (use ipc() from lib/ipc.ts)`);
        }
        // Check import of listen from @tauri-apps/api/event
        const eventImportMatch = text.match(/import\s*\{([^}]*)\}\s*from\s*['"]@tauri-apps\/api\/event['"]/s);
        if (eventImportMatch && /\blisten\b/.test(eventImportMatch[1])) {
          violations.push(`${rel}: raw listen import from @tauri-apps/api/event is forbidden (use onIpcEvent() from lib/ipc.ts)`);
        }
      }
    }
  }
  scan(join(root, "ui", "src"));
  return violations;
}

// Events declared in IpcEvents that are known to be pending implementation in WS-06 (TAURI-03)
const ALLOWED_PENDING_EVENTS = new Set([
  "host-guest-connected",
  "host-guest-disconnected",
  "host-display-switched",
  "host-clipboard-update",
]);

export function runIpcCheck() {
  const rust = rustCommands();
  const registered = rustRegisteredCommands();
  const table = tableCommands();
  const problems = [];

  // Direction 1: TS -> Rust
  for (const [name, tsArgs] of table) {
    const rustArgs = rust.get(name);
    if (!rustArgs) {
      problems.push(`${name}: listed in IpcCommands but no #[tauri::command] has that name`);
      continue;
    }
    if (!registered.has(name)) {
      problems.push(`${name}: listed in IpcCommands but not registered in generate_handler!`);
      continue;
    }
    const merged = [...new Set(tsArgs)];
    if (merged.join(",") !== rustArgs.join(",")) {
      problems.push(`${name}: UI arguments [${merged.join(", ")}] but Rust expects [${rustArgs.join(", ")}]`);
    }
  }

  // Direction 2: Rust -> TS (every registered command must be in IpcCommands)
  for (const name of registered) {
    if (!table.has(name)) {
      problems.push(`${name}: registered in generate_handler! but missing from IpcCommands`);
    }
  }

  // Event check (bidirectional)
  const emitted = rustEvents();
  const declaredEvents = tableEvents();

  for (const event of emitted) {
    if (!declaredEvents.has(event)) {
      problems.push(`${event}: emitted in src-tauri/src but missing from IpcEvents`);
    }
  }

  for (const event of declaredEvents) {
    if (!emitted.has(event) && !ALLOWED_PENDING_EVENTS.has(event)) {
      problems.push(`${event}: declared in IpcEvents but never emitted in src-tauri/src`);
    }
  }

  // Raw invoke/listen import bans
  for (const violation of checkRestrictedImports()) {
    problems.push(violation);
  }

  if (table.size === 0) {
    problems.push("no commands were read from IpcCommands; the parser needs updating");
  }

  if (problems.length > 0) {
    console.error(`IPC check failed (${problems.length} problem${problems.length === 1 ? "" : "s"}):`);
    for (const problem of problems) console.error(`  - ${problem}`);
    process.exit(1);
  }

  console.log(
    `IPC check passed: ${table.size} commands checked (all registered in Rust), ` +
    `${declaredEvents.size} events verified, raw invoke/listen imports clean.`
  );
}

if (process.argv[1] && resolve(process.argv[1]).toLowerCase() === fileURLToPath(import.meta.url).toLowerCase()) {
  runIpcCheck();
}
