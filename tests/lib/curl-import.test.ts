import assert from "node:assert/strict";
import { describe, test } from "node:test";

import { curlToHttpRequest } from "$lib/curl-import";

import { headerValue, headerValues, httpText, readHttpMessage } from "../support/http";

function importCurl(command: string) {
  return readHttpMessage(curlToHttpRequest(command).raw);
}

describe("curlToHttpRequest", () => {
  test("converts a plain URL into a GET request", () => {
    const { raw } = curlToHttpRequest("curl https://api.example.com/v1/users?page=2");

    assert.equal(httpText(raw), "GET /v1/users?page=2 HTTP/1.1\r\nHost: api.example.com\r\n\r\n");
  });

  test("marks https URLs as TLS", () => {
    assert.equal(curlToHttpRequest("curl https://api.example.com/").tls, true);
  });

  test("marks http URLs as plain text", () => {
    assert.equal(curlToHttpRequest("curl http://api.example.com/").tls, false);
  });

  test("keeps a non-default port in the Host header", () => {
    const request = importCurl("curl https://api.example.com:8443/status");

    assert.equal(headerValue(request, "Host"), "api.example.com:8443");
  });

  test("uses / as the target when the URL has no path", () => {
    assert.equal(importCurl("curl https://api.example.com").startLine, "GET / HTTP/1.1");
  });

  describe("method", () => {
    const cases = [
      { name: "-X with a separate value", command: "curl -X PUT https://api.example.com/v1/users/42" },
      { name: "-X with an attached value", command: "curl -XPUT https://api.example.com/v1/users/42" },
      { name: "--request with a separate value", command: "curl --request PUT https://api.example.com/v1/users/42" },
      { name: "--request= with an inline value", command: "curl --request=PUT https://api.example.com/v1/users/42" },
      { name: "a lowercase method", command: "curl -X put https://api.example.com/v1/users/42" },
    ];

    for (const { name, command } of cases) {
      test(`reads the method from ${name}`, () => {
        assert.equal(importCurl(command).startLine, "PUT /v1/users/42 HTTP/1.1");
      });
    }

    test("uses HEAD for -I", () => {
      assert.equal(importCurl("curl -I https://api.example.com/").startLine, "HEAD / HTTP/1.1");
    });

    test("rejects a method containing a space", () => {
      assert.throws(() => curlToHttpRequest("curl -X 'GET /admin' https://api.example.com/"), /method is invalid/);
    });
  });

  describe("headers", () => {
    test("adds each -H header in order", () => {
      const request = importCurl(
        "curl https://api.example.com/ -H 'Accept: application/json' --header 'Authorization: Bearer token' -H'X-Request-Id: 7'",
      );

      assert.deepEqual(request.headers.map((header) => header.name), ["Host", "Accept", "Authorization", "X-Request-Id"]);
    });

    test("moves an explicit Host header given after other headers to the top", () => {
      const { raw } = curlToHttpRequest(
        "curl -X POST https://192.0.2.1/example -H 'Accept: application/json' -H 'X-Request-Id: 7' -H 'Host: api.example.com'",
      );

      assert.equal(
        httpText(raw),
        "POST /example HTTP/1.1\r\nHost: api.example.com\r\nAccept: application/json\r\nX-Request-Id: 7\r\n\r\n",
      );
    });

    test("accepts --header= with an inline value", () => {
      const request = importCurl("curl https://api.example.com/ --header='Accept: text/html'");

      assert.equal(headerValue(request, "Accept"), "text/html");
    });

    test("keeps an explicit Host header instead of deriving one", () => {
      const request = importCurl("curl https://192.0.2.1/ -H 'Host: api.example.com'");

      assert.deepEqual(headerValues(request, "Host"), ["api.example.com"]);
    });

    test("rejects a header without a colon", () => {
      assert.throws(() => curlToHttpRequest("curl https://api.example.com/ -H 'Accept'"), /must include a colon/);
    });

    test("rejects a header containing a line break", () => {
      const command = "curl https://api.example.com/ -H 'X-Note: first\r\nX-Injected: 1'";

      assert.throws(() => curlToHttpRequest(command), /cannot contain line breaks/);
    });
  });

  describe("body", () => {
    test("sends -d data as a form POST", () => {
      const request = importCurl("curl https://api.example.com/login -d 'user=alice&password=secret'");

      assert.equal(request.startLine, "POST /login HTTP/1.1");
      assert.equal(headerValue(request, "Content-Type"), "application/x-www-form-urlencoded");
      assert.equal(request.body, "user=alice&password=secret");
    });

    test("joins repeated data options with &", () => {
      const request = importCurl("curl https://api.example.com/login -d user=alice --data password=secret --data-raw remember=1");

      assert.equal(request.body, "user=alice&password=secret&remember=1");
    });

    test("sets Content-Length to the UTF-8 byte length of the body", () => {
      const request = importCurl("curl https://api.example.com/profile --data-raw 'name=Zoë'");

      assert.equal(headerValue(request, "Content-Length"), "9");
    });

    test("replaces a Content-Length header given on the command line", () => {
      const request = importCurl("curl https://api.example.com/login -H 'Content-Length: 100' -d user=alice");

      assert.deepEqual(headerValues(request, "Content-Length"), ["10"]);
    });

    test("keeps an explicit Content-Type", () => {
      const request = importCurl(`curl https://api.example.com/v1/users -H 'Content-Type: application/json' -d '{"name":"alice"}'`);

      assert.deepEqual(headerValues(request, "Content-Type"), ["application/json"]);
    });

    test("omits Content-Length when a Transfer-Encoding header is given", () => {
      const request = importCurl("curl https://api.example.com/upload -H 'Transfer-Encoding: chunked' -d user=alice");

      assert.equal(headerValue(request, "Content-Length"), undefined);
    });

    test("lets -X override the method implied by data", () => {
      const request = importCurl("curl -X PATCH https://api.example.com/v1/users/42 -d role=admin");

      assert.equal(request.startLine, "PATCH /v1/users/42 HTTP/1.1");
    });

    test("keeps a leading @ in --data-raw as literal text", () => {
      const request = importCurl("curl https://api.example.com/mentions --data-raw '@alice'");

      assert.equal(request.body, "@alice");
    });

    const dataOptions = ["-d", "--data", "--data-binary"];
    for (const option of dataOptions) {
      test(`rejects a file reference in ${option}`, () => {
        assert.throws(() => curlToHttpRequest(`curl https://api.example.com/upload ${option} @payload.json`), /File-backed/);
      });
    }
  });

  describe("cookies", () => {
    test("sends -b cookies in a Cookie header", () => {
      const request = importCurl("curl https://api.example.com/ -b 'session=abc123; theme=dark'");

      assert.equal(headerValue(request, "Cookie"), "session=abc123; theme=dark");
    });

    test("appends --cookie values to an existing Cookie header", () => {
      const request = importCurl("curl https://api.example.com/ -H 'Cookie: session=abc123' --cookie theme=dark");

      assert.deepEqual(headerValues(request, "Cookie"), ["session=abc123; theme=dark"]);
    });

    test("rejects a cookie jar file name", () => {
      assert.throws(() => curlToHttpRequest("curl https://api.example.com/ -b cookies.txt"), /Cookie files are not supported/);
    });
  });

  describe("shell quoting", () => {
    test("keeps single-quoted text literally", () => {
      const request = importCurl(`curl https://api.example.com/ -H 'X-Pattern: \\d+ "$HOME"'`);

      assert.equal(headerValue(request, "X-Pattern"), '\\d+ "$HOME"');
    });

    test("unescapes quotes, backslashes and dollar signs inside double quotes", () => {
      const request = importCurl(String.raw`curl https://api.example.com/ --data-raw "{\"path\":\"C:\\temp\",\"cost\":\"\$5\"}"`);

      assert.equal(request.body, String.raw`{"path":"C:\temp","cost":"$5"}`);
    });

    test("keeps a backslash before other characters inside double quotes", () => {
      const request = importCurl(String.raw`curl https://api.example.com/ -H "X-Pattern: \d+"`);

      assert.equal(headerValue(request, "X-Pattern"), String.raw`\d+`);
    });

    test("unescapes a backslash outside quotes", () => {
      const request = importCurl(String.raw`curl https://api.example.com/search?q=a\&b`);

      assert.equal(request.startLine, "GET /search?q=a&b HTTP/1.1");
    });

    test("joins arguments across escaped line breaks", () => {
      const lf = "curl https://api.example.com/ \\\n  -H 'Accept: application/json'";
      const crlf = "curl https://api.example.com/ \\\r\n  -H 'Accept: application/json'";

      for (const command of [lf, crlf]) {
        assert.equal(headerValue(importCurl(command), "Accept"), "application/json", JSON.stringify(command));
      }
    });

    test("joins quoted text across an escaped line break", () => {
      const request = importCurl('curl https://api.example.com/ --data-raw "user=al\\\nice"');

      assert.equal(request.body, "user=alice");
    });
  });

  describe("options", () => {
    test("ignores options that do not change the request", () => {
      const command = "curl -sSL -k --compressed --fail --http1.1 https://api.example.com/";

      assert.equal(httpText(curlToHttpRequest(command).raw), "GET / HTTP/1.1\r\nHost: api.example.com\r\n\r\n");
    });

    test("reads the URL from --url", () => {
      assert.equal(importCurl("curl --url https://api.example.com/status").startLine, "GET /status HTTP/1.1");
    });

    test("treats the argument after -- as the URL", () => {
      assert.equal(importCurl("curl -s -- https://api.example.com/status").startLine, "GET /status HTTP/1.1");
    });
  });

  describe("rejects", () => {
    const cases = [
      { name: "a command that does not start with curl", command: "wget https://api.example.com/", error: /starting with curl/ },
      { name: "an empty command", command: "", error: /starting with curl/ },
      { name: "an unterminated quote", command: "curl 'https://api.example.com/", error: /unterminated quote/ },
      { name: "a trailing escape character", command: "curl https://api.example.com/ \\", error: /escape character/ },
      { name: "an option without its value", command: "curl https://api.example.com/ -H", error: /-H requires a value/ },
      { name: "an unsupported option", command: "curl -o users.json https://api.example.com/", error: /Unsupported cURL option: -o/ },
      { name: "a multipart form", command: "curl -F name=alice https://api.example.com/", error: /-F is not supported/ },
      { name: "more than one URL", command: "curl https://api.example.com/ https://other.example.com/", error: /only one URL/ },
      { name: "a command without a URL", command: "curl -s", error: /must include an http or https URL/ },
      { name: "a URL without a scheme", command: "curl api.example.com/status", error: /URL is invalid/ },
      { name: "a non-HTTP scheme", command: "curl ftp://files.example.com/report.csv", error: /Only http and https/ },
    ];

    for (const { name, command, error } of cases) {
      test(name, () => {
        assert.throws(() => curlToHttpRequest(command), error);
      });
    }
  });
});
