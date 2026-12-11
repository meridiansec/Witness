// Fixtures for the guided tour's demo project.

import type { DemoApi } from "$lib/demo/index";
import { createStory, type Story } from "$lib/demo/story";
import { buildTraffic, type DemoTraffic } from "$lib/demo/traffic";
import type { IdentityBundle } from "$lib/types";

import { headerValue, readHttpMessage, type ParsedHttpMessage } from "./http";

/** The moment the demo project is opened; every demo timestamp counts back from it. */
export const OPENED_AT = new Date("2026-01-05T12:00:00.000Z");

export function demoStory(): Story {
  return createStory(OPENED_AT);
}

export function demoTraffic(story: Story = demoStory()): DemoTraffic {
  return buildTraffic(story);
}

/** The bytes after the header block, read without decoding so binary bodies keep their length. */
export function bodyBytes(raw: Uint8Array): Uint8Array {
  for (let index = 0; index + 3 < raw.length; index += 1) {
    if (raw[index] === 13 && raw[index + 1] === 10 && raw[index + 2] === 13 && raw[index + 3] === 10) {
      return raw.subarray(index + 4);
    }
  }
  throw new Error("The message has no blank line after its headers");
}

export type CheckedMessage = ParsedHttpMessage & { bodyLength: number; declaredLength: number | null };

/** Parses a stored message and reports the body length next to the one it declares. */
export function checkedMessage(raw: Uint8Array): CheckedMessage {
  const parsed = readHttpMessage(raw);
  const declared = headerValue(parsed, "Content-Length");
  return {
    ...parsed,
    bodyLength: bodyBytes(raw).length,
    declaredLength: declared === undefined ? null : Number(declared),
  };
}

type Recorded = { [Name in keyof DemoApi]: Parameters<DemoApi[Name]>[] };

export type FakeDemoApi = {
  api: DemoApi;
  /** The name of every call, in the order the calls were made. */
  callNames: (keyof DemoApi)[];
  /** Arguments of every call to one command, in call order. */
  argsOf<Name extends keyof DemoApi>(name: Name): Parameters<DemoApi[Name]>[];
  /** The id the fake database assigned to an imported identity or group id. */
  storedId(importedId: string): string;
};

/**
 * A `DemoApi` double that records each call. Like the real database it gives
 * imported identity groups and identities new ids, and reports them when asked.
 */
export function fakeDemoApi(): FakeDemoApi {
  const callNames: (keyof DemoApi)[] = [];
  const recorded: Recorded = {
    createDemoProject: [],
    importIdentities: [],
    getIdentityGroups: [],
    importOrganizer: [],
    replayTabContentImport: [],
    replayHistoryImport: [],
    createFuzzScan: [],
    appendFuzzResults: [],
    completeFuzzScan: [],
    flowsSave: [],
    flowsSaveRun: [],
    createArtifactFolder: [],
    createArtifact: [],
    saveForgeChat: [],
    saveWorkspace: [],
  };
  const stored: IdentityBundle = { version: 1, groups: [], identities: [] };
  const storedId = (importedId: string) => `stored-${importedId}`;
  const record = <Name extends keyof DemoApi>(name: Name, args: Parameters<DemoApi[Name]>) => {
    callNames.push(name);
    recorded[name].push(args);
  };
  let artifacts = 0;
  const api: DemoApi = {
    async createDemoProject(...args) { record("createDemoProject", args); },
    async importIdentities(...args) {
      record("importIdentities", args);
      const [bundle] = args;
      stored.groups.push(...bundle.groups.map((group) => ({ ...group, id: storedId(group.id) })));
      stored.identities.push(...bundle.identities.map((identity) => ({
        ...identity,
        id: storedId(identity.id),
        groupId: storedId(identity.groupId),
      })));
    },
    async getIdentityGroups(...args) {
      record("getIdentityGroups", args);
      return { version: 1, groups: [...stored.groups], identities: [...stored.identities] };
    },
    async importOrganizer(...args) { record("importOrganizer", args); },
    async replayTabContentImport(...args) { record("replayTabContentImport", args); },
    async replayHistoryImport(...args) { record("replayHistoryImport", args); },
    async createFuzzScan(...args) { record("createFuzzScan", args); },
    async appendFuzzResults(...args) { record("appendFuzzResults", args); },
    async completeFuzzScan(...args) { record("completeFuzzScan", args); },
    async flowsSave(...args) { record("flowsSave", args); },
    async flowsSaveRun(...args) { record("flowsSaveRun", args); },
    async createArtifactFolder(...args) {
      record("createArtifactFolder", args);
      return { id: "stored-artifact-folder" };
    },
    async createArtifact(...args) {
      record("createArtifact", args);
      artifacts += 1;
      return { id: `stored-artifact-${artifacts}` };
    },
    async saveForgeChat(...args) { record("saveForgeChat", args); },
    async saveWorkspace(...args) { record("saveWorkspace", args); },
  };
  return { api, callNames, argsOf: (name) => recorded[name], storedId };
}
