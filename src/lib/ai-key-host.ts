export function aiBaseUrlOrigin(baseUrl: string): string | null {
  try {
    const url = new URL(baseUrl.trim());
    return url.protocol === "https:" || url.protocol === "http:" ? url.origin : null;
  } catch {
    return null;
  }
}

export function aiKeyHostMismatch(settings: { aiApiKeyConfigured: boolean; aiApiKeyOrigin: string; aiBaseUrl: string }) {
  if (!settings.aiApiKeyConfigured) return null;
  const current = aiBaseUrlOrigin(settings.aiBaseUrl);
  if (!current || current === settings.aiApiKeyOrigin) return null;
  return { saved: settings.aiApiKeyOrigin, current };
}
