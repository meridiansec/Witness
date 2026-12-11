import type { OrganizerTagDefinition } from "$lib/types";

export type OrganizerTagUsage = {
  name: string;
  color: string | null;
  defined: boolean;
  itemCount: number;
};

export type OrganizerTaggedEntry = {
  id: string;
  title: string;
  method: string;
  host: string;
  path: string;
  tags: string[];
};

type TaggedItem = {
  id: string;
  title: string;
  method: string;
  host: string;
  path: string;
  tags: string[];
};

export function catalogOrganizerTags(definitions: OrganizerTagDefinition[], items: { tags: string[] }[]): OrganizerTagUsage[] {
  const byKey = new Map<string, OrganizerTagUsage>();
  for (const definition of definitions) {
    const name = definition.name.trim();
    if (!name) continue;
    const key = name.toLocaleLowerCase();
    if (!byKey.has(key)) byKey.set(key, { name, color: definition.color, defined: true, itemCount: 0 });
  }
  for (const item of items) {
    const seen = new Set<string>();
    for (const raw of item.tags) {
      const name = raw.trim();
      if (!name) continue;
      const key = name.toLocaleLowerCase();
      if (seen.has(key)) continue;
      seen.add(key);
      const existing = byKey.get(key);
      if (existing) existing.itemCount += 1;
      else byKey.set(key, { name, color: null, defined: false, itemCount: 1 });
    }
  }
  return [...byKey.values()].sort((left, right) => left.name.localeCompare(right.name));
}

export function findOrganizerTags(tags: OrganizerTagUsage[], query: string): OrganizerTagUsage[] {
  const needle = query.trim().toLocaleLowerCase();
  if (!needle) return [];
  return tags.filter((tag) => tag.name.toLocaleLowerCase().includes(needle));
}

export function entriesCarryingTag(items: TaggedItem[], name: string): OrganizerTaggedEntry[] {
  const key = name.trim().toLocaleLowerCase();
  if (!key) return [];
  return items
    .filter((item) => item.tags.some((tag) => tag.trim().toLocaleLowerCase() === key))
    .map((item) => ({
      id: item.id,
      title: item.title,
      method: item.method,
      host: item.host,
      path: item.path,
      tags: [...item.tags],
    }));
}
