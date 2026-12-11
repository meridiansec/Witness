import { parse as parseYaml } from "yaml";
import type { OrganizerBundle, OrganizerFolder, OrganizerItem } from "./types";

const MAX_SPEC_CHARS = 8 * 1024 * 1024;
const MAX_OPERATIONS = 5000;
const MAX_FOLDER_CHILDREN = 3;
const HTTP_METHODS = ["get", "put", "post", "delete", "options", "head", "patch", "trace"];

export type SpecVariable = {
  name: string;
  value: string;
  hint: string;
};

export type SpecServer = {
  label: string;
  template: string;
  url: string;
  variables: SpecVariable[];
};

type SpecPair = {
  name: string;
  value: string;
};

type SpecPlannedRequest = {
  title: string;
  notes: string;
  tags: string[];
  folderPath: string[];
  method: string;
  url: string;
  query: SpecPair[];
  headers: SpecPair[];
  body: string;
  substitute: boolean;
  variables: SpecVariable[];
};

export type SpecImportDraft = {
  kind: "openapi" | "postman";
  formatLabel: string;
  folderName: string;
  baseUrl: string;
  servers: SpecServer[];
  variables: SpecVariable[];
  warnings: string[];
  requestCount: number;
  operations: SpecPlannedRequest[];
};

export type SpecImportOptions = {
  folderName: string;
  baseUrl: string;
  variables: SpecVariable[];
};

type ParsedHttpUrl = {
  tls: boolean;
  host: string;
  path: string;
  query: string;
};

type ResolvedParameter = {
  name: string;
  location: string;
  required: boolean;
  schema: Record<string, unknown>;
  source: Record<string, unknown>;
};

export function parseSpecDocument(text: string): SpecImportDraft {
  const trimmed = text.trim();
  if (!trimmed) throw new Error("The spec is empty.");
  if (trimmed.length > MAX_SPEC_CHARS) throw new Error("The spec is larger than 8 MB.");
  const document = parseDocument(trimmed);
  if (!isRecord(document)) {
    throw new Error("This file is not an OpenAPI document, Swagger 2 document, or Postman collection.");
  }
  if (typeof document.openapi === "string" || typeof document.swagger === "string") return parseOpenApi(document);
  if (isPostmanCollection(document)) return parsePostman(document);
  throw new Error("This file is not an OpenAPI document, Swagger 2 document, or Postman collection.");
}

export function fillServerTemplate(template: string, variables: SpecVariable[]): string {
  const names = new Set(variables.map((variable) => variable.name));
  return template.replace(/\{([^{}]+)\}/g, (match, name: string) => {
    if (!names.has(name)) return match;
    return variables.find((variable) => variable.name === name)?.value ?? match;
  });
}

export function isImportableBaseUrl(value: string): boolean {
  return parseHttpUrl(value) !== null;
}

export function uniqueRootFolderName(
  name: string,
  folders: { name: string; parentId: string | null }[],
): string {
  const taken = new Set(
    folders
      .filter((folder) => folder.parentId === null)
      .map((folder) => folder.name.trim().toLowerCase()),
  );
  const base = cleanName(name, "Imported API");
  if (!taken.has(base.toLowerCase())) return base;
  let index = 2;
  while (taken.has(`${base} (${index})`.toLowerCase())) index += 1;
  return `${base} (${index})`;
}

export function buildSpecImportBundle(
  draft: SpecImportDraft,
  options: SpecImportOptions,
  existingFolders: { name: string; parentId: string | null }[],
): OrganizerBundle {
  const base = parseHttpUrl(options.baseUrl);
  if (!base) throw new Error("Enter a base URL with an http or https host.");
  const now = new Date().toISOString();
  const folders: OrganizerFolder[] = [];
  const folderIds = new Map<string, string>();
  const rootName = uniqueRootFolderName(options.folderName, existingFolders);
  const rootId = createId();
  folders.push({ id: rootId, name: rootName, parentId: null, createdAt: now, updatedAt: now });
  folderIds.set(`\n${rootName.toLowerCase()}`, rootId);
  const source = draft.kind === "postman" ? "postman-import" : "swagger-import";
  const items = draft.operations.map((operation) => {
    const resolved = resolveOperation(operation, options.baseUrl, options.variables);
    let parentId = rootId;
    for (const segment of operation.folderPath) {
      parentId = ensureFolder(folders, folderIds, parentId, segment, now);
    }
    const raw = renderHttp(operation.method, resolved.host, resolved.target, resolved.headers, resolved.body);
    return organizerItem(operation, parentId, raw, resolved.tls, resolved.host, resolved.target, source, now);
  });
  return { version: 1, folders, items };
}

function parseDocument(text: string): unknown {
  if (text.startsWith("{") || text.startsWith("[")) {
    try {
      return JSON.parse(text) as unknown;
    } catch {
    }
  }
  try {
    return parseYaml(text, { maxAliasCount: 100 }) as unknown;
  } catch {
    throw new Error("The spec could not be parsed as JSON or YAML.");
  }
}

function parseOpenApi(document: Record<string, unknown>): SpecImportDraft {
  const warnings: string[] = [];
  const remoteRefs = new Set<string>();
  if (isRecord(document.webhooks) && Object.keys(document.webhooks).length > 0) {
    pushWarning(warnings, "Webhooks were not imported.");
  }
  const servers = typeof document.swagger === "string"
    ? swaggerServers(document, warnings)
    : openApiServers(document, warnings);
  const operations = openApiOperations(document, warnings, remoteRefs);
  if (operations.length === 0) throw new Error("No requests were found in this spec.");
  if (remoteRefs.size === 1) pushWarning(warnings, "1 remote $ref was left unresolved.");
  if (remoteRefs.size > 1) pushWarning(warnings, `${remoteRefs.size} remote $refs were left unresolved.`);
  const baseUrl = servers.find((server) => parseHttpUrl(server.url))?.url ?? servers[0]?.url ?? "";
  if (!parseHttpUrl(baseUrl) && !warnings.some((warning) => warning.startsWith("No server URL"))) {
    pushWarning(warnings, "The server URL has no host. Add the scheme and host before importing.");
  }
  const version = typeof document.openapi === "string"
    ? document.openapi
    : typeof document.swagger === "string" ? document.swagger : "";
  const formatLabel = typeof document.swagger === "string" ? `Swagger ${version}` : `OpenAPI ${version}`;
  return {
    kind: "openapi",
    formatLabel: formatLabel.trim(),
    folderName: cleanName(textOf(isRecord(document.info) ? document.info.title : ""), "Imported API"),
    baseUrl,
    servers,
    variables: [],
    warnings,
    requestCount: operations.length,
    operations,
  };
}

function parsePostman(document: Record<string, unknown>): SpecImportDraft {
  const info = isRecord(document.info) ? document.info : {};
  const schema = typeof info.schema === "string" ? info.schema : "";
  if (/collection\/v1\b/.test(schema)) {
    throw new Error("Postman Collection v1 is not supported. Export the collection as v2.1.");
  }
  const warnings: string[] = [];
  const collectionVariables = readVariableList(document.variable);
  const auth = effectiveAuth(document.auth, emptyAuth());
  const limit = { remaining: MAX_OPERATIONS, truncated: false };
  const operations = walkPostmanItems(document.item, [], collectionVariables, auth, warnings, limit);
  if (limit.truncated) pushWarning(warnings, `Only the first ${MAX_OPERATIONS} requests were imported.`);
  if (operations.length === 0) throw new Error("No requests were found in this collection.");
  const versionMatch = /v(\d+\.\d+)/.exec(schema);
  const baseUrl = postmanBaseUrl(collectionVariables, operations);
  if (!parseHttpUrl(baseUrl)) {
    pushWarning(warnings, "No base URL was found. Enter the host before importing.");
  }
  return {
    kind: "postman",
    formatLabel: versionMatch ? `Postman Collection ${versionMatch[1]}` : "Postman Collection",
    folderName: cleanName(textOf(info.name), "Imported collection"),
    baseUrl,
    servers: [],
    variables: collectUrlVariables(operations),
    warnings,
    requestCount: operations.length,
    operations,
  };
}

function openApiServers(document: Record<string, unknown>, warnings: string[]): SpecServer[] {
  const declared = Array.isArray(document.servers) ? document.servers.flatMap(parseServer) : [];
  if (declared.length > 0) return declared;
  const nested = collectNestedServers(document.paths);
  if (nested.length > 0) return nested;
  pushWarning(warnings, "No server URL was found. Enter the base URL before importing.");
  return [{ label: "Base URL", template: "", url: "", variables: [] }];
}

function swaggerServers(document: Record<string, unknown>, warnings: string[]): SpecServer[] {
  const host = typeof document.host === "string" ? document.host.trim() : "";
  const basePath = typeof document.basePath === "string" ? document.basePath.trim() : "";
  const path = !basePath || basePath.startsWith("/") ? basePath : `/${basePath}`;
  const schemes = Array.isArray(document.schemes)
    ? document.schemes.filter((scheme): scheme is string => scheme === "http" || scheme === "https")
    : [];
  if (!host) {
    pushWarning(warnings, "No server URL was found. Enter the base URL before importing.");
    return [{ label: "Base URL", template: "", url: "", variables: [] }];
  }
  const ordered = schemes.includes("https") || schemes.length === 0
    ? ["https", ...schemes.filter((scheme) => scheme !== "https")]
    : schemes;
  return [...new Set(ordered)].map((scheme) => {
    const url = `${scheme}://${host}${path}`;
    return { label: url, template: url, url, variables: [] };
  });
}

function parseServer(entry: unknown, index: number): SpecServer[] {
  if (!isRecord(entry) || typeof entry.url !== "string") return [];
  const variables: SpecVariable[] = [];
  if (isRecord(entry.variables)) {
    for (const [name, spec] of Object.entries(entry.variables)) {
      if (!isRecord(spec)) continue;
      let value = "";
      if (spec.default !== undefined && spec.default !== null) value = scalarString(spec.default);
      else if (Array.isArray(spec.enum) && spec.enum.length > 0) value = scalarString(spec.enum[0]);
      variables.push({
        name,
        value,
        hint: typeof spec.description === "string" ? spec.description.slice(0, 160) : "",
      });
    }
  }
  const url = fillServerTemplate(entry.url, variables);
  return [{ label: url || entry.url || `Server ${index + 1}`, template: entry.url, url, variables }];
}

function collectNestedServers(paths: unknown): SpecServer[] {
  if (!isRecord(paths)) return [];
  const servers: SpecServer[] = [];
  for (const pathItem of Object.values(paths)) {
    if (!isRecord(pathItem)) continue;
    if (Array.isArray(pathItem.servers)) servers.push(...pathItem.servers.flatMap(parseServer));
    for (const method of HTTP_METHODS) {
      const operation = pathItem[method];
      if (isRecord(operation) && Array.isArray(operation.servers)) servers.push(...operation.servers.flatMap(parseServer));
    }
    if (servers.length >= 8) break;
  }
  const seen = new Set<string>();
  return servers.filter((server) => {
    const key = server.template || server.url;
    if (seen.has(key)) return false;
    seen.add(key);
    return true;
  });
}

function openApiOperations(
  document: Record<string, unknown>,
  warnings: string[],
  remoteRefs: Set<string>,
): SpecPlannedRequest[] {
  const operations: SpecPlannedRequest[] = [];
  const paths = isRecord(document.paths) ? document.paths : {};
  const schemes = securitySchemes(document);
  const produces = stringList(document.produces);
  const consumes = stringList(document.consumes);
  let truncated = false;
  for (const [path, rawPathItem] of Object.entries(paths)) {
    if (!path.startsWith("/")) continue;
    const pathItem = resolveObject(document, rawPathItem);
    if (!pathItem) continue;
    collectRemoteRefs(document, pathItem, remoteRefs, new Set(), 0);
    const pathParameters = parameterList(document, pathItem.parameters);
    for (const method of HTTP_METHODS) {
      if (!isRecord(pathItem[method])) continue;
      if (operations.length >= MAX_OPERATIONS) {
        truncated = true;
        break;
      }
      const operation = resolveObject(document, pathItem[method]);
      if (!operation) continue;
      operations.push(planOpenApiOperation(document, operation, method, path, pathParameters, schemes, produces, consumes, warnings));
    }
    if (truncated) break;
  }
  if (truncated) pushWarning(warnings, `Only the first ${MAX_OPERATIONS} operations were imported.`);
  return operations;
}

function planOpenApiOperation(
  root: Record<string, unknown>,
  operation: Record<string, unknown>,
  method: string,
  path: string,
  pathParameters: ResolvedParameter[],
  schemes: Map<string, Record<string, unknown>>,
  produces: string[],
  consumes: string[],
  warnings: string[],
): SpecPlannedRequest {
  const parameters = mergeParameters(pathParameters, parameterList(root, operation.parameters));
  const pathValues = new Map<string, string>();
  const query: SpecPair[] = [];
  const headers: SpecPair[] = [];
  const notes: string[] = [];
  if (operation.deprecated === true) notes.push("Deprecated.");
  const description = textOf(operation.description);
  if (description) notes.push(description);
  for (const parameter of parameters) {
    if (parameter.location === "path") {
      pathValues.set(parameter.name, explicitValue(root, parameter) ?? `{${parameter.name}}`);
      continue;
    }
    const include = parameter.required || hasExplicitValue(parameter);
    if (!include || parameter.location === "body" || parameter.location === "formData") continue;
    const value = explicitValue(root, parameter) ?? generatedValue(root, parameter) ?? "";
    if (parameter.location === "query") query.push({ name: parameter.name, value });
    if (parameter.location === "header" && !isHopHeader(parameter.name)) headers.push({ name: parameter.name, value });
    if (parameter.location === "cookie") addCookie(headers, parameter.name, value);
  }
  const bodyResult = operationBody(root, operation, parameters, consumes);
  if (bodyResult.body && bodyResult.contentType) addHeader(headers, "Content-Type", bodyResult.contentType);
  const accept = acceptType(root, operation, produces);
  if (accept) addHeader(headers, "Accept", accept);
  applySecurity(securityRequirement(operation, root.security), schemes, headers, query, warnings);
  const tags = stringList(operation.tags);
  const folderName = tags[0] ? cleanName(tags[0]) : "";
  const title = requestTitle(operation.summary, operation.operationId, method, path);
  return {
    title,
    notes: joinNotes(notes),
    tags: mergeTags("swagger-import", tags),
    folderPath: folderName ? [folderName] : [],
    method: method.toUpperCase(),
    url: fillOpenApiPath(path, pathValues),
    query,
    headers,
    body: bodyResult.body,
    substitute: false,
    variables: [],
  };
}

function operationBody(
  root: unknown,
  operation: Record<string, unknown>,
  parameters: ResolvedParameter[],
  consumes: string[],
): { contentType: string | null; body: string } {
  const formData = parameters.filter((parameter) => parameter.location === "formData");
  if (formData.length > 0) return formDataBody(root, formData, consumes);
  const bodyParameter = parameters.find((parameter) => parameter.location === "body");
  if (bodyParameter) {
    const sample = sampleFromSchema(root, bodyParameter.schema, 0, new Set());
    if (sample === undefined) return { contentType: null, body: "" };
    const media = preferJson(consumes) ?? "application/json";
    return { contentType: media, body: formatBody(media, sample) };
  }
  const requestBody = resolveObject(root, operation.requestBody);
  if (!requestBody || !isRecord(requestBody.content)) return { contentType: null, body: "" };
  const selected = selectContent(requestBody.content);
  if (!selected) return { contentType: null, body: "" };
  const example = contentExample(selected.entry);
  const sample = example !== undefined ? example : sampleFromSchema(root, selected.entry.schema, 0, new Set());
  if (sample === undefined) return { contentType: null, body: "" };
  const media = selected.mediaType === "multipart/form-data"
    ? "multipart/form-data; boundary=----witnessform"
    : selected.mediaType;
  return { contentType: media, body: formatBody(selected.mediaType, sample) };
}

function formDataBody(
  root: unknown,
  parameters: ResolvedParameter[],
  consumes: string[],
): { contentType: string | null; body: string } {
  const pairs: SpecPair[] = [];
  let file = false;
  for (const parameter of parameters) {
    const isFile = parameter.source.type === "file" || parameter.schema.type === "file";
    if (isFile) {
      file = true;
      if (parameter.required) pairs.push({ name: parameter.name, value: "" });
      continue;
    }
    if (!parameter.required && !hasExplicitValue(parameter)) continue;
    pairs.push({ name: parameter.name, value: explicitValue(root, parameter) ?? generatedValue(root, parameter) ?? "" });
  }
  const multipart = file || consumes.some((type) => mediaType(type) === "multipart/form-data");
  if (multipart) {
    return { contentType: "multipart/form-data; boundary=----witnessform", body: multipartBody(pairs) };
  }
  return { contentType: "application/x-www-form-urlencoded", body: encodeQuery(pairs) };
}

function acceptType(root: unknown, operation: Record<string, unknown>, produces: string[]): string | null {
  const responses = isRecord(operation.responses) ? operation.responses : null;
  if (responses) {
    const codes = ["200", "201", "202", "204", "default", ...Object.keys(responses)];
    const seen = new Set<string>();
    for (const code of codes) {
      if (seen.has(code)) continue;
      seen.add(code);
      const response = resolveObject(root, responses[code]);
      if (!response || !isRecord(response.content)) continue;
      const types = Object.keys(response.content);
      const json = types.find((type) => mediaType(type).includes("json"));
      const selected = json ?? types[0];
      if (selected) return mediaType(selected);
    }
  }
  return preferJson(produces);
}

function securityRequirement(operation: Record<string, unknown>, globalSecurity: unknown): Record<string, unknown> | null {
  const source = Array.isArray(operation.security) ? operation.security : Array.isArray(globalSecurity) ? globalSecurity : [];
  return source.find(isRecord) ?? null;
}

function securitySchemes(document: Record<string, unknown>): Map<string, Record<string, unknown>> {
  const components = isRecord(document.components) ? document.components : null;
  const source = components && isRecord(components.securitySchemes)
    ? components.securitySchemes
    : isRecord(document.securityDefinitions) ? document.securityDefinitions : {};
  const schemes = new Map<string, Record<string, unknown>>();
  for (const [name, value] of Object.entries(source)) {
    const resolved = resolveObject(document, value);
    if (resolved) schemes.set(name, resolved);
  }
  return schemes;
}

function applySecurity(
  requirement: Record<string, unknown> | null,
  schemes: Map<string, Record<string, unknown>>,
  headers: SpecPair[],
  query: SpecPair[],
  warnings: string[],
): void {
  if (!requirement) return;
  for (const name of Object.keys(requirement)) {
    const scheme = schemes.get(name);
    if (!scheme) {
      pushWarning(warnings, "A security scheme could not be found and was skipped.");
      continue;
    }
    const type = typeof scheme.type === "string" ? scheme.type.toLowerCase() : "";
    const location = typeof scheme.in === "string" ? scheme.in.toLowerCase() : "";
    const httpScheme = typeof scheme.scheme === "string" ? scheme.scheme.toLowerCase() : "";
    if (type === "http" && httpScheme === "basic") {
      addHeader(headers, "Authorization", "Basic ");
      continue;
    }
    if (type === "http" || type === "oauth2" || type === "openidconnect") {
      addHeader(headers, "Authorization", "Bearer ");
      continue;
    }
    if (type === "basic") {
      addHeader(headers, "Authorization", "Basic ");
      continue;
    }
    if (type === "apikey") {
      const key = typeof scheme.name === "string" ? scheme.name.trim() : "";
      if (!key) continue;
      if (location === "query") query.push({ name: key, value: "" });
      else if (location === "cookie") addCookie(headers, key, "");
      else addHeader(headers, key, "");
    }
  }
}

function parameterList(root: unknown, value: unknown): ResolvedParameter[] {
  if (!Array.isArray(value)) return [];
  const parameters: ResolvedParameter[] = [];
  for (const entry of value) {
    const resolved = resolveObject(root, entry);
    if (!resolved || typeof resolved.name !== "string" || typeof resolved.in !== "string") continue;
    parameters.push({
      name: resolved.name,
      location: resolved.in,
      required: resolved.in === "path" || resolved.required === true,
      schema: parameterSchema(resolved),
      source: resolved,
    });
  }
  return parameters;
}

function mergeParameters(parent: ResolvedParameter[], child: ResolvedParameter[]): ResolvedParameter[] {
  const merged = new Map<string, ResolvedParameter>();
  for (const parameter of [...parent, ...child]) {
    merged.set(`${parameter.location}:${parameter.name}`.toLowerCase(), parameter);
  }
  return [...merged.values()];
}

function parameterSchema(parameter: Record<string, unknown>): Record<string, unknown> {
  if (isRecord(parameter.schema)) return parameter.schema;
  if (isRecord(parameter.content)) {
    const entry = Object.values(parameter.content).find(isRecord);
    if (entry && isRecord(entry.schema)) return entry.schema;
  }
  const schema: Record<string, unknown> = {};
  for (const key of ["type", "items", "format", "enum", "default", "example", "minimum"] as const) {
    if (key in parameter) schema[key] = parameter[key];
  }
  return schema;
}

function hasExplicitValue(parameter: ResolvedParameter): boolean {
  const source = parameter.source;
  if (source.example !== undefined && source.example !== null) return true;
  if (source["x-example"] !== undefined && source["x-example"] !== null) return true;
  if (source.default !== undefined && source.default !== null) return true;
  const schema = parameter.schema;
  if (schema.example !== undefined && schema.example !== null) return true;
  if (schema.default !== undefined && schema.default !== null) return true;
  if (schema.const !== undefined && schema.const !== null) return true;
  return Array.isArray(schema.enum) && schema.enum.length > 0;
}

function explicitValue(root: unknown, parameter: ResolvedParameter): string | undefined {
  if (!hasExplicitValue(parameter)) return undefined;
  const direct = [parameter.source.example, parameter.source["x-example"], parameter.source.default]
    .find((value) => value !== undefined && value !== null);
  if (direct !== undefined) return scalarString(direct);
  const sample = sampleFromSchema(root, parameter.schema, 0, new Set());
  if (sample === undefined || sample === null) return undefined;
  return scalarString(sample);
}

function generatedValue(root: unknown, parameter: ResolvedParameter): string | undefined {
  const sample = sampleFromSchema(root, parameter.schema, 0, new Set());
  if (sample === undefined || sample === null) return parameter.name;
  return scalarString(sample);
}

function fillOpenApiPath(template: string, values: Map<string, string>): string {
  return template
    .split("/")
    .map((segment, index) => index === 0 ? "" : encodeTemplateSegment(segment, values))
    .join("/") || "/";
}

function encodeTemplateSegment(segment: string, values: Map<string, string>): string {
  return segment.replace(/\{([^{}]+)\}|[^A-Za-z0-9\-._~!$&'()*+,;=:@]/g, (piece, name: string | undefined) => {
    if (name === undefined) return percentEncode(piece);
    const value = values.get(name);
    if (value === undefined || /^\{\s*[^{}]+\s*\}$/.test(value)) return `{${name}}`;
    return encodePathSegment(value);
  });
}

function sampleFromSchema(root: unknown, schema: unknown, depth: number, seen: Set<string>): unknown {
  if (depth > 6 || !isRecord(schema)) return undefined;
  if (typeof schema.$ref === "string") {
    if (!schema.$ref.startsWith("#/") || seen.has(schema.$ref)) return undefined;
    const target = getPointer(root, schema.$ref);
    if (!isRecord(target)) return undefined;
    const siblings = { ...schema };
    delete siblings.$ref;
    seen.add(schema.$ref);
    const sample = sampleFromSchema(root, { ...target, ...siblings }, depth + 1, seen);
    seen.delete(schema.$ref);
    return sample;
  }
  if (schema.example !== undefined && schema.example !== null) return schema.example;
  if (schema.default !== undefined && schema.default !== null) return schema.default;
  if ("const" in schema && schema.const !== undefined) return schema.const;
  if (Array.isArray(schema.enum) && schema.enum.length > 0) {
    return schema.enum.find((item) => item !== null) ?? schema.enum[0];
  }
  if (Array.isArray(schema.allOf) && schema.allOf.length > 0) {
    const merged: Record<string, unknown> = {};
    let object = false;
    for (const part of schema.allOf) {
      const sample = sampleFromSchema(root, part, depth + 1, seen);
      if (isRecord(sample)) {
        Object.assign(merged, sample);
        object = true;
      } else if (!object && sample !== undefined) return sample;
    }
    if (object) return merged;
  }
  if (Array.isArray(schema.oneOf) && schema.oneOf.length > 0) return sampleFromSchema(root, schema.oneOf[0], depth + 1, seen);
  if (Array.isArray(schema.anyOf) && schema.anyOf.length > 0) return sampleFromSchema(root, schema.anyOf[0], depth + 1, seen);
  const types = schemaTypes(schema);
  if (isRecord(schema.properties) || types.includes("object")) {
    const properties = isRecord(schema.properties) ? schema.properties : {};
    const required = Array.isArray(schema.required)
      ? schema.required.filter((key): key is string => typeof key === "string" && key in properties)
      : [];
    const names = [...required, ...Object.keys(properties).filter((key) => !required.includes(key))].slice(0, 24);
    const result: Record<string, unknown> = {};
    for (const name of names) {
      const sample = sampleFromSchema(root, properties[name], depth + 1, seen);
      if (sample !== undefined) result[name] = sample;
    }
    return result;
  }
  if (types.includes("array") || "items" in schema) {
    const item = sampleFromSchema(root, schema.items, depth + 1, seen);
    return item === undefined ? [] : [item];
  }
  if (types.includes("integer") || types.includes("number")) return typeof schema.minimum === "number" ? schema.minimum : 0;
  if (types.includes("boolean")) return true;
  if (types.includes("null")) return null;
  return stringSample(typeof schema.format === "string" ? schema.format : "");
}

function contentExample(entry: Record<string, unknown>): unknown {
  if (entry.example !== undefined) return entry.example;
  if (!isRecord(entry.examples)) return undefined;
  for (const example of Object.values(entry.examples)) {
    if (isRecord(example) && "value" in example) return example.value;
  }
  return undefined;
}

function selectContent(content: Record<string, unknown>): { mediaType: string; entry: Record<string, unknown> } | null {
  const keys = Object.keys(content);
  const preferred = keys.find((key) => mediaType(key) === "application/json")
    ?? keys.find((key) => mediaType(key).endsWith("+json"))
    ?? keys.find((key) => mediaType(key) === "application/x-www-form-urlencoded")
    ?? keys.find((key) => mediaType(key) === "multipart/form-data")
    ?? keys.find((key) => mediaType(key) === "text/plain")
    ?? keys[0];
  const entry = preferred ? content[preferred] : undefined;
  if (!preferred || !isRecord(entry)) return null;
  return { mediaType: mediaType(preferred), entry };
}

function formatBody(media: string, sample: unknown): string {
  if (typeof sample === "string" && !media.includes("json")) return sample;
  if (media === "application/x-www-form-urlencoded" && isRecord(sample)) {
    return encodeQuery(Object.entries(sample).map(([name, value]) => ({ name, value: scalarString(value) })));
  }
  if (media === "multipart/form-data" && isRecord(sample)) {
    return multipartBody(Object.entries(sample).map(([name, value]) => ({ name, value: scalarString(value) })));
  }
  if (typeof sample === "string") return sample;
  return JSON.stringify(sample, null, 2);
}

function isPostmanCollection(document: Record<string, unknown>): boolean {
  const info = isRecord(document.info) ? document.info : null;
  const schema = info && typeof info.schema === "string" ? info.schema : "";
  if (schema.includes("schema.getpostman.com")) return true;
  return Boolean(info && typeof info.name === "string" && Array.isArray(document.item));
}

function walkPostmanItems(
  value: unknown,
  folderPath: string[],
  variables: SpecVariable[],
  auth: PostmanAuth,
  warnings: string[],
  limit: { remaining: number; truncated: boolean },
): SpecPlannedRequest[] {
  if (!Array.isArray(value)) return [];
  const operations: SpecPlannedRequest[] = [];
  for (const entry of value) {
    if (!isRecord(entry)) continue;
    if (limit.remaining <= 0) {
      limit.truncated = true;
      break;
    }
    const name = textOf(entry.name) || "Untitled";
    if (Array.isArray(entry.item)) {
      const nextAuth = effectiveAuth(entry.auth, auth);
      const nextVariables = mergeVariables(variables, entry.variable);
      operations.push(...walkPostmanItems(entry.item, [...folderPath, name], nextVariables, nextAuth, warnings, limit));
      continue;
    }
    const request = isRecord(entry.request) ? entry.request : null;
    if (!request) continue;
    operations.push(planPostmanRequest(entry, request, folderPath, variables, effectiveAuth(request.auth ?? entry.auth, auth), warnings));
    limit.remaining -= 1;
  }
  return operations;
}

function planPostmanRequest(
  item: Record<string, unknown>,
  request: Record<string, unknown>,
  folderPath: string[],
  variables: SpecVariable[],
  auth: PostmanAuth,
  warnings: string[],
): SpecPlannedRequest {
  const notes: string[] = [];
  const description = textOf(request.description) || textOf(item.description);
  if (description) notes.push(description);
  const headers = postmanHeaders(request.header);
  const query: SpecPair[] = [];
  applyPostmanAuth(auth, variables, headers, query, notes, warnings);
  const body = postmanBody(request.body, notes);
  if (body.contentType) addHeader(headers, "Content-Type", body.contentType);
  const placed = placeFolder(folderPath, textOf(item.name) || requestTitle(undefined, undefined, textOf(request.method) || "GET", "/"));
  return {
    title: placed.title,
    notes: joinNotes(notes),
    tags: ["postman-import"],
    folderPath: placed.folderPath,
    method: (textOf(request.method) || "GET").toUpperCase(),
    url: postmanUrl(request.url),
    query,
    headers,
    body: body.body,
    substitute: true,
    variables,
  };
}

function postmanUrl(value: unknown): string {
  if (typeof value === "string") return value.trim();
  if (!isRecord(value)) return "/";
  const variables = Array.isArray(value.variable) ? value.variable : [];
  const query = encodeQuery(pairList(value.query));
  const raw = typeof value.raw === "string" ? value.raw.trim() : "";
  const host = Array.isArray(value.host) ? value.host.map((part) => String(part)) : [];
  if (host.length === 0) {
    const text = replaceDefinedColonVars(raw || "/", variables);
    if (!query) return text;
    return appendQuery(text.split("?")[0] || "/", "", query);
  }
  const path = Array.isArray(value.path)
    ? value.path.map((part) => encodePostmanSegment(replaceColonVar(String(part), variables))).filter(Boolean)
    : [];
  const hostText = host.join(".");
  const protocol = typeof value.protocol === "string" ? value.protocol : "";
  const port = value.port === undefined || value.port === null || value.port === "" ? "" : `:${value.port}`;
  const origin = protocol && !hostText.includes("://") && !hostText.startsWith("{{")
    ? `${protocol}://${hostText}${port}`
    : hostText;
  const suffix = path.length > 0 ? `/${path.join("/")}` : "";
  if (query) return appendQuery(`${origin}${suffix}`, "", query);
  const rawQuery = raw.includes("?") ? raw.slice(raw.indexOf("?") + 1).split("#")[0] ?? "" : "";
  return appendQuery(`${origin}${suffix}`, "", rawQuery);
}

function postmanHeaders(value: unknown): SpecPair[] {
  return pairList(value).filter((pair) => pair.name.trim());
}

function postmanBody(value: unknown, notes: string[]): { body: string; contentType: string | null } {
  if (!isRecord(value) || value.disabled === true) return { body: "", contentType: null };
  const mode = typeof value.mode === "string" ? value.mode : "";
  if (mode === "raw") {
    const language = isRecord(value.options) && isRecord(value.options.raw) && typeof value.options.raw.language === "string"
      ? value.options.raw.language
      : "";
    return { body: typeof value.raw === "string" ? value.raw : "", contentType: contentTypeForLanguage(language) };
  }
  if (mode === "urlencoded") {
    return { body: encodeQuery(pairList(value.urlencoded)), contentType: "application/x-www-form-urlencoded" };
  }
  if (mode === "formdata") {
    const pairs = pairList(value.formdata);
    if (Array.isArray(value.formdata) && value.formdata.some((entry) => isRecord(entry) && entry.type === "file")) {
      notes.push("A file field was left empty.");
    }
    return { body: multipartBody(pairs), contentType: "multipart/form-data; boundary=----witnessform" };
  }
  if (mode === "graphql" && isRecord(value.graphql)) {
    const query = typeof value.graphql.query === "string" ? value.graphql.query : "";
    const variables = typeof value.graphql.variables === "string" && value.graphql.variables.trim()
      ? parseJsonOrString(value.graphql.variables)
      : value.graphql.variables ?? {};
    return { body: JSON.stringify({ query, variables }, null, 2), contentType: "application/json" };
  }
  if (mode === "file") {
    notes.push("File body was not imported.");
    return { body: "", contentType: null };
  }
  return { body: "", contentType: null };
}

type PostmanAuth = {
  kind: "none" | "bearer" | "basic" | "apikey" | "oauth2" | "other";
  token: string;
  username: string;
  password: string;
  key: string;
  value: string;
  placement: "header" | "query";
  label: string;
};

function readAuth(value: unknown): PostmanAuth {
  const empty: PostmanAuth = { kind: "none", token: "", username: "", password: "", key: "", value: "", placement: "header", label: "" };
  if (!isRecord(value) || typeof value.type !== "string") return { ...empty, kind: "none" };
  const type = value.type.toLowerCase();
  if (type === "noauth") return empty;
  if (type === "bearer") return { ...empty, kind: "bearer", token: authField(value.bearer, "token") };
  if (type === "basic") {
    return { ...empty, kind: "basic", username: authField(value.basic, "username"), password: authField(value.basic, "password") };
  }
  if (type === "apikey") {
    return {
      ...empty,
      kind: "apikey",
      key: authField(value.apikey, "key"),
      value: authField(value.apikey, "value"),
      placement: authField(value.apikey, "in").toLowerCase() === "query" ? "query" : "header",
    };
  }
  if (type === "oauth2" || type === "oauth1") {
    return { ...empty, kind: "oauth2", token: authField(value.oauth2 ?? value.oauth1, "accessToken") };
  }
  if (type === "inherit") return { ...empty, kind: "none" };
  return { ...empty, kind: "other", label: type };
}

function effectiveAuth(value: unknown, parent: PostmanAuth): PostmanAuth {
  if (value === undefined || value === null) return parent;
  if (!isRecord(value) || value.type === "inherit" || typeof value.type !== "string") return parent;
  return readAuth(value);
}

function applyPostmanAuth(
  auth: PostmanAuth,
  variables: SpecVariable[],
  headers: SpecPair[],
  query: SpecPair[],
  notes: string[],
  warnings: string[],
): void {
  if (auth.kind === "none") return;
  if (auth.kind === "other") {
    notes.push(`Auth type ${auth.label} was not converted.`);
    pushWarning(warnings, "Some Postman auth types were not converted.");
    return;
  }
  if (auth.kind === "bearer" || auth.kind === "oauth2") {
    addHeader(headers, "Authorization", auth.token ? `Bearer ${auth.token}` : "Bearer ");
    return;
  }
  if (auth.kind === "basic") {
    const known = new Map(variables.filter((variable) => variable.value).map((variable) => [variable.name.toLowerCase(), variable.value]));
    const username = substitute(auth.username, known, "");
    const password = substitute(auth.password, known, "");
    const ready = Boolean(username || password) && !username.includes("{{") && !password.includes("{{");
    addHeader(headers, "Authorization", ready ? `Basic ${basicToken(username, password)}` : "Basic ");
    return;
  }
  if (!auth.key) return;
  if (auth.placement === "query") query.push({ name: auth.key, value: auth.value });
  else addHeader(headers, auth.key, auth.value);
}

function emptyAuth(): PostmanAuth {
  return { kind: "none", token: "", username: "", password: "", key: "", value: "", placement: "header", label: "" };
}

function authField(value: unknown, key: string): string {
  if (!Array.isArray(value)) return "";
  for (const entry of value) {
    if (!isRecord(entry)) continue;
    if (String(entry.key ?? "").toLowerCase() === key.toLowerCase()) return entry.value === undefined || entry.value === null ? "" : String(entry.value);
  }
  return "";
}

function pairList(value: unknown): SpecPair[] {
  if (!Array.isArray(value)) return [];
  const pairs: SpecPair[] = [];
  for (const entry of value) {
    if (!isRecord(entry) || entry.disabled === true) continue;
    const name = typeof entry.key === "string" ? entry.key : typeof entry.name === "string" ? entry.name : "";
    if (!name.trim()) continue;
    const field = entry.value === undefined || entry.value === null ? "" : String(entry.value);
    pairs.push({ name: name.trim(), value: field });
  }
  return pairs;
}

function readVariableList(value: unknown): SpecVariable[] {
  if (!Array.isArray(value)) return [];
  const variables: SpecVariable[] = [];
  for (const entry of value) {
    if (!isRecord(entry)) continue;
    const name = typeof entry.key === "string" ? entry.key.trim() : typeof entry.name === "string" ? entry.name.trim() : "";
    if (!name) continue;
    variables.push({ name, value: entry.value === undefined || entry.value === null ? "" : scalarString(entry.value), hint: "" });
  }
  return variables;
}

function mergeVariables(parent: SpecVariable[], value: unknown): SpecVariable[] {
  const merged = new Map(parent.map((variable) => [variable.name.toLowerCase(), variable]));
  for (const variable of readVariableList(value)) merged.set(variable.name.toLowerCase(), variable);
  return [...merged.values()];
}

function replaceColonVar(segment: string, variables: unknown[]): string {
  return segment.replace(/:([A-Za-z_][A-Za-z0-9_]*)/g, (match, name: string) => {
    const value = findVariable(variables, name);
    if (value) return value;
    return `{{${name}}}`;
  });
}

function replaceDefinedColonVars(value: string, variables: unknown[]): string {
  return value.replace(/:([A-Za-z_][A-Za-z0-9_]*)/g, (match, name: string) => findVariable(variables, name) || match);
}

function findVariable(variables: unknown[], name: string): string {
  if (!Array.isArray(variables)) return "";
  for (const entry of variables) {
    if (!isRecord(entry)) continue;
    const key = typeof entry.key === "string" ? entry.key : "";
    if (key.toLowerCase() === name.toLowerCase()) return entry.value === undefined || entry.value === null ? "" : String(entry.value);
  }
  return "";
}

function collectUrlVariables(operations: SpecPlannedRequest[]): SpecVariable[] {
  const order: string[] = [];
  const grouped = new Map<string, { name: string; values: Set<string> }>();
  for (const operation of operations) {
    for (const name of placeholderNames(operation.url)) {
      if (isBaseAlias(name)) continue;
      const key = name.toLowerCase();
      const defined = operation.variables.find((variable) => variable.name.toLowerCase() === key);
      const group = grouped.get(key);
      if (!group) {
        order.push(key);
        grouped.set(key, { name, values: new Set([defined?.value ?? ""]) });
      } else {
        group.values.add(defined?.value ?? "");
      }
    }
  }
  return order.flatMap((key) => {
    const group = grouped.get(key);
    if (!group || group.values.size !== 1) return [];
    return [{ name: group.name, value: [...group.values][0] ?? "", hint: "" }];
  });
}

function postmanBaseUrl(variables: SpecVariable[], operations: SpecPlannedRequest[]): string {
  const alias = variables.find((variable) => isBaseAlias(variable.name) && variable.value.trim());
  if (alias) return alias.value.trim();
  const counts = new Map<string, number>();
  for (const operation of operations) {
    const parsed = parseHttpUrl(operation.url);
    if (!parsed) continue;
    const origin = `${parsed.tls ? "https" : "http"}://${parsed.host}`;
    counts.set(origin, (counts.get(origin) ?? 0) + 1);
  }
  let best = "";
  let bestCount = 0;
  for (const [origin, count] of counts) {
    if (count > bestCount) {
      best = origin;
      bestCount = count;
    }
  }
  return best;
}

function placeholderNames(value: string): string[] {
  return [...value.matchAll(/\{\{\s*([^{}]+?)\s*\}\}/g)].map((match) => match[1]?.trim() ?? "").filter(Boolean);
}

function isBaseAlias(name: string): boolean {
  const normalized = name.toLowerCase().replace(/[_-]/g, "");
  return normalized === "baseurl" || normalized === "baseuri" || normalized === "hosturl";
}

function placeFolder(folderPath: string[], title: string): { folderPath: string[]; title: string } {
  const clean = folderPath.map((segment) => cleanName(segment)).filter(Boolean);
  const requestTitleText = cleanName(title, "Untitled request");
  if (clean.length <= MAX_FOLDER_CHILDREN) return { folderPath: clean, title: requestTitleText.slice(0, 180) };
  const extra = clean.slice(MAX_FOLDER_CHILDREN).join(" / ");
  return { folderPath: clean.slice(0, MAX_FOLDER_CHILDREN), title: `${extra} / ${requestTitleText}`.slice(0, 180) };
}

function resolveOperation(
  operation: SpecPlannedRequest,
  baseUrl: string,
  confirmation: SpecVariable[],
): { tls: boolean; host: string; target: string; headers: SpecPair[]; body: string } {
  const variables = new Map<string, string>();
  for (const variable of operation.variables) {
    if (variable.value) variables.set(variable.name.toLowerCase(), variable.value);
  }
  for (const variable of confirmation) variables.set(variable.name.toLowerCase(), variable.value);
  const headers = operation.headers.map((header) => ({
    name: header.name,
    value: operation.substitute ? substitute(header.value, variables, baseUrl) : header.value,
  }));
  const body = operation.substitute ? substitute(operation.body, variables, baseUrl) : operation.body;
  const extraQuery = encodeQuery(operation.query.map((pair) => ({
    name: operation.substitute ? substitute(pair.name, variables, baseUrl) : pair.name,
    value: operation.substitute ? substitute(pair.value, variables, baseUrl) : pair.value,
  })));
  const url = operation.substitute ? substitute(operation.url, variables, baseUrl) : operation.url;
  const absolute = parseHttpUrl(url);
  if (absolute) {
    if (absolute.host.includes("{{")) throw new Error("Fill in the variables used in the request URLs before importing.");
    return { tls: absolute.tls, host: absolute.host, target: appendQuery(absolute.path, absolute.query, extraQuery), headers, body };
  }
  const base = parseHttpUrl(baseUrl);
  if (!base) throw new Error("Enter a base URL with an http or https host.");
  const splitAt = url.indexOf("?");
  const rawPath = splitAt >= 0 ? url.slice(0, splitAt) : url;
  const rawQuery = splitAt >= 0 ? url.slice(splitAt + 1) : "";
  const basePath = base.path === "/" ? "" : base.path.replace(/\/+$/, "");
  const operationPath = rawPath.startsWith("/") ? rawPath : `/${rawPath}`;
  const combined = `${basePath}${operationPath}`.replace(/\/{2,}/g, "/") || "/";
  return { tls: base.tls, host: base.host, target: appendQuery(combined, rawQuery, extraQuery), headers, body };
}

function substitute(value: string, variables: Map<string, string>, baseUrl: string): string {
  let current = value;
  for (let pass = 0; pass < 5; pass += 1) {
    const next = current.replace(/\{\{\s*([^{}]+?)\s*\}\}/g, (match, rawName: string) => {
      const name = rawName.trim();
      if (isBaseAlias(name)) return baseUrl.trim().replace(/\/+$/, "") || match;
      const found = variables.get(name.toLowerCase());
      return found || match;
    });
    if (next === current) return current;
    current = next;
  }
  return current;
}

function renderHttp(method: string, host: string, target: string, headers: SpecPair[], body: string): string {
  const lines = [`${safeMethod(method)} ${safeTarget(target)} HTTP/1.1`, `Host: ${cleanHeaderValue(host).trim()}`];
  const seen = new Set<string>(["host"]);
  for (const header of headers) {
    const name = cleanHeaderName(header.name);
    if (!name) continue;
    const key = name.toLowerCase();
    if (key === "host" || key === "content-length" || seen.has(key)) continue;
    seen.add(key);
    lines.push(`${name}: ${cleanHeaderValue(header.value)}`);
  }
  const payload = body.replace(/\u0000/g, "");
  if (payload) lines.push(`Content-Length: ${new TextEncoder().encode(payload).length}`);
  return `${lines.join("\r\n")}\r\n\r\n${payload}`;
}

function organizerItem(
  operation: SpecPlannedRequest,
  folderId: string,
  raw: string,
  tls: boolean,
  host: string,
  target: string,
  source: string,
  now: string,
): OrganizerItem {
  return {
    id: createId(),
    title: operation.title,
    folderId,
    stageId: null,
    request: new TextEncoder().encode(raw),
    response: new Uint8Array(),
    tls,
    source,
    method: safeMethod(operation.method),
    host,
    path: target,
    status: null,
    notes: operation.notes,
    tags: operation.tags,
    createdAt: now,
    updatedAt: now,
  };
}

function ensureFolder(
  folders: OrganizerFolder[],
  index: Map<string, string>,
  parentId: string,
  name: string,
  now: string,
): string {
  const key = `${parentId}\n${name.toLowerCase()}`;
  const existing = index.get(key);
  if (existing) return existing;
  const id = createId();
  folders.push({ id, name, parentId, createdAt: now, updatedAt: now });
  index.set(key, id);
  return id;
}

function resolveObject(root: unknown, value: unknown): Record<string, unknown> | null {
  let current = value;
  const seen = new Set<string>();
  for (let hop = 0; hop < 8; hop += 1) {
    if (!isRecord(current)) return null;
    if (typeof current.$ref !== "string") return current;
    if (!current.$ref.startsWith("#/")) return current;
    if (seen.has(current.$ref)) return null;
    seen.add(current.$ref);
    const next = getPointer(root, current.$ref);
    if (!isRecord(next)) return null;
    const siblings = { ...current };
    delete siblings.$ref;
    current = { ...next, ...siblings };
  }
  return null;
}

function collectRemoteRefs(root: unknown, value: unknown, into: Set<string>, seen: Set<string>, depth: number): void {
  if (depth > 10) return;
  if (Array.isArray(value)) {
    for (const item of value) collectRemoteRefs(root, item, into, seen, depth + 1);
    return;
  }
  if (!isRecord(value)) return;
  if (typeof value.$ref === "string") {
    if (value.$ref.startsWith("#/")) {
      if (!seen.has(value.$ref)) {
        seen.add(value.$ref);
        collectRemoteRefs(root, getPointer(root, value.$ref), into, seen, depth + 1);
      }
    } else {
      into.add(value.$ref);
    }
  }
  for (const [key, child] of Object.entries(value)) {
    if (key === "$ref") continue;
    collectRemoteRefs(root, child, into, seen, depth + 1);
  }
}

function getPointer(root: unknown, ref: string): unknown {
  if (!ref.startsWith("#/")) return undefined;
  let current = root;
  for (const segment of ref.slice(2).split("/").map(unescapePointer)) {
    if (Array.isArray(current)) {
      const index = Number(segment);
      if (!Number.isInteger(index) || index < 0) return undefined;
      current = current[index];
    } else if (isRecord(current)) {
      current = current[segment];
    } else {
      return undefined;
    }
    if (current === undefined) return undefined;
  }
  return current;
}

function unescapePointer(segment: string): string {
  let decoded = segment;
  try {
    decoded = decodeURIComponent(segment);
  } catch {
    decoded = segment;
  }
  return decoded.replace(/~1/g, "/").replace(/~0/g, "~");
}

function parseHttpUrl(value: string): ParsedHttpUrl | null {
  const match = /^(https?):\/\/([^/?#\s]+)([^?#\s]*)(?:\?([^#\s]*))?$/i.exec(value.trim());
  if (!match?.[1] || !match[2]) return null;
  const host = authorityHost(match[2]);
  if (!host) return null;
  const path = match[3] && match[3] !== "" ? (match[3].startsWith("/") ? match[3] : `/${match[3]}`) : "/";
  return { tls: match[1].toLowerCase() === "https", host, path, query: match[4] ?? "" };
}

function authorityHost(authority: string): string | null {
  const at = authority.lastIndexOf("@");
  const host = at >= 0 ? authority.slice(at + 1) : authority;
  if (!host || /[\s/@]/.test(host)) return null;
  return host;
}

function appendQuery(path: string, existing: string, extra: string): string {
  const query = [existing, extra].filter(Boolean).join("&");
  return query ? `${path}?${query}` : path;
}

function encodeQuery(pairs: SpecPair[]): string {
  return pairs
    .filter((pair) => pair.name.trim())
    .map((pair) => `${encodeURIComponent(pair.name)}=${encodeURIComponent(pair.value)}`)
    .join("&");
}

function encodePathSegment(segment: string): string {
  return segment.replace(/[^A-Za-z0-9\-._~!$&'()*+,;=:@]/g, percentEncode);
}

function encodePostmanSegment(segment: string): string {
  return segment.replace(/\{\{[\s\S]*?\}\}|[^A-Za-z0-9\-._~!$&'()*+,;=:@]/g, (piece) => (
    piece.startsWith("{") ? piece : percentEncode(piece)
  ));
}

function percentEncode(value: string): string {
  return Array.from(new TextEncoder().encode(value))
    .map((byte) => `%${byte.toString(16).toUpperCase().padStart(2, "0")}`)
    .join("");
}

function multipartBody(pairs: SpecPair[]): string {
  const parts = pairs.map((pair) => (
    `------witnessform\r\nContent-Disposition: form-data; name="${pair.name.replace(/"/g, "")}"\r\n\r\n${pair.value}\r\n`
  ));
  return `${parts.join("")}------witnessform--\r\n`;
}

function addHeader(headers: SpecPair[], name: string, value: string): void {
  if (headers.some((header) => header.name.toLowerCase() === name.toLowerCase())) return;
  headers.push({ name, value });
}

function addCookie(headers: SpecPair[], name: string, value: string): void {
  const piece = `${name}=${value}`;
  const existing = headers.find((header) => header.name.toLowerCase() === "cookie");
  if (!existing) {
    headers.push({ name: "Cookie", value: piece });
    return;
  }
  existing.value = existing.value ? `${existing.value}; ${piece}` : piece;
}

function contentTypeForLanguage(language: string): string | null {
  switch (language.toLowerCase()) {
    case "json": return "application/json";
    case "xml": return "application/xml";
    case "html": return "text/html";
    case "text": return "text/plain";
    case "javascript": return "application/javascript";
    default: return null;
  }
}

function preferJson(types: string[]): string | null {
  if (types.length === 0) return null;
  return mediaType(types.find((type) => mediaType(type).includes("json")) ?? types[0] ?? "");
}

function mediaType(value: string): string {
  return value.split(";", 1)[0]?.trim().toLowerCase() ?? "";
}

function schemaTypes(schema: Record<string, unknown>): string[] {
  if (typeof schema.type === "string") return [schema.type];
  if (Array.isArray(schema.type)) return schema.type.filter((item): item is string => typeof item === "string");
  return [];
}

function stringSample(format: string): string {
  switch (format) {
    case "date-time": return "2020-01-01T00:00:00Z";
    case "date": return "2020-01-01";
    case "email": return "user@example.com";
    case "uuid": return "00000000-0000-0000-0000-000000000000";
    case "uri":
    case "url":
    case "uri-reference": return "https://example.com";
    default: return "string";
  }
}

function requestTitle(summary: unknown, operationId: unknown, method: string, path: string): string {
  const summaryText = textOf(summary).replace(/\s+/g, " ").trim();
  if (summaryText) return summaryText.slice(0, 180);
  if (typeof operationId === "string" && operationId.trim()) return operationId.trim().slice(0, 180);
  return `${safeMethod(method)} ${path}`.slice(0, 180);
}

function mergeTags(required: string, extra: string[]): string[] {
  const tags = [required];
  const seen = new Set<string>([required.toLowerCase()]);
  for (const tag of extra) {
    const trimmed = tag.trim().slice(0, 60);
    const key = trimmed.toLowerCase();
    if (!trimmed || seen.has(key)) continue;
    seen.add(key);
    tags.push(trimmed);
    if (tags.length >= 32) break;
  }
  return tags;
}

function joinNotes(parts: string[]): string {
  return parts.map((part) => part.trim()).filter(Boolean).join("\n\n").slice(0, 4000);
}

function stringList(value: unknown): string[] {
  if (!Array.isArray(value)) return [];
  return value.filter((item): item is string => typeof item === "string" && item.trim() !== "").map((item) => item.trim());
}

function textOf(value: unknown): string {
  if (typeof value === "string") return value.trim();
  if (isRecord(value) && typeof value.content === "string") return value.content.trim();
  return "";
}

function scalarString(value: unknown): string {
  if (typeof value === "string") return value;
  if (typeof value === "number" || typeof value === "boolean") return String(value);
  if (value === undefined || value === null) return "";
  return JSON.stringify(value);
}

function parseJsonOrString(value: string): unknown {
  try {
    return JSON.parse(value) as unknown;
  } catch {
    return value;
  }
}

function cleanName(value: string, fallback = ""): string {
  const cleaned = value.replace(/[\u0000-\u001f]/g, " ").replace(/\s+/g, " ").trim().slice(0, 120);
  return cleaned || fallback;
}

function cleanHeaderName(name: string): string | null {
  const trimmed = name.trim();
  return /^[!#$%&'*+.^_`|~0-9A-Za-z-]+$/.test(trimmed) ? trimmed : null;
}

function cleanHeaderValue(value: string): string {
  return value.replace(/[\u0000\r\n]+/g, " ").replace(/^\s+/, "");
}

function safeMethod(method: string): string {
  const upper = method.trim().toUpperCase() || "GET";
  return /^[!#$%&'*+.^_`|~0-9A-Za-z-]+$/.test(upper) ? upper : "GET";
}

function safeTarget(target: string): string {
  const cleaned = target.replace(/[\u0000\r\n\s]/g, "");
  return cleaned.startsWith("/") ? cleaned : `/${cleaned}`;
}

function isHopHeader(name: string): boolean {
  const key = name.toLowerCase();
  return key === "host" || key === "content-length" || key === "transfer-encoding";
}

function pushWarning(warnings: string[], message: string): void {
  if (!warnings.includes(message) && warnings.length < 12) warnings.push(message);
}

function createId(): string {
  if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function") return crypto.randomUUID();
  return `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function basicToken(username: string, password: string): string {
  const bytes = new TextEncoder().encode(`${username}:${password}`);
  let binary = "";
  for (const byte of bytes) binary += String.fromCharCode(byte);
  return btoa(binary);
}
