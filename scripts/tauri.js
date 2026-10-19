import { resolve, dirname } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const rootDir = resolve(dirname(fileURLToPath(import.meta.url)), '..');
process.chdir(rootDir);

const cliPath = resolve(rootDir, 'ui/node_modules/@tauri-apps/cli/tauri.js');
await import(pathToFileURL(cliPath).href);
