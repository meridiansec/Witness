import assert from "node:assert/strict";
import { describe, test } from "node:test";

import { BUNDLE, SOURCE_MAP_NAME, accountPage, loginPage } from "$lib/demo/storefront";
import { MAPS_PUBLIC_KEY } from "$lib/demo/story";

import { demoStory } from "../../support/demo";

describe("BUNDLE", () => {
  test("parses as JavaScript", () => {
    assert.doesNotThrow(() => new Function(BUNDLE));
  });

  test("ends with a source map reference", () => {
    assert.ok(BUNDLE.trimEnd().endsWith(`//# sourceMappingURL=${SOURCE_MAP_NAME}`));
  });

  test("carries the public maps key as a clearly marked demo value", () => {
    assert.ok(BUNDLE.includes(`mapsApiKey:"${MAPS_PUBLIC_KEY}"`));
    assert.match(MAPS_PUBLIC_KEY, /demo/);
  });
});

describe("loginPage", () => {
  test("posts a form that carries the CSRF token in a hidden field", () => {
    const story = demoStory();

    const html = loginPage(story);

    assert.ok(html.includes(`<input type="hidden" name="csrf_token" value="${story.csrfToken}">`));
  });
});

describe("accountPage", () => {
  test("offers a multipart form with a file input", () => {
    const html = accountPage(demoStory());

    assert.match(html, /<form[^>]+enctype="multipart\/form-data">[\s\S]*<input type="file" name="avatar"/);
  });
});
