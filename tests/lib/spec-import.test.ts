import assert from "node:assert/strict";
import { describe, test } from "node:test";

import type { SpecImportOptions } from "$lib/spec-import";
import type { OrganizerBundle } from "$lib/types";
import {
  buildSpecImportBundle,
  fillServerTemplate,
  isImportableBaseUrl,
  parseSpecDocument,
  uniqueRootFolderName,
} from "$lib/spec-import";

import type { ParsedHttpMessage } from "../support/http";
import { headerValue, headerValues, readHttpMessage } from "../support/http";

const BASE_URL = "https://api.example.com";
const POSTMAN_SCHEMA = "https://schema.getpostman.com/json/collection/v2.1.0/collection.json";
const MAX_SPEC_CHARS = 8 * 1024 * 1024;

type Existing = { name: string; parentId: string | null }[];

function openApi(paths: Record<string, unknown>, extra: Record<string, unknown> = {}): string {
  return JSON.stringify({
    openapi: "3.0.3",
    info: { title: "Accounts API", version: "1.0.0" },
    servers: [{ url: BASE_URL }],
    paths,
    ...extra,
  });
}

function swagger(paths: Record<string, unknown>, extra: Record<string, unknown> = {}): string {
  return JSON.stringify({
    swagger: "2.0",
    info: { title: "Accounts API", version: "1.0.0" },
    host: "api.example.com",
    schemes: ["https"],
    paths,
    ...extra,
  });
}

function postman(item: unknown[], extra: Record<string, unknown> = {}): string {
  return JSON.stringify({ info: { name: "Accounts", schema: POSTMAN_SCHEMA }, item, ...extra });
}

function postmanRequest(name: string, request: Record<string, unknown>): Record<string, unknown> {
  return { name, request: { method: "GET", ...request } };
}

function importSpec(text: string, options: Partial<SpecImportOptions> = {}, existing: Existing = []): OrganizerBundle {
  const draft = parseSpecDocument(text);
  return buildSpecImportBundle(
    draft,
    { folderName: draft.folderName, baseUrl: draft.baseUrl, variables: draft.variables, ...options },
    existing,
  );
}

function importRequest(text: string, options: Partial<SpecImportOptions> = {}): ParsedHttpMessage {
  const items = importSpec(text, options).items;
  assert.equal(items.length, 1, "expected the spec to produce exactly one request");
  return readHttpMessage(items[0].request);
}

function target(request: ParsedHttpMessage): string {
  return request.startLine.split(" ")[1] ?? "";
}

function jsonBody(request: ParsedHttpMessage): unknown {
  return JSON.parse(request.body);
}

describe("parseSpecDocument", () => {
  describe("identifies the format and version", () => {
    const cases = [
      { name: "OpenAPI 3.1", text: openApi({ "/users": { get: {} } }, { openapi: "3.1.0" }), label: "OpenAPI 3.1.0" },
      { name: "Swagger 2", text: swagger({ "/users": { get: {} } }), label: "Swagger 2.0" },
      { name: "Postman 2.1", text: postman([postmanRequest("List users", { url: `${BASE_URL}/users` })]), label: "Postman Collection 2.1" },
    ];

    for (const { name, text, label } of cases) {
      test(name, () => {
        assert.equal(parseSpecDocument(text).formatLabel, label);
      });
    }
  });

  test("names the import after the document title", () => {
    assert.equal(parseSpecDocument(openApi({ "/users": { get: {} } })).folderName, "Accounts API");
  });

  test("falls back to a generic name when the document has no title", () => {
    const text = openApi({ "/users": { get: {} } }, { info: { version: "1.0.0" } });

    assert.equal(parseSpecDocument(text).folderName, "Imported API");
  });

  test("parses a YAML document the same as its JSON equivalent", () => {
    const yaml = [
      "openapi: 3.0.3",
      "info:",
      "  title: Accounts API",
      "  version: 1.0.0",
      "servers:",
      "  - url: https://api.example.com",
      "paths:",
      "  /users/{userId}:",
      "    get:",
      "      summary: Get a user",
      "      parameters:",
      "        - name: userId",
      "          in: path",
      "          required: true",
      "          schema: { type: integer, example: 42 }",
    ].join("\n");
    const json = openApi({
      "/users/{userId}": {
        get: {
          summary: "Get a user",
          parameters: [{ name: "userId", in: "path", required: true, schema: { type: "integer", example: 42 } }],
        },
      },
    });

    assert.deepEqual(parseSpecDocument(yaml), parseSpecDocument(json));
  });

  test("lists one planned request per operation", () => {
    const text = openApi({ "/users": { get: {}, post: {} }, "/users/{userId}": { delete: {} } });

    assert.equal(parseSpecDocument(text).requestCount, 3);
  });

  describe("servers", () => {
    test("uses the first server with an absolute URL as the base URL", () => {
      const text = openApi({ "/users": { get: {} } }, { servers: [{ url: "/v1" }, { url: `${BASE_URL}/v1` }] });

      assert.equal(parseSpecDocument(text).baseUrl, `${BASE_URL}/v1`);
    });

    test("fills server variables from their default, or else their first enum value", () => {
      const server = {
        url: "https://{region}.api.example.com/{version}",
        variables: { region: { default: "eu" }, version: { enum: ["v2", "v1"] } },
      };

      const draft = parseSpecDocument(openApi({ "/users": { get: {} } }, { servers: [server] }));

      assert.equal(draft.baseUrl, "https://eu.api.example.com/v2");
    });

    test("falls back to servers declared on a path", () => {
      const text = openApi({ "/users": { servers: [{ url: `${BASE_URL}/v2` }], get: {} } }, { servers: undefined });

      assert.equal(parseSpecDocument(text).baseUrl, `${BASE_URL}/v2`);
    });

    test("warns when no server is declared", () => {
      const draft = parseSpecDocument(openApi({ "/users": { get: {} } }, { servers: undefined }));

      assert.equal(draft.baseUrl, "");
      assert.ok(draft.warnings.some((warning) => /No server URL/.test(warning)), draft.warnings.join("\n"));
    });

    test("warns when the only server URL is relative", () => {
      const draft = parseSpecDocument(openApi({ "/users": { get: {} } }, { servers: [{ url: "/v1" }] }));

      assert.ok(draft.warnings.some((warning) => /has no host/.test(warning)), draft.warnings.join("\n"));
    });

    describe("builds a Swagger 2 base URL from host and basePath", () => {
      const cases = [
        { name: "prefers https when both schemes are listed", schemes: ["http", "https"], expected: "https://api.example.com/v1" },
        { name: "uses http when it is the only scheme", schemes: ["http"], expected: "http://api.example.com/v1" },
        { name: "assumes https when no scheme is listed", schemes: undefined, expected: "https://api.example.com/v1" },
      ];

      for (const { name, schemes, expected } of cases) {
        test(name, () => {
          const text = swagger({ "/users": { get: {} } }, { schemes, basePath: "/v1" });

          assert.equal(parseSpecDocument(text).baseUrl, expected);
        });
      }
    });
  });

  describe("warnings", () => {
    test("counts remote $refs that were left unresolved", () => {
      const text = openApi({
        "/users": {
          get: { responses: { "200": { $ref: "https://schemas.example.com/common.yaml#/responses/User" } } },
          post: { requestBody: { $ref: "./bodies.yaml#/NewUser" } },
        },
      });

      assert.ok(parseSpecDocument(text).warnings.includes("2 remote $refs were left unresolved."));
    });

    test("reports that webhooks were not imported", () => {
      const text = openApi({ "/users": { get: {} } }, { openapi: "3.1.0", webhooks: { userCreated: { post: {} } } });

      assert.ok(parseSpecDocument(text).warnings.includes("Webhooks were not imported."));
    });
  });

  describe("operation limit", () => {
    function pathsWithOperations(count: number): Record<string, unknown> {
      return Object.fromEntries(Array.from({ length: count }, (_, index) => [`/resources/${index}`, { get: {} }]));
    }

    test("imports a spec with exactly 5000 operations in full", () => {
      const draft = parseSpecDocument(openApi(pathsWithOperations(5000)));

      assert.equal(draft.requestCount, 5000);
      assert.deepEqual(draft.warnings, []);
    });

    test("imports only the first 5000 operations of a larger spec", () => {
      const draft = parseSpecDocument(openApi(pathsWithOperations(5001)));

      assert.equal(draft.requestCount, 5000);
      assert.ok(draft.warnings.includes("Only the first 5000 operations were imported."));
    });
  });

  describe("size limit", () => {
    function specOfLength(length: number): string {
      const empty = openApi({ "/users": { get: {} } }, { info: { title: "Accounts API", description: "" } });
      return openApi({ "/users": { get: {} } }, { info: { title: "Accounts API", description: "a".repeat(length - empty.length) } });
    }

    test("accepts a spec of exactly 8 MB", () => {
      assert.equal(parseSpecDocument(specOfLength(MAX_SPEC_CHARS)).requestCount, 1);
    });

    test("rejects a spec one character over 8 MB", () => {
      assert.throws(() => parseSpecDocument(specOfLength(MAX_SPEC_CHARS + 1)), /larger than 8 MB/);
    });
  });

  test("accepts YAML that reuses a definition through an alias", () => {
    const yaml = [
      "openapi: 3.0.3",
      "info: { title: Accounts API, version: 1.0.0 }",
      "servers: [{ url: 'https://api.example.com' }]",
      "paths:",
      "  /users:",
      "    get:",
      "      parameters: &paging",
      "        - { name: limit, in: query, required: true, example: 20 }",
      "  /teams:",
      "    get:",
      "      parameters: *paging",
    ].join("\n");

    const draft = parseSpecDocument(yaml);

    assert.deepEqual(draft.operations.map((operation) => operation.query), [
      [{ name: "limit", value: "20" }],
      [{ name: "limit", value: "20" }],
    ]);
  });

  test("rejects YAML that expands an excessive number of aliases", () => {
    // Each line references the previous anchor ten times, so the document expands to 100,000 nodes.
    const aliasBomb = [
      "openapi: 3.0.3",
      "a: &a [x, x, x, x, x, x, x, x, x, x]",
      "b: &b [*a, *a, *a, *a, *a, *a, *a, *a, *a, *a]",
      "c: &c [*b, *b, *b, *b, *b, *b, *b, *b, *b, *b]",
      "d: &d [*c, *c, *c, *c, *c, *c, *c, *c, *c, *c]",
      "e: &e [*d, *d, *d, *d, *d, *d, *d, *d, *d, *d]",
      "paths: {}",
    ].join("\n");

    assert.throws(() => parseSpecDocument(aliasBomb), /could not be parsed/);
  });

  describe("rejects", () => {
    const cases = [
      { name: "an empty document", text: "", error: /empty/ },
      { name: "a document of only whitespace", text: " \n\t\n", error: /empty/ },
      { name: "text that is neither JSON nor YAML", text: '{"openapi": "3.0.3", "paths": {', error: /could not be parsed/ },
      { name: "a JSON array", text: '[{"openapi": "3.0.3"}]', error: /not an OpenAPI document/ },
      { name: "an unrelated JSON object", text: '{"name": "accounts", "version": "1.0.0"}', error: /not an OpenAPI document/ },
      { name: "a spec without operations", text: openApi({}), error: /No requests were found/ },
      {
        name: "a Postman v1 collection",
        text: JSON.stringify({ info: { name: "Accounts", schema: "https://schema.getpostman.com/json/collection/v1.0.0/collection.json" }, item: [] }),
        error: /v1 is not supported/,
      },
      { name: "a Postman collection without requests", text: postman([{ name: "Empty folder", item: [] }]), error: /No requests were found/ },
    ];

    for (const { name, text, error } of cases) {
      test(name, () => {
        assert.throws(() => parseSpecDocument(text), error);
      });
    }
  });

  describe("Postman collections", () => {
    test("takes the base URL from a baseUrl collection variable", () => {
      const text = postman([postmanRequest("List users", { url: "{{baseUrl}}/users" })], {
        variable: [{ key: "baseUrl", value: `${BASE_URL}/v1` }],
      });

      assert.equal(parseSpecDocument(text).baseUrl, `${BASE_URL}/v1`);
    });

    test("infers the base URL from the origin most requests use", () => {
      const text = postman([
        postmanRequest("List users", { url: `${BASE_URL}/users` }),
        postmanRequest("List teams", { url: `${BASE_URL}/teams` }),
        postmanRequest("Health check", { url: "https://status.example.com/health" }),
      ]);

      assert.equal(parseSpecDocument(text).baseUrl, BASE_URL);
    });

    test("lists the variables used in request URLs with their collection values", () => {
      const text = postman([postmanRequest("Get user", { url: "{{baseUrl}}/users/{{userId}}" })], {
        variable: [
          { key: "baseUrl", value: BASE_URL },
          { key: "userId", value: "42" },
        ],
      });

      assert.deepEqual(parseSpecDocument(text).variables, [{ name: "userId", value: "42", hint: "" }]);
    });
  });
});

describe("buildSpecImportBundle", () => {
  describe("OpenAPI requests", () => {
    test("renders an operation as an HTTP/1.1 request below the base path", () => {
      const bundle = importSpec(openApi({ "/users": { get: {} } }), { baseUrl: `${BASE_URL}/v1` });

      assert.equal(new TextDecoder().decode(bundle.items[0].request), "GET /v1/users HTTP/1.1\r\nHost: api.example.com\r\n\r\n");
    });

    test("records the method, host, target and TLS of each item", () => {
      const [item] = importSpec(openApi({ "/users": { post: {} } }), { baseUrl: "http://api.example.com:8080/v1" }).items;

      assert.deepEqual(
        { method: item.method, host: item.host, path: item.path, tls: item.tls },
        { method: "POST", host: "api.example.com:8080", path: "/v1/users", tls: false },
      );
    });

    test("joins a base URL that ends in a slash without doubling it", () => {
      const request = importRequest(openApi({ "/users": { get: {} } }), { baseUrl: `${BASE_URL}/v1/` });

      assert.equal(target(request), "/v1/users");
    });

    test("leaves credentials in the base URL out of the Host header", () => {
      const request = importRequest(openApi({ "/users": { get: {} } }), { baseUrl: "https://deploy:secret@api.example.com" });

      assert.equal(headerValue(request, "Host"), "api.example.com");
    });

    describe("throws when the base URL has no http or https host", () => {
      for (const baseUrl of ["", "/v1", "api.example.com", "ftp://files.example.com", "https://"]) {
        test(JSON.stringify(baseUrl), () => {
          assert.throws(() => importSpec(openApi({ "/users": { get: {} } }), { baseUrl }), /base URL/);
        });
      }
    });

    test("substitutes path parameter examples and percent-encodes them", () => {
      const text = openApi({
        "/users/{userId}/files/{fileName}": {
          get: {
            parameters: [
              { name: "userId", in: "path", required: true, schema: { type: "integer" }, example: 42 },
              { name: "fileName", in: "path", required: true, schema: { type: "string", example: "Q3 report.pdf" } },
            ],
          },
        },
      });

      assert.equal(target(importRequest(text)), "/users/42/files/Q3%20report.pdf");
    });

    test("encodes slashes in a path parameter so it stays one segment", () => {
      const text = openApi({
        "/files/{fileName}": { get: { parameters: [{ name: "fileName", in: "path", required: true, example: "../admin" }] } },
      });

      assert.equal(target(importRequest(text)), "/files/..%2Fadmin");
    });

    test("leaves a path parameter without an example as a placeholder", () => {
      const text = openApi({
        "/users/{userId}": { get: { parameters: [{ name: "userId", in: "path", required: true, schema: { type: "string" } }] } },
      });

      assert.equal(target(importRequest(text)), "/users/{userId}");
    });

    test("includes required query parameters and optional ones with a known value", () => {
      const text = openApi({
        "/users": {
          get: {
            parameters: [
              { name: "limit", in: "query", required: true, schema: { type: "integer", minimum: 1 } },
              { name: "status", in: "query", schema: { type: "string", enum: ["active", "disabled"] } },
              { name: "cursor", in: "query", schema: { type: "string" } },
            ],
          },
        },
      });

      assert.equal(target(importRequest(text)), "/users?limit=1&status=active");
    });

    test("percent-encodes query parameter values", () => {
      const text = openApi({
        "/search": { get: { parameters: [{ name: "q", in: "query", required: true, example: "name:alice smith&admin" }] } },
      });

      assert.equal(target(importRequest(text)), "/search?q=name%3Aalice%20smith%26admin");
    });

    test("lets an operation parameter override a path-level parameter with the same name", () => {
      const text = openApi({
        "/users": {
          parameters: [{ name: "limit", in: "query", required: true, example: 10 }],
          get: { parameters: [{ name: "limit", in: "query", required: true, example: 50 }] },
        },
      });

      assert.equal(target(importRequest(text)), "/users?limit=50");
    });

    test("sends header parameters as headers", () => {
      const text = openApi({
        "/users": { get: { parameters: [{ name: "X-Request-Source", in: "header", required: true, example: "mobile" }] } },
      });

      assert.equal(headerValue(importRequest(text), "X-Request-Source"), "mobile");
    });

    test("combines cookie parameters into one Cookie header", () => {
      const text = openApi({
        "/users": {
          get: {
            parameters: [
              { name: "session", in: "cookie", required: true, example: "abc123" },
              { name: "locale", in: "cookie", required: true, example: "en-GB" },
            ],
          },
        },
      });

      assert.deepEqual(headerValues(importRequest(text), "Cookie"), ["session=abc123; locale=en-GB"]);
    });

    test("ignores Host and Content-Length header parameters", () => {
      const text = openApi({
        "/users": {
          get: {
            parameters: [
              { name: "Host", in: "header", required: true, example: "other.example.com" },
              { name: "Content-Length", in: "header", required: true, example: 100 },
            ],
          },
        },
      });

      const request = importRequest(text);

      assert.deepEqual(headerValues(request, "Host"), ["api.example.com"]);
      assert.deepEqual(headerValues(request, "Content-Length"), []);
    });

    test("replaces line breaks in header values so a spec cannot inject headers", () => {
      const text = openApi({
        "/users": {
          get: { parameters: [{ name: "X-Request-Source", in: "header", required: true, example: "mobile\r\nX-Injected: 1" }] },
        },
      });

      const request = importRequest(text);

      assert.deepEqual(headerValues(request, "X-Injected"), []);
    });

    test("titles requests by summary, then operationId, then method and path", () => {
      const text = openApi({
        "/users": {
          get: { summary: "List users", operationId: "listUsers" },
          post: { operationId: "createUser" },
          delete: {},
        },
      });

      assert.deepEqual(importSpec(text).items.map((item) => item.title), ["List users", "createUser", "DELETE /users"]);
    });

    test("adds deprecation and the description to the notes", () => {
      const text = openApi({ "/users/{userId}": { delete: { deprecated: true, description: "Removes the user permanently." } } });

      assert.equal(importSpec(text).items[0].notes, "Deprecated.\n\nRemoves the user permanently.");
    });

    test("asks for JSON when an operation can respond with it", () => {
      const text = openApi({
        "/users": { get: { responses: { "200": { content: { "text/html": {}, "application/json; charset=utf-8": {} } } } } },
      });

      assert.equal(headerValue(importRequest(text), "Accept"), "application/json");
    });
  });

  describe("OpenAPI bodies", () => {
    test("generates a JSON body from a referenced schema", () => {
      const text = openApi(
        {
          "/users": {
            post: { requestBody: { content: { "application/json": { schema: { $ref: "#/components/schemas/NewUser" } } } } },
          },
        },
        {
          components: {
            schemas: {
              NewUser: {
                type: "object",
                required: ["email"],
                properties: {
                  name: { type: "string" },
                  email: { type: "string", format: "email" },
                  age: { type: "integer", minimum: 18 },
                  admin: { type: "boolean" },
                  roles: { type: "array", items: { type: "string", enum: ["viewer", "editor"] } },
                  address: { $ref: "#/components/schemas/Address" },
                },
              },
              Address: { type: "object", properties: { country: { type: "string", example: "GB" } } },
            },
          },
        },
      );

      const request = importRequest(text);

      assert.equal(headerValue(request, "Content-Type"), "application/json");
      assert.deepEqual(jsonBody(request), {
        email: "user@example.com",
        name: "string",
        age: 18,
        admin: true,
        roles: ["viewer"],
        address: { country: "GB" },
      });
    });

    test("prefers a media type example over the schema", () => {
      const text = openApi({
        "/users": {
          post: {
            requestBody: {
              content: {
                "application/json": {
                  schema: { type: "object", properties: { name: { type: "string" } } },
                  example: { name: "Alice" },
                },
              },
            },
          },
        },
      });

      assert.deepEqual(jsonBody(importRequest(text)), { name: "Alice" });
    });

    test("merges allOf schemas into one object", () => {
      const text = openApi({
        "/users": {
          post: {
            requestBody: {
              content: {
                "application/json": {
                  schema: {
                    allOf: [
                      { type: "object", properties: { id: { type: "integer", example: 42 } } },
                      { type: "object", properties: { name: { type: "string", example: "Alice" } } },
                    ],
                  },
                },
              },
            },
          },
        },
      });

      assert.deepEqual(jsonBody(importRequest(text)), { id: 42, name: "Alice" });
    });

    test("stops expanding a schema that refers to itself", () => {
      const text = openApi(
        { "/folders": { post: { requestBody: { content: { "application/json": { schema: { $ref: "#/components/schemas/Folder" } } } } } } },
        {
          components: {
            schemas: {
              Folder: {
                type: "object",
                properties: { name: { type: "string" }, children: { type: "array", items: { $ref: "#/components/schemas/Folder" } } },
              },
            },
          },
        },
      );

      assert.deepEqual(jsonBody(importRequest(text)), { name: "string", children: [] });
    });

    test("prefers JSON when an operation accepts several media types", () => {
      const text = openApi({
        "/users": {
          post: {
            requestBody: {
              content: {
                "application/xml": { example: "<user/>" },
                "application/json": { example: { name: "Alice" } },
              },
            },
          },
        },
      });

      assert.equal(headerValue(importRequest(text), "Content-Type"), "application/json");
    });

    test("encodes a form body for application/x-www-form-urlencoded", () => {
      const text = openApi({
        "/login": {
          post: {
            requestBody: {
              content: {
                "application/x-www-form-urlencoded": {
                  schema: {
                    type: "object",
                    properties: { username: { type: "string", example: "alice" }, redirect: { type: "string", example: "/home?tab=1" } },
                  },
                },
              },
            },
          },
        },
      });

      assert.equal(importRequest(text).body, "username=alice&redirect=%2Fhome%3Ftab%3D1");
    });

    test("sets Content-Length to the UTF-8 byte length of the body", () => {
      const text = openApi({
        "/users": { post: { requestBody: { content: { "application/json": { example: { name: "Zoë" } } } } } },
      });

      const request = importRequest(text);

      assert.equal(headerValue(request, "Content-Length"), String(Buffer.byteLength(request.body)));
    });

    test("builds a JSON body from a Swagger 2 body parameter", () => {
      const text = swagger({
        "/users": {
          post: {
            parameters: [
              { name: "user", in: "body", schema: { type: "object", properties: { name: { type: "string", example: "Alice" } } } },
            ],
          },
        },
      });

      assert.deepEqual(jsonBody(importRequest(text)), { name: "Alice" });
    });

    test("encodes Swagger 2 form fields as a URL-encoded body", () => {
      const text = swagger({
        "/login": {
          post: {
            parameters: [
              { name: "username", in: "formData", type: "string", required: true, "x-example": "alice" },
              { name: "remember", in: "formData", type: "boolean" },
            ],
          },
        },
      });

      const request = importRequest(text);

      assert.equal(headerValue(request, "Content-Type"), "application/x-www-form-urlencoded");
      assert.equal(request.body, "username=alice");
    });

    test("sends Swagger 2 form fields as multipart when one is a file", () => {
      const text = swagger({
        "/avatars": {
          post: {
            parameters: [
              { name: "userId", in: "formData", type: "integer", required: true, "x-example": 42 },
              { name: "image", in: "formData", type: "file", required: true },
            ],
          },
        },
      });

      const request = importRequest(text);

      assert.equal(headerValue(request, "Content-Type"), "multipart/form-data; boundary=----witnessform");
      assert.equal(
        request.body,
        [
          "------witnessform",
          'Content-Disposition: form-data; name="userId"',
          "",
          "42",
          "------witnessform",
          'Content-Disposition: form-data; name="image"',
          "",
          "",
          "------witnessform--",
          "",
        ].join("\r\n"),
      );
    });
  });

  describe("OpenAPI security", () => {
    const headerCases = [
      { name: "HTTP bearer", scheme: { type: "http", scheme: "bearer" }, header: "Authorization", value: "Bearer" },
      { name: "HTTP basic", scheme: { type: "http", scheme: "basic" }, header: "Authorization", value: "Basic" },
      { name: "OAuth 2", scheme: { type: "oauth2", flows: {} }, header: "Authorization", value: "Bearer" },
      { name: "an API key header", scheme: { type: "apiKey", in: "header", name: "X-Api-Key" }, header: "X-Api-Key", value: "" },
      { name: "an API key cookie", scheme: { type: "apiKey", in: "cookie", name: "session" }, header: "Cookie", value: "session=" },
    ];

    for (const { name, scheme, header, value } of headerCases) {
      test(`adds a ${header} header with an empty credential for ${name}`, () => {
        const text = openApi({ "/users": { get: {} } }, { security: [{ auth: [] }], components: { securitySchemes: { auth: scheme } } });

        assert.equal(headerValue(importRequest(text), header), value);
      });
    }

    test("adds an empty query parameter for an API key in the query", () => {
      const text = openApi(
        { "/users": { get: {} } },
        { security: [{ auth: [] }], components: { securitySchemes: { auth: { type: "apiKey", in: "query", name: "api_key" } } } },
      );

      assert.equal(target(importRequest(text)), "/users?api_key=");
    });

    test("reads Swagger 2 security definitions", () => {
      const text = swagger(
        { "/users": { get: {} } },
        { security: [{ basicAuth: [] }], securityDefinitions: { basicAuth: { type: "basic" } } },
      );

      assert.equal(headerValue(importRequest(text), "Authorization"), "Basic");
    });

    test("adds no credentials when an operation clears the global requirement", () => {
      const text = openApi(
        { "/health": { get: { security: [] } } },
        { security: [{ bearer: [] }], components: { securitySchemes: { bearer: { type: "http", scheme: "bearer" } } } },
      );

      assert.equal(headerValue(importRequest(text), "Authorization"), undefined);
    });
  });

  describe("folders", () => {
    test("places tagged operations in a folder named after their first tag", () => {
      const bundle = importSpec(openApi({ "/users": { get: { tags: ["Users", "Admin"] } }, "/health": { get: {} } }));
      const root = bundle.folders.find((folder) => folder.parentId === null);
      const users = bundle.folders.find((folder) => folder.name === "Users");

      assert.equal(users?.parentId, root?.id);
      assert.deepEqual(bundle.items.map((item) => item.folderId), [users?.id, root?.id]);
    });

    test("tags each request as a spec import along with its spec tags", () => {
      const [item] = importSpec(openApi({ "/users": { get: { tags: ["Users", "Admin"] } } })).items;

      assert.deepEqual(item.tags, ["swagger-import", "Users", "Admin"]);
    });

    test("names the root folder uniquely among existing root folders", () => {
      const existing = [{ name: "Accounts API", parentId: null }];

      const bundle = importSpec(openApi({ "/users": { get: {} } }), {}, existing);

      assert.equal(bundle.folders[0].name, "Accounts API (2)");
    });
  });

  describe("Postman requests", () => {
    test("recreates the collection's folder hierarchy", () => {
      const text = postman([
        { name: "Users", item: [{ name: "Admin", item: [postmanRequest("Delete user", { method: "DELETE", url: `${BASE_URL}/users/42` })] }] },
      ]);

      const bundle = importSpec(text);
      const names = new Map(bundle.folders.map((folder) => [folder.id, folder]));
      const path: string[] = [];
      for (let id: string | null = bundle.items[0].folderId; id; id = names.get(id)?.parentId ?? null) {
        path.unshift(names.get(id)?.name ?? "");
      }

      assert.deepEqual(path, ["Accounts", "Users", "Admin"]);
    });

    test("folds folders nested deeper than three levels into the request title", () => {
      const nested = ["Accounts", "Users", "Admin", "Roles", "Audit"].reduceRight<Record<string, unknown>>(
        (child, name) => ({ name, item: [child] }),
        postmanRequest("List entries", { url: `${BASE_URL}/audit` }),
      );

      const [operation] = parseSpecDocument(postman([nested])).operations;

      assert.deepEqual(operation.folderPath, ["Accounts", "Users", "Admin"]);
      assert.equal(operation.title, "Roles / Audit / List entries");
    });

    test("replaces {{baseUrl}} with the chosen base URL", () => {
      const text = postman([postmanRequest("List users", { url: "{{baseUrl}}/users" })], {
        variable: [{ key: "baseUrl", value: BASE_URL }],
      });

      const request = importRequest(text, { baseUrl: "https://staging.example.com/v2" });

      assert.equal(headerValue(request, "Host"), "staging.example.com");
      assert.equal(target(request), "/v2/users");
    });

    test("substitutes collection variables in headers and the body", () => {
      const text = postman(
        [
          postmanRequest("Create user", {
            method: "POST",
            url: `${BASE_URL}/users`,
            header: [{ key: "X-Tenant-Id", value: "{{tenantId}}" }],
            body: { mode: "raw", raw: '{"tenant":"{{tenantId}}"}' },
          }),
        ],
        { variable: [{ key: "tenantId", value: "tenant-7" }] },
      );

      const request = importRequest(text);

      assert.equal(headerValue(request, "X-Tenant-Id"), "tenant-7");
      assert.equal(request.body, '{"tenant":"tenant-7"}');
    });

    test("prefers confirmed variable values over collection values", () => {
      const text = postman([postmanRequest("Get user", { url: `${BASE_URL}/users/{{userId}}` })], {
        variable: [{ key: "userId", value: "42" }],
      });

      const request = importRequest(text, { variables: [{ name: "userId", value: "7", hint: "" }] });

      assert.equal(target(request), "/users/7");
    });

    test("throws when the host is still an unresolved variable", () => {
      const text = postman([postmanRequest("List users", { url: "https://{{tenant}}.example.com/users" })]);

      assert.throws(() => importSpec(text, { baseUrl: BASE_URL }), /Fill in the variables/);
    });

    test("builds the target from structured URL parts, skipping disabled query parameters", () => {
      const url = {
        raw: "https://api.example.com/users/:userId?expand=profile&debug=1",
        protocol: "https",
        host: ["api", "example", "com"],
        path: ["users", ":userId"],
        variable: [{ key: "userId", value: "42" }],
        query: [
          { key: "expand", value: "profile" },
          { key: "debug", value: "1", disabled: true },
        ],
      };

      assert.equal(target(importRequest(postman([postmanRequest("Get user", { url })]))), "/users/42?expand=profile");
    });

    test("skips disabled headers", () => {
      const header = [
        { key: "Accept", value: "application/json" },
        { key: "X-Debug", value: "1", disabled: true },
      ];

      const request = importRequest(postman([postmanRequest("List users", { url: `${BASE_URL}/users`, header })]));

      assert.deepEqual(request.headers.map((entry) => entry.name), ["Host", "Accept"]);
    });

    const bodyCases = [
      {
        name: "a raw JSON body",
        body: { mode: "raw", raw: '{"name":"Alice"}', options: { raw: { language: "json" } } },
        contentType: "application/json",
        expected: '{"name":"Alice"}',
      },
      {
        name: "a URL-encoded body",
        body: { mode: "urlencoded", urlencoded: [{ key: "user", value: "alice" }, { key: "next", value: "/home" }] },
        contentType: "application/x-www-form-urlencoded",
        expected: "user=alice&next=%2Fhome",
      },
      {
        name: "a GraphQL body",
        body: { mode: "graphql", graphql: { query: "query { viewer { id } }", variables: '{"first":10}' } },
        contentType: "application/json",
        expected: JSON.stringify({ query: "query { viewer { id } }", variables: { first: 10 } }, null, 2),
      },
    ];

    for (const { name, body, contentType, expected } of bodyCases) {
      test(`converts ${name}`, () => {
        const text = postman([postmanRequest("Submit", { method: "POST", url: `${BASE_URL}/submit`, body })]);

        const request = importRequest(text);

        assert.equal(headerValue(request, "Content-Type"), contentType);
        assert.equal(request.body, expected);
      });
    }

    test("converts a form-data body to multipart", () => {
      const body = { mode: "formdata", formdata: [{ key: "user", value: "alice", type: "text" }] };
      const text = postman([postmanRequest("Submit", { method: "POST", url: `${BASE_URL}/submit`, body })]);

      const request = importRequest(text);

      assert.equal(headerValue(request, "Content-Type"), "multipart/form-data; boundary=----witnessform");
      assert.match(request.body, /name="user"\r\n\r\nalice\r\n/);
    });
  });

  describe("Postman auth", () => {
    const bearer = { type: "bearer", bearer: [{ key: "token", value: "collection-token" }] };

    test("applies the collection's auth to every request", () => {
      const text = postman([postmanRequest("List users", { url: `${BASE_URL}/users` })], { auth: bearer });

      assert.equal(headerValue(importRequest(text), "Authorization"), "Bearer collection-token");
    });

    test("lets a folder override the collection's auth", () => {
      const folderAuth = { type: "bearer", bearer: [{ key: "token", value: "folder-token" }] };
      const text = postman(
        [{ name: "Admin", auth: folderAuth, item: [postmanRequest("List users", { url: `${BASE_URL}/users` })] }],
        { auth: bearer },
      );

      assert.equal(headerValue(importRequest(text), "Authorization"), "Bearer folder-token");
    });

    test("inherits the parent auth when a request asks to", () => {
      const text = postman([postmanRequest("List users", { url: `${BASE_URL}/users`, auth: { type: "inherit" } })], { auth: bearer });

      assert.equal(headerValue(importRequest(text), "Authorization"), "Bearer collection-token");
    });

    test("sends no credentials for a request with noauth", () => {
      const text = postman([postmanRequest("Health", { url: `${BASE_URL}/health`, auth: { type: "noauth" } })], { auth: bearer });

      assert.equal(headerValue(importRequest(text), "Authorization"), undefined);
    });

    test("encodes basic auth credentials after resolving variables", () => {
      const auth = { type: "basic", basic: [{ key: "username", value: "{{user}}" }, { key: "password", value: "s3cret" }] };
      const text = postman([postmanRequest("List users", { url: `${BASE_URL}/users`, auth })], {
        variable: [{ key: "user", value: "alice" }],
      });

      assert.equal(headerValue(importRequest(text), "Authorization"), `Basic ${Buffer.from("alice:s3cret").toString("base64")}`);
    });

    test("leaves basic auth empty when its credentials are unresolved variables", () => {
      const auth = { type: "basic", basic: [{ key: "username", value: "{{user}}" }, { key: "password", value: "{{password}}" }] };
      const text = postman([postmanRequest("List users", { url: `${BASE_URL}/users`, auth })]);

      assert.equal(headerValue(importRequest(text), "Authorization"), "Basic");
    });

    test("places an API key in the query when configured", () => {
      const auth = {
        type: "apikey",
        apikey: [{ key: "key", value: "api_key" }, { key: "value", value: "k-123" }, { key: "in", value: "query" }],
      };
      const text = postman([postmanRequest("List users", { url: `${BASE_URL}/users`, auth })]);

      assert.equal(target(importRequest(text)), "/users?api_key=k-123");
    });

    test("warns about auth types it cannot convert", () => {
      const auth = { type: "awsv4", awsv4: [] };
      const text = postman([postmanRequest("List buckets", { url: `${BASE_URL}/buckets`, auth })]);

      assert.ok(parseSpecDocument(text).warnings.includes("Some Postman auth types were not converted."));
    });
  });
});

describe("fillServerTemplate", () => {
  test("replaces each known variable with its value", () => {
    const variables = [
      { name: "region", value: "eu", hint: "" },
      { name: "version", value: "v2", hint: "" },
    ];

    assert.equal(fillServerTemplate("https://{region}.api.example.com/{version}", variables), "https://eu.api.example.com/v2");
  });

  test("leaves unknown variables in place", () => {
    assert.equal(fillServerTemplate("https://{tenant}.example.com", []), "https://{tenant}.example.com");
  });
});

describe("isImportableBaseUrl", () => {
  for (const value of ["https://api.example.com", "http://192.0.2.1:8080/v1", "https://api.example.com/v1?key=1", " https://api.example.com "]) {
    test(`accepts ${JSON.stringify(value)}`, () => {
      assert.equal(isImportableBaseUrl(value), true);
    });
  }

  for (const value of ["", "/v1", "api.example.com", "ftp://files.example.com", "https://", "https://user@", "https://api.example.com/a b"]) {
    test(`rejects ${JSON.stringify(value)}`, () => {
      assert.equal(isImportableBaseUrl(value), false);
    });
  }
});

describe("uniqueRootFolderName", () => {
  test("keeps the name when no root folder uses it", () => {
    assert.equal(uniqueRootFolderName("Accounts API", [{ name: "Accounts API", parentId: "folder-1" }]), "Accounts API");
  });

  test("adds the first free number when root folders already use the name", () => {
    const existing = [
      { name: "accounts api", parentId: null },
      { name: "Accounts API (2)", parentId: null },
    ];

    assert.equal(uniqueRootFolderName("Accounts API", existing), "Accounts API (3)");
  });

  test("collapses whitespace and control characters", () => {
    assert.equal(uniqueRootFolderName("  Accounts\n\tAPI  ", []), "Accounts API");
  });

  test("falls back to a generic name for a blank name", () => {
    assert.equal(uniqueRootFolderName("   ", []), "Imported API");
  });
});
