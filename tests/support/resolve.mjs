// Resolves imports the way Vite does for the app, so tests can load src/lib modules
// directly: `$lib/...` maps to src/lib, and extensionless relative imports map to `.ts`.
import { extname } from "node:path";
import { pathToFileURL } from "node:url";

const libUrl = pathToFileURL(`${process.cwd()}/src/lib/`);

export async function resolve(specifier, context, nextResolve) {
  if (specifier.startsWith("$lib/")) {
    return resolveTypeScript(new URL(specifier.slice("$lib/".length), libUrl).href, context, nextResolve);
  }
  if ((specifier.startsWith("./") || specifier.startsWith("../")) && !extname(specifier)) {
    return resolveTypeScript(specifier, context, nextResolve);
  }
  return nextResolve(specifier, context);
}

async function resolveTypeScript(specifier, context, nextResolve) {
  if (extname(specifier)) return nextResolve(specifier, context);
  try {
    return await nextResolve(`${specifier}.ts`, context);
  } catch {
    return nextResolve(specifier, context);
  }
}
