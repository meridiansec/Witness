import assert from "node:assert/strict";
import { describe, test } from "node:test";

import { escapeMarkdownHtml, renderForgeMarkdown } from "$lib/forge-markdown";

function codeBlockBody(html: string): string | undefined {
  return /<pre><code>([\s\S]*?)<\/code><\/pre>/.exec(html)?.[1];
}

function codeBlockLanguage(html: string): string | undefined {
  return /<span class="markdown-code-lang">([^<]*)<\/span>/.exec(html)?.[1];
}

describe("renderForgeMarkdown", () => {
  describe("escapes HTML written by the model in every construct", () => {
    const payload = `<img src=x onerror="alert(1)">`;
    const cases = [
      { name: "a paragraph", markdown: payload },
      { name: "a heading", markdown: `## ${payload}` },
      { name: "a list item", markdown: `- ${payload}` },
      { name: "bold text", markdown: `**${payload}**` },
      { name: "italic text", markdown: `_${payload}_` },
      { name: "inline code", markdown: `\`${payload}\`` },
      { name: "a code block", markdown: `\`\`\`html\n${payload}\n\`\`\`` },
      { name: "a table cell", markdown: `| Endpoint | Notes |\n| --- | --- |\n| /login | ${payload} |` },
      { name: "an artifact citation label", markdown: `[[artifact:3f2a|${payload}]]` },
    ];

    for (const { name, markdown } of cases) {
      test(name, () => {
        const html = renderForgeMarkdown(markdown);

        assert.equal(html.includes("<img"), false);
        assert.ok(html.includes("&lt;img src=x onerror=&quot;alert(1)&quot;&gt;"), html);
      });
    }
  });

  test("joins the lines of a paragraph with line breaks", () => {
    assert.equal(renderForgeMarkdown("First line\nSecond line"), "<p>First line<br>Second line</p>");
  });

  test("separates paragraphs at a blank line", () => {
    assert.equal(renderForgeMarkdown("First\n\nSecond"), "<p>First</p><p>Second</p>");
  });

  test("treats Windows and old Mac line endings as line breaks", () => {
    assert.equal(renderForgeMarkdown("First\r\nSecond\rThird"), "<p>First<br>Second<br>Third</p>");
  });

  test("renders bold and italic text", () => {
    assert.equal(renderForgeMarkdown("**Critical** and *likely* or _possible_"), "<p><strong>Critical</strong> and <em>likely</em> or <em>possible</em></p>");
  });

  test("renders headings up to the third level", () => {
    assert.equal(renderForgeMarkdown("# Findings\n### Details\n#### Notes"), "<h1>Findings</h1><h3>Details</h3><p>#### Notes</p>");
  });

  test("renders consecutive bullets as one list and closes it at a blank line", () => {
    const html = renderForgeMarkdown("- Login\n* Logout\n• Reset\n\nThree endpoints.");

    assert.equal(html, "<ul><li>Login</li><li>Logout</li><li>Reset</li></ul><p>Three endpoints.</p>");
  });

  test("renders a line of three or more dashes as a rule", () => {
    assert.equal(renderForgeMarkdown("Above\n\n---\n\nBelow"), "<p>Above</p><hr><p>Below</p>");
  });

  test("renders inline code as a copyable code element", () => {
    assert.equal(renderForgeMarkdown("Send `GET /login`"), `<p>Send <code class="markdown-inline-code">GET /login</code></p>`);
  });

  test("does not apply emphasis inside inline code", () => {
    assert.equal(renderForgeMarkdown("`**not bold**`"), `<p><code class="markdown-inline-code">**not bold**</code></p>`);
  });

  test("renders a fenced block as code and keeps its indentation", () => {
    const html = renderForgeMarkdown("```json\n{\n  \"admin\": true\n}\n```");

    assert.equal(codeBlockBody(html), "{\n  &quot;admin&quot;: true\n}");
    assert.equal(codeBlockLanguage(html), "json");
  });

  test("renders an unclosed fence as code up to the end of the message", () => {
    const html = renderForgeMarkdown("Request:\n```http\nGET /login HTTP/1.1\nHost: example.com");

    assert.equal(codeBlockBody(html), "GET /login HTTP/1.1\nHost: example.com");
  });

  test("keeps a shorter fence inside a longer one as code", () => {
    const html = renderForgeMarkdown("````markdown\n```\ncode\n```\n````");

    assert.equal(codeBlockBody(html), "```\ncode\n```");
  });

  test("leaves out a language label that is not a plain identifier", () => {
    const html = renderForgeMarkdown("```\"><script>alert(1)</script>\nbody\n```");

    assert.equal(codeBlockLanguage(html), undefined);
    assert.equal(html.includes("<script"), false);
  });

  test("renders an artifact citation as a button carrying the artifact id", () => {
    const html = renderForgeMarkdown("See [[artifact:3f2a-91bc|Login findings]].");

    assert.equal(html, `<p>See <button type="button" class="artifact-pill" data-artifact-id="3f2a-91bc">Login findings</button>.</p>`);
  });

  test("leaves a citation whose id is not hexadecimal as text", () => {
    const html = renderForgeMarkdown(`[[artifact:3f2a" onclick="alert(1)|Login findings]]`);

    assert.equal(html.includes("<button"), false);
  });

  test("renders a table with a header row, body rows, and column alignment", () => {
    const html = renderForgeMarkdown("| Endpoint | Status |\n| :--- | ---: |\n| /login | 200 |");

    assert.equal(
      html,
      `<div class="markdown-table"><table><thead><tr><th style="text-align:left">Endpoint</th><th style="text-align:right">Status</th></tr></thead>`
        + `<tbody><tr><td style="text-align:left">/login</td><td style="text-align:right">200</td></tr></tbody></table></div>`,
    );
  });

  test("keeps an escaped pipe inside a table cell", () => {
    const html = renderForgeMarkdown("| Header | Example |\n| --- | --- |\n| X-Mode | a \\| b |");

    assert.ok(html.includes(`<td style="text-align:left">a | b</td>`), html);
  });

  test("renders pipes as text when the separator row has a different number of columns", () => {
    const html = renderForgeMarkdown("| Endpoint | Status |\n| --- |");

    assert.equal(html.includes("<table>"), false);
  });
});

describe("escapeMarkdownHtml", () => {
  test("escapes every character that is significant in HTML text and attributes", () => {
    assert.equal(escapeMarkdownHtml(`<a href="x" title='y'>&</a>`), "&lt;a href=&quot;x&quot; title=&#39;y&#39;&gt;&amp;&lt;/a&gt;");
  });
});
